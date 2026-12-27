//! Фиды opkg: в каком из них лежит запись пакета и откуда её качать (B31).

use std::fs::{self, File};
use std::ffi::OsStr;
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

use flate2::read::MultiGzDecoder;

use super::{PACKAGE_NAME, PackageOpError, PackageOps};
use crate::opkg::PackageRecord;
use crate::package::rooted;

const OPKG_CONF: &str = "opt/etc/opkg.conf";
const OPKG_CONF_DIR: &str = "opt/etc/opkg";

/// Предел распакованного списка фида: у Entware он 1,6 МиБ.
pub(super) const MAX_LIST: u64 = 16 << 20;

impl PackageOps {
    /// Адрес пакета — по фиду, в списке которого есть эта запись.
    pub(super) fn package_url(&self, record: &PackageRecord, sha256: &str) -> Result<String, PackageOpError> {
        let (feeds, lists_dir) = self.feeds()?;
        let mut unread = String::new();
        for feed in &feeds {
            match list_has(&lists_dir.join(&feed.name), feed.gzip, record, sha256) {
                Ok(true) => {
                    let base = feed.https().map_err(PackageOpError::Refused)?;
                    return Ok(format!("{}/{}", base.trim_end_matches('/'), record.filename));
                }
                Ok(false) => {}
                Err(e) => unread.push_str(&format!("; список фида {} не прочитан: {e}", feed.name)),
            }
        }
        Err(PackageOpError::Refused(format!(
            "пакета {PACKAGE_NAME} {} нет в списках фидов opkg{unread}",
            record.version
        )))
    }

    fn feeds(&self) -> Result<(Vec<Feed>, PathBuf), PackageOpError> {
        let mut files = vec![self.root.join(OPKG_CONF)];
        let dir = self.root.join(OPKG_CONF_DIR);
        match fs::read_dir(&dir) {
            Ok(entries) => {
                let mut extra = Vec::new();
                for entry in entries {
                    let entry = entry
                        .map_err(|e| PackageOpError::State(format!("{}: {e}", dir.display())))?;
                    let path = entry.path();
                    if path.extension() == Some(OsStr::new("conf")) {
                        extra.push(path);
                    }
                }
                extra.sort();
                files.extend(extra);
            }
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(PackageOpError::State(format!("{}: {e}", dir.display()))),
        }
        let mut feeds = Vec::new();
        let mut lists_dir = None;
        for file in files {
            // `opkg` читает байты: не-UTF-8 в комментарии — не повод для отказа.
            let text = match fs::read(&file) {
                Ok(bytes) => String::from_utf8_lossy(&bytes).into_owned(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(PackageOpError::State(format!("{}: {e}", file.display()))),
            };
            for line in text.lines() {
                let mut fields = line.split_whitespace();
                let Some(kind) = fields.next() else {
                    continue;
                };
                match kind {
                    "src" | "src/gz" => {
                        if let (Some(name), Some(url)) = (fields.next(), fields.next()) {
                            feeds.push(Feed {
                                name: name.to_owned(),
                                url: url.to_owned(),
                                gzip: kind == "src/gz",
                            });
                        }
                    }
                    "lists_dir" => {
                        if let Some(path) = fields.last() {
                            lists_dir = Some(rooted(&self.root, path));
                        }
                    }
                    "option" if fields.next() == Some("lists_dir") => {
                        if let Some(path) = fields.next() {
                            lists_dir = Some(rooted(&self.root, path));
                        }
                    }
                    _ => {}
                }
            }
        }
        let lists_dir = lists_dir.unwrap_or_else(|| rooted(&self.root, "opt/var/opkg-lists"));
        Ok((feeds, lists_dir))
    }
}

#[derive(Debug)]
struct Feed {
    name: String,
    url: String,
    /// `src/gz`: список лежит сжатым.
    gzip: bool,
}

impl Feed {
    /// Адрес для загрузки: `awgm-fetch` ходит только по HTTPS, а фиды Entware и
    /// наш репозиторий прописаны через `http://` и отвечают по обеим схемам.
    fn https(&self) -> Result<String, String> {
        let rest = ["https://", "http://"].iter().find_map(|scheme| self.url.strip_prefix(scheme));
        match rest {
            Some(rest) => Ok(format!("https://{rest}")),
            None => Err(format!("адрес фида {} — не http и не https", self.name)),
        }
    }
}

/// Есть ли эта запись в списке фида.
///
/// Вид списков — по исходникам opkg-lede: `opkg update` кладёт скачанное как
/// есть в `<lists_dir>/<имя фида>`: у `src/gz` это `Packages.gz`, у `src` —
/// `Packages` (`opkg_cmd.c`, `opkg_update_cmd`); так же и читает: gzip только у
/// `src/gz` (`pkg_hash.c`, `pkg_hash_add_from_file`). Внутри — блоки
/// `Поле: значение` через пустую строку.
fn list_has(path: &Path, gzip: bool, record: &PackageRecord, sha256: &str) -> io::Result<bool> {
    let file = File::open(path)?;
    let text: Box<dyn Read> = if gzip {
        Box::new(MultiGzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut text = BufReader::new(text.take(MAX_LIST));
    let want = [
        ("Package", PACKAGE_NAME),
        ("Version", &record.version),
        ("Filename", &record.filename),
        ("SHA256sum", sha256),
    ];
    let mut same = [false; 4];
    let mut line = Vec::new();
    while text.read_until(b'\n', &mut line)? > 0 {
        let field = String::from_utf8_lossy(&line);
        if field.trim_end().is_empty() {
            same = [false; 4];
        } else if let Some((key, value)) = field.split_once(':')
            && let Some(i) = want.iter().position(|(name, _)| *name == key)
        {
            let value = value.trim();
            same[i] = value == want[i].1 || i == 3 && value.eq_ignore_ascii_case(sha256);
            if same == [true; 4] {
                return Ok(true);
            }
        }
        line.clear();
    }
    if text.get_ref().limit() == 0 {
        return Err(io::Error::other(format!("распакованный больше {MAX_LIST} Б")));
    }
    Ok(false)
}
