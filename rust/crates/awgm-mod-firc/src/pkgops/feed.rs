//! Фиды opkg: в каком из них лежит запись пакета, её сумма и откуда её качать (B31).

use std::fs::{self, File};
use std::ffi::OsStr;
use std::io::{self, BufReader, Read};
use std::path::{Path, PathBuf};

use awgm_proto::fetch::is_sha256;
use awgm_proto::opkg::{Blocks, Fields, Source};
use flate2::read::MultiGzDecoder;

use super::{PACKAGE_NAME, PackageOpError, PackageOps};
use crate::opkg::PackageRecord;
use crate::package::rooted;

const OPKG_CONF: &str = "opt/etc/opkg.conf";
const OPKG_CONF_DIR: &str = "opt/etc/opkg";

/// Предел распакованного списка фида: у Entware он 1,6 МиБ.
pub(super) const MAX_LIST: u64 = 16 << 20;

impl PackageOps {
    /// Адрес и SHA-256 пакета — из фида, в списке которого есть эта запись: `opkg info` суммы
    /// не печатает (`testdata/opkg/info`).
    pub(super) fn source(&self, record: &PackageRecord) -> Result<(String, String), PackageOpError> {
        let (feeds, lists_dir) = self.feeds()?;
        let mut unread = String::new();
        for feed in &feeds {
            match listed_sum(&lists_dir.join(&feed.name), feed.gzip, record) {
                Ok(Some(sha256)) => {
                    if !is_sha256(&sha256) {
                        return Err(PackageOpError::Refused(format!(
                            "SHA256sum пакета в списке фида {} — не 64 шестнадцатеричных знака",
                            feed.name
                        )));
                    }
                    let base = feed.address().ok_or_else(|| {
                        PackageOpError::Refused(format!("адрес фида {} — не http и не https", feed.name))
                    })?;
                    return Ok((format!("https://{base}/{}", record.filename), sha256));
                }
                Ok(None) => {}
                Err(e) => unread.push_str(&format!("; список фида {} не прочитан: {e}", feed.name)),
            }
        }
        Err(PackageOpError::Refused(format!(
            "пакета {PACKAGE_NAME} {} нет в списках фидов opkg{unread}",
            record.version
        )))
    }

    fn feeds(&self) -> Result<(Vec<Source>, PathBuf), PackageOpError> {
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
                if let Some(feed) = Source::parse(line) {
                    feeds.push(feed);
                    continue;
                }
                let mut fields = line.split_whitespace();
                let Some(kind) = fields.next() else {
                    continue;
                };
                match kind {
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

/// Сумма этой записи в списке фида; `None` — записи в нём нет, пустая — нет суммы.
///
/// Вид списков — по исходникам opkg-lede: `opkg update` кладёт скачанное как
/// есть в `<lists_dir>/<имя фида>`: у `src/gz` это `Packages.gz`, у `src` —
/// `Packages` (`opkg_cmd.c`, `opkg_update_cmd`); так же и читает: gzip только у
/// `src/gz` (`pkg_hash.c`, `pkg_hash_add_from_file`). Внутри — блоки
/// `Поле: значение` через пустую строку.
fn listed_sum(path: &Path, gzip: bool, record: &PackageRecord) -> io::Result<Option<String>> {
    let file = File::open(path)?;
    let text: Box<dyn Read> = if gzip {
        Box::new(MultiGzDecoder::new(file))
    } else {
        Box::new(file)
    };
    let mut blocks = Blocks::new(BufReader::new(text.take(MAX_LIST)));
    let ours = |f: &Fields| {
        f.get("Package") == Some(PACKAGE_NAME)
            && f.get("Version") == Some(&record.version)
            && f.get("Filename") == Some(&record.filename)
    };
    // Нечитаемый дальше список годен, если запись нашлась раньше.
    let found = blocks.find_map(|block| match block {
        Ok(f) if !ours(&f) => None,
        block => Some(block.map(|f| f.get("SHA256sum").unwrap_or_default().to_ascii_lowercase())),
    });
    if blocks.into_inner().get_ref().limit() == 0 {
        return Err(io::Error::other(format!("распакованный больше {MAX_LIST} Б")));
    }
    found.transpose()
}
