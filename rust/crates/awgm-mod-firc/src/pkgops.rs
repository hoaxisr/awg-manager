//! Независимая часть пакетных операций FIRC (B31, B33, Q6).
//!
//! Библиотечный слой не управляет меткой `disabled`, остановкой/запуском
//! `fircd`, владением и takeover: эти предусловия остаются вызывающему
//! (B31/B32). Операция — два шага под одним замком [`OpLock`]:
//!
//! 1. «подготовить»: проверка состояния → один `opkg update` → `opkg info` и
//!    выбор записи → минимальная версия и новизна → фид, в списке которого есть
//!    запись → загрузка `awgm-fetch file` → `Version` внутри ipk;
//! 2. «установить»: `opkg install` готового ipk (зависимости разрешает opkg) →
//!    повторное определение состояния пакета.
//!
//! Между шагами вызывающий останавливает `fircd`: маршрутизация не лежит, пока
//! идёт загрузка. Любая ошибка прекращает операцию с текстом и без
//! автоматического повтора.

use std::cmp::Ordering;
use std::collections::BTreeMap;
use std::error::Error;
use std::ffi::OsStr;
use std::fmt;
use std::fs::{self, DirBuilder, File};
use std::io::{self, BufRead, BufReader, Read};
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::fetch::{FileRequest, exit, is_sha256};
use flate2::read::MultiGzDecoder;

use crate::command::{self, Limits, Output, with_detail};
use crate::ipk::{MAX_IPK, version_from_ipk};
use crate::opkg::{PackageRecord, newest_record};
use crate::oplock::{Action, OpGuard, OpLock};
use crate::package::{
    MINIMUM_VERSION, PackageInfo, UnsupportedReason, compare_versions, detect, is_supported,
};

const PACKAGE_NAME: &str = "firc";
const OPKG_CONF: &str = "opt/etc/opkg.conf";
const OPKG_CONF_DIR: &str = "opt/etc/opkg";
/// Имя скачанного ipk: одно на все версии, поэтому `awgm-fetch` сам удаляет
/// недокачанное от прежней версии, а в каталоге не больше одного ipk.
const IPK: &str = "firc.ipk";
/// Предел распакованного списка фида: у Entware он 1,6 МиБ.
const MAX_LIST: u64 = 16 << 20;
/// Срок одной команды `opkg` (в Go 10 минут давалось на всю операцию): `install`
/// ещё качает зависимости.
///
/// По сроку — SIGINT, а SIGKILL через минуту: базу состояния `opkg install` пишет
/// один раз, в конце, а по SIGINT дописывает её и выходит (opkg-lede,
/// `libopkg/opkg_cmd.c`: `sigint_handler`, `opkg_install_cmd`). Снятый сразу
/// SIGKILL оставил бы файлы поставленных зависимостей без записи в базе, и
/// следующая установка упёрлась бы в «чужие» файлы.
const OPKG_LIMITS: Limits = Limits {
    bound: Duration::from_secs(10 * 60),
    grace: Some(Duration::from_secs(60)),
};
/// Срок загрузки: своего у `awgm-fetch file` нет (MODULES.md §8). Молчащий узел
/// он бросает сам через 30 с, здесь — предел для медленного: 2,2 МиБ на 4 КБ/с.
/// Не успевшее следующая попытка докачает, поэтому SIGKILL — сразу.
const FETCH_LIMITS: Limits = Limits {
    bound: Duration::from_secs(10 * 60),
    grace: None,
};

/// Отказ пакетной операции.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageOpError {
    Busy,
    Refused(String),
    Update(String),
    Info(String),
    Fetch(String),
    Verify(String),
    Install(String),
    State(String),
}

impl PackageOpError {
    /// Приписать к отказу вывод `opkg update`, если тот был неудачным: причина
    /// часто в нём.
    fn after_update(mut self, update: Option<&str>) -> Self {
        if let Some(update) = update {
            match &mut self {
                Self::Busy => {}
                Self::Refused(m) | Self::Update(m) | Self::Info(m) | Self::Fetch(m) | Self::Verify(m)
                | Self::Install(m) | Self::State(m) => {
                    m.push_str("; до этого не удался opkg update: ");
                    m.push_str(update);
                }
            }
        }
        self
    }
}

impl fmt::Display for PackageOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("операция с пакетом уже выполняется"),
            Self::Refused(m) => write!(f, "операция отклонена: {m}"),
            Self::Update(m) => write!(f, "opkg update: {m}"),
            Self::Info(m) => write!(f, "opkg info: {m}"),
            Self::Fetch(m) => write!(f, "awgm-fetch: {m}"),
            Self::Verify(m) => write!(f, "проверка артефакта: {m}"),
            Self::Install(m) => write!(f, "opkg install: {m}"),
            Self::State(m) => write!(f, "состояние пакета: {m}"),
        }
    }
}

impl Error for PackageOpError {}

/// Независимый исполнитель пакетных операций FIRC.
///
/// Операции синхронны; вызывающий модуль запускает их фоновой задачей, чтобы
/// обрыв HTTP-клиента не отменял уже начатую операцию (B33). Идёт ли операция и
/// чем кончилась прежняя, говорит [`OpLock::status`].
#[derive(Debug)]
pub struct PackageOps {
    root: PathBuf,
    dir: PathBuf,
    opkg: PathBuf,
    fetch: Option<PathBuf>,
    lock: Arc<OpLock>,
    opkg_limits: Limits,
    fetch_limits: Limits,
}

impl PackageOps {
    /// `dir` — каталог для ipk. Не `AWGM_RUN_DIR`: тот ядро стирает после выхода
    /// модуля, а `opkg install`, переживший модуль, свой ipk ещё читает. И не
    /// прямо в общем `/tmp`: из каталога ставится пакет, рядом с ним должны
    /// писать только мы. Нет его — создаётся с правами 0700.
    /// `fetch` — `Env::fetch`. `lock` — общий с остальными изменяющими операциями.
    pub fn new(
        root: impl Into<PathBuf>,
        dir: impl Into<PathBuf>,
        opkg: impl Into<PathBuf>,
        fetch: Option<PathBuf>,
        lock: Arc<OpLock>,
    ) -> Self {
        Self {
            root: root.into(),
            dir: dir.into(),
            opkg: opkg.into(),
            fetch,
            lock,
            opkg_limits: OPKG_LIMITS,
            fetch_limits: FETCH_LIMITS,
        }
    }

    /// Подготовить установку; допустима только при отсутствии пакета FIRC.
    pub fn prepare_install(&self) -> Result<Prepared<'_>, PackageOpError> {
        self.prepare(Action::Install, || self.check_install_state().map(|()| None))
    }

    /// Подготовить обновление; допустимо только при установленном пакете и
    /// версии в фиде новее установленной.
    pub fn prepare_upgrade(&self) -> Result<Prepared<'_>, PackageOpError> {
        self.prepare(Action::Upgrade, || self.check_upgrade_state().map(Some))
    }

    fn prepare(
        &self,
        action: Action,
        installed: impl FnOnce() -> Result<Option<String>, PackageOpError>,
    ) -> Result<Prepared<'_>, PackageOpError> {
        let mut guard = self.lock.begin(action).ok_or(PackageOpError::Busy)?;
        let mut update = None;
        match installed().and_then(|installed| self.obtain(installed.as_deref(), &mut update)) {
            Ok((ipk, version)) => Ok(Prepared {
                ops: self,
                version,
                update,
                ipk,
                guard,
            }),
            Err(e) => {
                let e = e.after_update(update.as_deref());
                guard.fail(e.to_string());
                Err(e)
            }
        }
    }

    fn check_install_state(&self) -> Result<(), PackageOpError> {
        match self.detect()? {
            PackageInfo::Absent => Ok(()),
            PackageInfo::Ready { version } => Err(PackageOpError::Refused(format!(
                "пакет firc уже установлен (версия {version})"
            ))),
            PackageInfo::Unsupported(reason) => Err(PackageOpError::Refused(format!(
                "пакет firc уже присутствует: {reason}"
            ))),
        }
    }

    fn check_upgrade_state(&self) -> Result<String, PackageOpError> {
        match self.detect()? {
            PackageInfo::Absent => {
                Err(PackageOpError::Refused("пакет firc не установлен".to_owned()))
            }
            PackageInfo::Ready { version } => Ok(version),
            PackageInfo::Unsupported(UnsupportedReason::BinaryWithoutPackage { .. }) => {
                Err(PackageOpError::Refused(
                    "fircd установлен без пакета firc — обновлять нечего".to_owned(),
                ))
            }
            PackageInfo::Unsupported(UnsupportedReason::VersionBelowMinimum { version, .. }) => {
                if version.is_empty() {
                    Err(PackageOpError::Refused(
                        "версия установленного пакета firc не определена".to_owned(),
                    ))
                } else {
                    Ok(version)
                }
            }
        }
    }

    fn detect(&self) -> Result<PackageInfo, PackageOpError> {
        detect(&self.root, MINIMUM_VERSION).map_err(|e| PackageOpError::State(e.to_string()))
    }

    /// Проверенный ipk и его версия. `update` — вывод неудачного `opkg update`.
    fn obtain(
        &self,
        installed: Option<&str>,
        update: &mut Option<String>,
    ) -> Result<(Ipk, String), PackageOpError> {
        let fetch = self.fetch.as_deref().ok_or_else(|| {
            PackageOpError::Refused("загрузчик awgm-fetch неизвестен: нет AWGM_FETCH".to_owned())
        })?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(&self.dir)
            .map_err(|e| PackageOpError::State(format!("{}: {e}", self.dir.display())))?;

        // Ровно один update на действие пользователя. Его код — число фидов, списки
        // которых не скачались: сторонний мёртвый фид операцию не срывает.
        let out = self.opkg(["update".as_ref()]).map_err(PackageOpError::Update)?;
        if !out.status.success() {
            *update = Some(out.reason());
        }

        let info = self
            .opkg(["info".as_ref(), PACKAGE_NAME.as_ref()])
            .map_err(PackageOpError::Info)?;
        if !info.status.success() {
            return Err(PackageOpError::Info(info.reason()));
        }
        let record = newest_record(&info.stdout, PACKAGE_NAME)
            .map_err(|e| PackageOpError::Info(e.to_string()))?
            .ok_or_else(|| {
                PackageOpError::Refused(format!("в фидах opkg нет пакета {PACKAGE_NAME}"))
            })?;
        let sha256 = check_record(&record, installed).map_err(PackageOpError::Refused)?;
        let url = self.package_url(&record, &sha256)?;

        let ipk = Ipk(self.dir.join(IPK));
        let request = FileRequest {
            url,
            out: ipk.0.clone(),
            max: MAX_IPK,
            sha256: Some(sha256),
            size: record.size,
            headers: BTreeMap::new(),
            interface: None,
            dns: None,
        };
        self.download(fetch, &request).map_err(PackageOpError::Fetch)?;
        // Сумму и размер сверил загрузчик, иначе файла не было бы.
        let version = version_from_ipk(&ipk.0)
            .map_err(|e| PackageOpError::Verify(format!("пакет не разобран: {e}")))?;
        if version != record.version {
            return Err(PackageOpError::Verify(format!(
                "версия в ipk {version}, ожидалась {}",
                record.version
            )));
        }
        Ok((ipk, version))
    }

    fn opkg<const N: usize>(&self, args: [&OsStr; N]) -> Result<Output, String> {
        let mut command = Command::new(&self.opkg);
        command.args(args);
        let out = command::run(command, None, self.opkg_limits, &self.dir)?;
        match &out.cut {
            Some(cut) => Err(with_detail(cut, &out.tail())),
            None => Ok(out),
        }
    }

    fn download(&self, fetch: &Path, request: &FileRequest) -> Result<(), String> {
        let body = serde_json::to_vec(request).map_err(|e| e.to_string())?;
        let mut command = Command::new(fetch);
        command.arg("file");
        let out = command::run(command, Some(&body), self.fetch_limits, &self.dir)?;
        // Только stderr: в stdout — ход загрузки.
        let why = command::tail(&out.stderr);
        if let Some(cut) = &out.cut {
            return Err(with_detail(cut, &why));
        }
        if out.status.success() {
            return Ok(());
        }
        let what = match out.status.code().and_then(|c| u8::try_from(c).ok()) {
            Some(exit::USAGE) => "запрос отклонён",
            Some(exit::DOWNLOAD) => "загрузка не удалась",
            Some(exit::HASH) => "файл не тот, что записан в фиде",
            Some(exit::NO_SPACE) => "нет места",
            Some(exit::TLS) => "сертификат узла не принят",
            _ => "сбой загрузчика",
        };
        Err(with_detail(&format!("{what} ({})", out.exit()), &why))
    }

    /// Адрес пакета — по фиду, в списке которого есть эта запись.
    fn package_url(&self, record: &PackageRecord, sha256: &str) -> Result<String, PackageOpError> {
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

    fn install(&self, ipk: &Path, expected: &str) -> Result<(), PackageOpError> {
        let out = self
            .opkg(["install".as_ref(), ipk.as_os_str()])
            .map_err(PackageOpError::Install)?;
        if !out.status.success() {
            return Err(PackageOpError::Install(out.reason()));
        }
        let mut wrong = match detect(&self.root, MINIMUM_VERSION) {
            Ok(PackageInfo::Ready { version }) if version == expected => return Ok(()),
            Ok(PackageInfo::Ready { version }) => {
                format!("после установки версия {version}, ожидалась {expected}")
            }
            Ok(PackageInfo::Unsupported(reason)) => {
                format!("после установки пакет не поддерживается: {reason}")
            }
            Ok(PackageInfo::Absent) => "после opkg install пакет firc не установлен".to_owned(),
            Err(e) => e.to_string(),
        };
        // `opkg` выходит с 0 и ничего не поставив (нет зависимости): причина — только в выводе.
        let tail = out.tail();
        if !tail.is_empty() {
            wrong.push_str("; вывод opkg: ");
            wrong.push_str(&tail);
        }
        Err(PackageOpError::State(wrong))
    }
}

/// Готовая к установке операция: проверенный ipk и занятый замок.
///
/// Получить её можно только подготовкой, установить — только один раз. Брошенная
/// — удаляет ipk и освобождает замок.
#[must_use = "без install() подготовленное удаляется"]
#[derive(Debug)]
pub struct Prepared<'a> {
    ops: &'a PackageOps,
    version: String,
    update: Option<String>,
    // Поля уничтожаются по порядку: файл — раньше, чем замок достанется следующей операции.
    ipk: Ipk,
    guard: OpGuard<'a>,
}

impl<'a> Prepared<'a> {
    /// Поставить подготовленный пакет и сверить состояние после `opkg`.
    ///
    /// Замок возвращается в обоих исходах: операция не кончилась, пока вызывающий
    /// не запустил или не восстановил `fircd` (B31). Отказ установки в нём уже
    /// записан.
    #[must_use = "вместе с замком кончается операция: сначала запустить или восстановить fircd"]
    pub fn install(self) -> (Result<(), PackageOpError>, OpGuard<'a>) {
        let Self {
            ops,
            version,
            update,
            ipk,
            mut guard,
        } = self;
        let result = ops
            .install(&ipk.0, &version)
            .map_err(|e| e.after_update(update.as_deref()));
        drop(ipk);
        if let Err(e) = &result {
            guard.fail(e.to_string());
        }
        (result, guard)
    }
}

/// Скачанный ipk: удаляется в любом исходе. Недокачанное рядом — `awgm-fetch`:
/// следующая попытка его продолжит.
#[derive(Debug)]
struct Ipk(PathBuf);

impl Drop for Ipk {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// Годна ли запись для загрузки; возврат — её SHA-256.
fn check_record(record: &PackageRecord, installed: Option<&str>) -> Result<String, String> {
    if !valid_filename(&record.filename) {
        return Err(format!("недопустимое имя файла пакета {:?}", record.filename));
    }
    let version = &record.version;
    if version.is_empty() || version.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
        return Err("версия пакета пуста или содержит недопустимые символы".to_owned());
    }
    if !is_supported(version, MINIMUM_VERSION) {
        return Err(format!("версия пакета {version} ниже минимальной {MINIMUM_VERSION}"));
    }
    if let Some(installed) = installed
        && compare_versions(version, installed) != Ordering::Greater
    {
        return Err(format!("версия {version} не новее установленной {installed}"));
    }
    if let Some(size) = record.size.filter(|size| *size > MAX_IPK) {
        return Err(format!("размер пакета {size} Б больше предела {MAX_IPK} Б"));
    }
    match &record.sha256 {
        None => Err("в записи opkg info нет SHA256sum".to_owned()),
        Some(sha256) if !is_sha256(sha256) => {
            Err("SHA256sum пакета — не 64 шестнадцатеричных знака".to_owned())
        }
        Some(sha256) => Ok(sha256.clone()),
    }
}

fn valid_filename(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= 255
        && name != "."
        && name != ".."
        && name.starts_with("firc_")
        && name.ends_with(".ipk")
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'/' && b != b'\\')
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

fn rooted(root: &Path, path: &str) -> PathBuf {
    let relative = path.strip_prefix('/').unwrap_or(path);
    root.join(relative)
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

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::TmpDir;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use std::io::Write;
    use std::os::unix::process::CommandExt;
    use std::process::Stdio;
    use std::thread;
    use tar::{Builder, Header};

    use crate::command::OUTPUT_MAX;
    use crate::oplock::OpStatus;

    const VERSION: &str = "0.10.0-1";
    const FILENAME: &str = "firc_0.10.0-1_entware_mipsel-3.4_kn.ipk";
    const SHA: &str = "504c14e2053fbc2d52e27511ea4b7cf0a12d184cd94039612f5383cd3a06224e";
    const URL: &str = "https://repo.hoaxisr.ru/mipsel-k3.4/firc_0.10.0-1_entware_mipsel-3.4_kn.ipk";
    /// Так конфигурация opkg выглядит на роутере: установщик Entware и `scripts/install.sh`.
    const ENTWARE_CONF: &str = "src/gz entware http://bin.entware.net/mipselsf-k3.4\ndest root /\nlists_dir ext /opt/var/opkg-lists\narch all 100\narch mipsel-3.4 160\n";
    const OUR_CONF: &str = "src/gz hoaxisr http://repo.hoaxisr.ru/mipsel-k3.4\n";
    const OTHER: &str = "Package: zlib\nVersion: 1.3.1-1\nFilename: zlib_1.3.1-1_mipsel-3.4.ipk\nSize: 10\nSHA256sum: 00\nDescription: Zlib \u{2014} library\n\n";

    /// Команды opkg до загрузки и установка целиком.
    const LOOKUP: [&str; 2] = ["opkg update", "opkg info firc"];

    fn entry(version: &str, filename: &str, sha: &str, size: u64) -> String {
        format!("Package: firc\nVersion: {version}\nDepends: libc, socat\nArchitecture: mipsel-3.4\nFilename: {filename}\nSize: {size}\nSHA256sum: {sha}\nDescription:  DNS-based routing.\n\n")
    }

    fn gz(bytes: &[u8]) -> Vec<u8> {
        let mut e = GzEncoder::new(Vec::new(), Compression::fast());
        e.write_all(bytes).unwrap();
        e.finish().unwrap()
    }

    fn ipk_bytes(version: &str) -> Vec<u8> {
        let tgz = |name: &str, body: &[u8]| {
            let mut tar = Builder::new(Vec::new());
            let mut header = Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            tar.append_data(&mut header, name, body).unwrap();
            gz(&tar.into_inner().unwrap())
        };
        tgz("control.tar.gz", &tgz("./control", format!("Package: firc\nVersion: {version}\n").as_bytes()))
    }

    /// Роутер в каталоге: корень `root`, поддельные `opkg` и `awgm-fetch` и что они делают —
    /// `<шаг>.sh`. Запись фида, `opkg info` и ipk согласованы, всё проходит.
    struct Fx {
        d: TmpDir,
        lock: Arc<OpLock>,
    }

    impl Fx {
        fn new(name: &str) -> Self {
            let fx = Self { d: TmpDir::new(name), lock: Arc::default() };
            let opkg = r#"case "$1" in update|info|install) . "$D/$1.sh" ;; *) exit 90 ;; esac"#;
            let fetch = "req=$(cat)\nprintf '%s\\n' \"$req\" >> \"$D/requests\"\nout=${req##*\\\"out\\\":\\\"}\nout=${out%%\\\"*}\n. \"$D/fetch.sh\"";
            for (name, body) in [("opkg", opkg), ("awgm-fetch", fetch)] {
                let src = fx.write(
                    &format!("{name}.src"),
                    format!("#!/bin/sh\nD='{}'\nprintf '%s\\n' \"{name} $*\" >> \"$D/calls\"\n{body}\n", fx.d.display()),
                );
                // Исполняемый файл пишет `install`, не этот процесс: копия нашего дескриптора записи
                // в чужом `fork` параллельного теста дала бы ETXTBSY при запуске.
                let status = Command::new("install").arg("-m755").arg(&src).arg(fx.d.join(name)).status();
                assert!(status.unwrap().success());
            }
            fx.hook("update", "echo Updated list of available packages");
            fx.hook("info", "cat \"$D/info\"");
            fx.hook("install", &fx.installs(VERSION));
            fx.hook("fetch", "cp \"$D/source.ipk\" \"$out\"");
            fx.write("source.ipk", ipk_bytes(VERSION));
            fx.write("root/opt/etc/opkg.conf", ENTWARE_CONF);
            fx.write("root/opt/etc/opkg/awg_manager.conf", OUR_CONF);
            fx.list("entware", OTHER);
            fx.publish(&entry(VERSION, FILENAME, SHA, 2244868));
            fx
        }

        fn write(&self, name: &str, body: impl AsRef<[u8]>) -> PathBuf {
            let path = self.d.join(name);
            fs::create_dir_all(path.parent().unwrap()).unwrap();
            fs::write(&path, body).unwrap();
            path
        }

        fn hook(&self, step: &str, body: &str) {
            self.write(&format!("{step}.sh"), body);
        }

        /// Сжатый список фида, как его оставляет `opkg update`.
        fn list(&self, feed: &str, text: &str) {
            self.write(&format!("root/opt/var/opkg-lists/{feed}"), gz(text.as_bytes()));
        }

        /// Запись — и в нашем фиде, и в `opkg info`.
        fn publish(&self, entry: &str) {
            self.list("hoaxisr", &format!("{OTHER}{entry}"));
            self.write("info", entry);
        }

        fn install_control(&self, version: &str) {
            self.write("root/opt/lib/opkg/info/firc.control", format!("Package: firc\nVersion: {version}\n"));
        }

        /// Скрипт удачного `opkg install`.
        fn installs(&self, version: &str) -> String {
            format!("[ -s \"$2\" ] || exit 91\nI=\"$D/root/opt/lib/opkg/info\"; mkdir -p \"$I\"; printf 'Package: firc\\nVersion: {version}\\n' > \"$I/firc.control\"")
        }

        fn ops(&self) -> PackageOps {
            ops_at(&self.d, self.lock.clone())
        }

        fn install(&self) -> Result<(), PackageOpError> {
            install(&self.ops())
        }

        fn ipk(&self) -> PathBuf {
            self.d.join("ipk/firc.ipk")
        }

        fn calls(&self) -> Vec<String> {
            fs::read_to_string(self.d.join("calls")).unwrap_or_default().lines().map(str::to_owned).collect()
        }

        fn requests(&self) -> Vec<FileRequest> {
            let text = fs::read_to_string(self.d.join("requests")).unwrap_or_default();
            text.lines().map(|line| serde_json::from_str(line).unwrap()).collect()
        }

        /// Что осталось в каталоге ipk.
        fn left(&self) -> Vec<String> {
            match fs::read_dir(self.d.join("ipk")) {
                Ok(dir) => dir.map(|e| e.unwrap().file_name().into_string().unwrap()).collect(),
                Err(_) => Vec::new(),
            }
        }

        /// Все команды удачной операции.
        fn whole(&self) -> Vec<String> {
            let install = format!("opkg install {}", self.ipk().display());
            LOOKUP.into_iter().chain(["awgm-fetch file", &install]).map(str::to_owned).collect()
        }
    }

    /// Операция целиком: замок отпущен сразу после установки.
    fn install(ops: &PackageOps) -> Result<(), PackageOpError> {
        let (result, guard) = ops.prepare_install()?.install();
        drop(guard);
        result
    }

    fn ops_at(d: &Path, lock: Arc<OpLock>) -> PackageOps {
        PackageOps::new(d.join("root"), d.join("ipk"), d.join("opkg"), Some(d.join("awgm-fetch")), lock)
    }

    /// FIFO, открытый с обеих сторон: чтение кончается, когда закрыты все пишущие, — вечно ждать
    /// того, кто не придёт, нельзя. Скрипт открывает свой конец до того, как подать знак: без
    /// второй стороны открытие FIFO ждёт само.
    fn fifo(path: &Path) -> (File, File) {
        assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
        let both = File::options().read(true).write(true).open(path).unwrap();
        let read = File::open(path).unwrap();
        let write = File::options().write(true).open(path).unwrap();
        drop(both);
        (read, write)
    }

    fn rest(mut read: File) -> String {
        let mut text = String::new();
        read.read_to_string(&mut text).unwrap();
        text
    }

    // B31, Q6: до установки — update, info и загрузка по одному разу; установка — только вторым
    // шагом. Запрос загрузчику: HTTPS, сумма и размер из записи, предел.
    #[test]
    fn b31_two_steps_run_each_command_once() {
        for upgrade in [false, true] {
            let fx = Fx::new("steps");
            let ops = fx.ops();
            let action = if upgrade { Action::Upgrade } else { Action::Install };
            let ready = if upgrade {
                fx.install_control("0.9.1-1");
                ops.prepare_upgrade()
            } else {
                ops.prepare_install()
            };
            let ready = ready.unwrap();
            assert_eq!(fx.calls(), fx.whole()[..3]);
            assert_eq!(fx.left(), ["firc.ipk"]);
            let going = OpStatus { busy: true, action: Some(action), error: None };
            assert_eq!(fx.lock.status(), going);
            let (result, guard) = ready.install();
            result.unwrap();
            assert_eq!((fx.left(), fx.lock.status()), (vec![], going));
            drop(guard);
            assert_eq!(fx.calls(), fx.whole());
            assert_eq!(
                fx.requests(),
                [FileRequest {
                    url: URL.into(),
                    out: fx.ipk(),
                    max: 8 << 20,
                    sha256: Some(SHA.into()),
                    size: Some(2244868),
                    headers: BTreeMap::new(),
                    interface: None,
                    dns: None,
                }]
            );
            assert!(fx.left().is_empty());
            assert_eq!(fx.lock.status(), OpStatus::default());
        }
    }

    // B31, Q6: запись берётся после update; большой вывод info разбирается целиком.
    #[test]
    fn b31_record_is_read_after_update() {
        let fx = Fx::new("stale");
        let fresh = entry(VERSION, FILENAME, SHA, 5);
        fx.list("fresh", &fresh);
        fx.write("fresh-info", format!("{}{fresh}", OTHER.repeat(60)));
        assert!(OTHER.len() * 60 > OUTPUT_MAX);
        fx.publish(&entry("0.10.0-0", "firc_old.ipk", SHA, 5));
        fx.hook("update", "L=\"$D/root/opt/var/opkg-lists\"; mv \"$L/fresh\" \"$L/hoaxisr\"; mv \"$D/fresh-info\" \"$D/info\"");
        fx.install().unwrap();
        assert_eq!(fx.requests()[0].url, URL);
    }

    // B31: фид — тот, чей список содержит запись с тем же именем, версией, файлом и суммой;
    // сжаты только списки `src/gz`.
    #[test]
    fn b31_feed_is_found_by_whole_record() {
        let ours = entry(VERSION, FILENAME, SHA, 2244868);
        for (name, near) in [
            ("package", ours.replace("Package: firc\n", "Package: tunvless\n")),
            ("version", ours.replace("Version: 0.10.0-1\n", "Version: 0.10.0-2\n")),
            ("file", ours.replace(FILENAME, "firc_other.ipk")),
            ("sum", ours.replace(SHA, &"0".repeat(64))),
            // Поля двух соседних записей не складываются в одну.
            ("split", ours.replace("Filename:", "\nFilename:")),
        ] {
            let fx = Fx::new(name);
            fx.list("entware", &format!("{near}{OTHER}"));
            fx.install().unwrap();
            assert_eq!(fx.requests()[0].url, URL, "{name}");
        }

        let fx = Fx::new("plain");
        fx.write("root/opt/etc/opkg/awg_manager.conf", "src hoaxisr http://repo.hoaxisr.ru/mipsel-k3.4/\n");
        fx.write("root/opt/var/opkg-lists/hoaxisr", ours.replace('\n', "\r\n").replace(SHA, &SHA.to_uppercase()));
        fx.install().unwrap();
        assert_eq!(fx.requests()[0].url, URL);
    }

    // B31: записи нет ни в одном списке — отказ без загрузки; непрочитанные списки — в тексте.
    // Нечитаемый список не мешает, если запись нашлась в другом.
    #[test]
    fn b31_unlisted_record_is_refused_with_read_errors() {
        let refused = |fx: &Fx| {
            let e = fx.install().unwrap_err();
            assert!(matches!(e, PackageOpError::Refused(_)), "{e}");
            assert_eq!(fx.calls(), LOOKUP);
            e.to_string()
        };
        let fx = Fx::new("unlisted");
        fx.list("hoaxisr", OTHER);
        let e = refused(&fx);
        assert!(e.contains("0.10.0-1 нет в списках") && !e.contains("не прочитан"), "{e}");

        let fx = Fx::new("unread");
        fs::remove_file(fx.d.join("root/opt/var/opkg-lists/entware")).unwrap();
        // Список `src/gz` лежит несжатым.
        fx.write("root/opt/var/opkg-lists/hoaxisr", entry(VERSION, FILENAME, SHA, 2244868));
        let e = refused(&fx);
        assert!(e.contains("фида entware не прочитан: ") && e.contains("фида hoaxisr не прочитан: "), "{e}");

        let fx = Fx::new("no-feeds");
        fs::remove_dir_all(fx.d.join("root/opt/etc")).unwrap();
        refused(&fx);

        let fx = Fx::new("one-unread");
        fx.write("root/opt/var/opkg-lists/entware", "не gzip");
        fx.install().unwrap();
        assert_eq!(fx.requests()[0].url, URL);
    }

    // B31: у распакованного списка есть предел.
    #[test]
    fn b31_unpacked_list_is_bounded() {
        let fx = Fx::new("bomb");
        fx.write("root/opt/var/opkg-lists/hoaxisr", [gz(&vec![b' '; MAX_LIST as usize]), gz(entry(VERSION, FILENAME, SHA, 2244868).as_bytes())].concat());
        let e = fx.install().unwrap_err().to_string();
        assert!(e.contains("фида hoaxisr не прочитан: распакованный больше"), "{e}");
    }

    // B31: http:// фида — это https:// загрузки; прочие схемы — отказ до загрузки.
    #[test]
    fn b31_feed_scheme() {
        for (base, url) in [
            ("https://repo.hoaxisr.ru/mipsel-k3.4/", Some(URL)),
            ("http://repo.hoaxisr.ru/mipsel-k3.4", Some(URL)),
            ("ftp://repo.hoaxisr.ru/mipsel-k3.4", None),
            ("file:///opt/feed", None),
        ] {
            let fx = Fx::new("scheme");
            fx.write("root/opt/etc/opkg/awg_manager.conf", format!("src/gz hoaxisr {base}\n"));
            let r = fx.install();
            assert_eq!(fx.requests().first().map(|r| r.url.as_str()), url, "{base}");
            assert_eq!(r.is_ok(), url.is_some(), "{base}");
            if let Err(e) = r {
                assert!(e.to_string().contains("адрес фида hoaxisr — не http и не https"), "{e}");
            }
        }
    }

    // B31, B34: негодная запись — отказ с причиной до загрузки.
    #[test]
    fn b31_bad_record_is_refused_before_download() {
        let good = entry(VERSION, FILENAME, SHA, MAX_IPK);
        for (entry, why) in [
            (entry(VERSION, "../firc_1.ipk", SHA, 5), "недопустимое имя файла"),
            (entry(VERSION, "firc_1.txt", SHA, 5), "недопустимое имя файла"),
            (entry(VERSION, "firc2_1_all.ipk", SHA, 5), "недопустимое имя файла"),
            (entry("", FILENAME, SHA, 5), "версия пакета пуста"),
            (entry(VERSION, FILENAME, "abc", 5), "SHA256sum пакета — не 64"),
            (entry(VERSION, FILENAME, SHA, MAX_IPK + 1), "больше предела"),
            (good.replace("SHA256sum", "MD5Sum"), "нет SHA256sum"),
            (good.replace("Size: ", "Size: x"), "не является числом"),
            (good.replace("Package: firc\n", "Package: firc2\n"), "нет пакета firc"),
        ] {
            let fx = Fx::new("record");
            fx.publish(&entry);
            let e = fx.install().unwrap_err().to_string();
            assert!(e.contains(why), "{e}, а не {why}");
            assert_eq!(fx.calls(), LOOKUP, "{why}");
        }
        // Размер ровно в предел — годен; размера нет — предел держит загрузчик.
        for (entry, size) in [(good.clone(), Some(MAX_IPK)), (good.replace("Size", "Installed-Size"), None)] {
            let fx = Fx::new("size");
            fx.publish(&entry);
            fx.install().unwrap();
            assert_eq!((fx.requests()[0].size, fx.requests()[0].max), (size, MAX_IPK));
        }
    }

    // B31, B33: негодное состояние пакета и неизвестный загрузчик — отказ до команд; негодная
    // версия в фиде — после update и info, до загрузки.
    #[test]
    fn b31_state_and_version_refusals() {
        let state = |version: Option<&str>, binary: bool, upgrade: bool, why: &str| {
            let fx = Fx::new("state");
            if let Some(version) = version {
                fx.install_control(version);
            }
            if binary {
                fx.write("root/opt/sbin/fircd", "x");
            }
            let ops = fx.ops();
            let e = if upgrade { ops.prepare_upgrade() } else { ops.prepare_install() }.unwrap_err().to_string();
            assert!(e.contains(why), "{e}, а не {why}");
            assert!(fx.calls().is_empty(), "{why}: {:?}", fx.calls());
            assert_eq!(fx.lock.status(), OpStatus { error: Some(e), ..OpStatus::default() });
        };
        state(Some(VERSION), false, false, "уже установлен");
        state(Some("0.9.1-1"), false, false, "уже присутствует");
        state(None, true, false, "уже присутствует");
        state(None, false, true, "не установлен");
        state(None, true, true, "без пакета");
        state(Some(""), false, true, "версия установленного пакета firc не определена");

        let fx = Fx::new("no-fetch");
        let ops = PackageOps::new(fx.d.join("root"), fx.d.join("ipk"), fx.d.join("opkg"), None, fx.lock.clone());
        let e = ops.prepare_install().unwrap_err().to_string();
        assert!(e.contains("AWGM_FETCH") && fx.calls().is_empty(), "{e}");

        for (installed, offered, why) in [
            (None, "0.9.3-1", "ниже минимальной 0.10.0"),
            (Some("0.9.1-1"), "0.9.3-1", "ниже минимальной 0.10.0"),
            (Some(VERSION), VERSION, "не новее установленной"),
            (Some("0.10.1-1"), VERSION, "не новее установленной"),
        ] {
            let fx = Fx::new("version");
            fx.publish(&entry(offered, FILENAME, SHA, 5));
            let ops = fx.ops();
            let r = match installed {
                Some(version) => {
                    fx.install_control(version);
                    ops.prepare_upgrade()
                }
                None => ops.prepare_install(),
            };
            let e = r.unwrap_err().to_string();
            assert!(e.contains(why), "{e}, а не {why}");
            assert_eq!(fx.calls(), LOOKUP);
        }
    }

    // B31: неудачный update операцию не срывает; его вывод — в следующем отказе этой операции,
    // на каком бы шаге тот ни был, и только в нём.
    #[test]
    fn b31_update_failure_goes_on_and_explains_next_refusal() {
        const DEAD: &str = "echo 'Failed to download http://dead.example/x?token=1, wget returned 4' >&2; exit 1";
        let fx = Fx::new("update");
        fx.hook("update", DEAD);
        fx.install().unwrap();
        assert_eq!((fx.calls(), fx.lock.status()), (fx.whole(), OpStatus::default()));

        for step in ["info", "fetch", "install"] {
            let fx = Fx::new(step);
            fx.hook("update", DEAD);
            fx.hook(step, "echo причина >&2; exit 1");
            let e = fx.install().unwrap_err().to_string();
            assert!(e.contains("причина; до этого не удался opkg update: Failed to download [url] wget returned 4"), "{e}");
            assert_eq!(fx.lock.status().error, Some(e));
            // Следующая операция с удачным update прежний вывод не поминает.
            fx.hook("update", ":");
            let e = fx.install().unwrap_err().to_string();
            assert!(e.ends_with("причина"), "{e}");
        }

        // Молчаливый отказ — хотя бы код. Не запустить opkg совсем — отказ сразу.
        let fx = Fx::new("silent");
        fx.hook("update", "exit 3");
        fx.hook("info", "exit 4");
        let e = fx.install().unwrap_err();
        assert_eq!(e, PackageOpError::Info("код 4; до этого не удался opkg update: код 3".into()));
        fs::remove_file(fx.d.join("opkg")).unwrap();
        assert!(matches!(fx.install(), Err(PackageOpError::Update(_))));
    }

    // B31: коды загрузчика различимы, его stderr — в тексте, ход из stdout — нет. Недокачанное
    // остаётся для докачки, готового ipk нет, установки нет.
    #[test]
    fn b31_fetch_refusals() {
        for (code, what) in [
            (exit::USAGE, "запрос отклонён (код 2)"),
            (exit::DOWNLOAD, "загрузка не удалась (код 10)"),
            (exit::HASH, "файл не тот, что записан в фиде (код 11)"),
            (exit::NO_SPACE, "нет места (код 13)"),
            (exit::TLS, "сертификат узла не принят (код 14)"),
            (1, "сбой загрузчика (код 1)"),
        ] {
            let fx = Fx::new("fetch");
            let part = format!("firc.ipk.{}.part", &SHA[..16]);
            fx.hook("fetch", &format!("echo download 5 9; echo x > \"${{out%/*}}/{part}\"; echo x > \"$out\"; echo 'repo.hoaxisr.ru: причина' >&2; exit {code}"));
            let e = fx.install().unwrap_err();
            assert_eq!(e, PackageOpError::Fetch(format!("{what}: repo.hoaxisr.ru: причина")));
            assert_eq!((fx.calls(), fx.left()), (fx.whole()[..3].to_vec(), vec![part]));
        }
        let fx = Fx::new("mute");
        fx.hook("fetch", "echo download 5 9; kill -KILL $$");
        assert_eq!(fx.install(), Err(PackageOpError::Fetch("сбой загрузчика (сигнал 9)".into())));
    }

    // B31, B34: версия внутри ipk сверяется до установки.
    #[test]
    fn b31_version_inside_ipk_is_checked() {
        for (ipk, why) in [
            (ipk_bytes("0.10.1-1"), "версия в ipk 0.10.1-1, ожидалась 0.10.0-1"),
            (b"not an ipk".to_vec(), "пакет не разобран"),
        ] {
            let fx = Fx::new("inside");
            fx.write("source.ipk", ipk);
            let e = fx.install().unwrap_err();
            assert!(matches!(e, PackageOpError::Verify(_)) && e.to_string().contains(why), "{e}");
            assert_eq!((fx.calls(), fx.left()), (fx.whole()[..3].to_vec(), vec![]));
        }
    }

    // B31: после install верен только `ready` ожидаемой версии. Код 0 без установки — отказ с
    // выводом opkg: другой причины нет нигде.
    #[test]
    fn b31_install_outcome() {
        let fx = Fx::new("outcome");
        let missing = "echo Installing firc; echo ' * satisfy_dependencies_for: cannot find socat' >&2";
        for (body, why) in [
            (missing.to_owned(), "не установлен"),
            (format!("{}; {missing}", fx.installs("0.8.0")), "не поддерживается: версия firc 0.8.0"),
            (format!("{}; {missing}", fx.installs("0.10.2-1")), "версия 0.10.2-1, ожидалась 0.10.0-1"),
        ] {
            let fx = Fx::new("outcome");
            fx.hook("install", &body);
            let e = fx.install().unwrap_err();
            let text = e.to_string();
            assert!(matches!(e, PackageOpError::State(_)) && text.contains(why), "{text}");
            assert!(text.ends_with("; вывод opkg: * satisfy_dependencies_for: cannot find socat"), "{text}");
            assert_eq!((fx.calls(), fx.left()), (fx.whole(), vec![]));
            assert_eq!(fx.lock.status(), OpStatus { error: Some(text), ..OpStatus::default() });
        }
        let fx = Fx::new("mute");
        fx.hook("install", ":");
        assert!(fx.install().unwrap_err().to_string().ends_with("не установлен"));
    }

    // B31, B17: в тексте — конец вывода, stderr важнее stdout, ссылок нет.
    #[test]
    fn b31_diagnostics_keep_tail_and_stderr_priority() {
        let fx = Fx::new("diag");
        fx.hook("install", "i=1; while [ $i -le 200 ]; do echo \"stdout line $i\"; echo \"stderr line $i\" >&2; i=$((i+1)); done; echo 'final (https://h/x?key=1) cause' >&2; exit 1");
        let e = fx.install().unwrap_err().to_string();
        assert!(e.ends_with("stderr line 200\nfinal ([url]) cause"), "{e}");
        assert!(!e.contains("stderr line 1\n") && !e.contains("stdout"), "{e}");
        assert!(e.len() <= "opkg install: ".len() + OUTPUT_MAX, "{}", e.len());
        fx.hook("install", "echo причина; exit 1");
        assert_eq!(fx.install(), Err(PackageOpError::Install("причина".into())));
    }

    // B31: срок команды вышел — снята вся её группа, ответ — отказ, замок свободен.
    #[test]
    fn b31_overdue_command_is_killed_with_descendants() {
        thread::scope(|scope| {
            for step in ["update", "info", "fetch", "install"] {
                scope.spawn(move || {
                    let fx = Fx::new(step);
                    let (seen, ours) = fifo(&fx.d.join("seen"));
                    fx.hook(step, "echo шум >&2; ( printf x; sleep 30; printf late ) > \"$D/seen\" & wait");
                    let mut ops = fx.ops();
                    let limits = if step == "fetch" { &mut ops.fetch_limits } else { &mut ops.opkg_limits };
                    limits.bound = Duration::from_secs(10);
                    let e = install(&ops).unwrap_err().to_string();
                    assert!(e.ends_with(": не закончилась за 10 с, снята: шум"), "{step}: {e}");
                    drop(ours);
                    // Чтение кончается, когда пишущих нет: живой потомок дописал бы `late`.
                    let seen = rest(seen);
                    assert!(!seen.contains("late"), "{step}: потомок пережил срок");
                    assert_eq!(fx.lock.status(), OpStatus { error: Some(e), ..OpStatus::default() });
                    assert!(fx.lock.begin(Action::Install).is_some(), "{step}");
                });
            }
        });
        assert_eq!((OPKG_LIMITS.bound, FETCH_LIMITS.bound), (Duration::from_secs(600), Duration::from_secs(600)));
    }

    // B31: `opkg` по сроку получает SIGINT и дописывает базу — и тогда, когда сам модуль запущен с
    // игнорированием SIGINT. Не послушался — снят SIGKILL после второго срока.
    #[test]
    fn b31_overdue_opkg_is_interrupted_first() {
        // SAFETY: системный вызов без указателей. Наследуют это только дочерние процессы тестов, и
        // каждый, кому SIGINT важен, запущен здесь.
        unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
        let fx = Fx::new("interrupt");
        fx.hook("install", "trap 'echo база > \"$D/base\"; exit 130' INT; i=0; while [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done");
        let mut ops = fx.ops();
        ops.opkg_limits.bound = Duration::from_secs(10);
        assert_eq!(install(&ops), Err(PackageOpError::Install("не закончилась за 10 с, снята".into())));
        assert_eq!(fs::read_to_string(fx.d.join("base")).unwrap(), "база\n");

        fx.hook("install", "trap 'echo INT >> \"$D/ints\"' INT; i=0; while [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done; echo late >> \"$D/ints\"");
        ops.opkg_limits.grace = Some(Duration::from_secs(5));
        assert_eq!(install(&ops), Err(PackageOpError::Install("не закончилась за 10 с, снята".into())));
        assert_eq!(fs::read_to_string(fx.d.join("ints")).unwrap(), "INT\n");
        assert_eq!(OPKG_LIMITS.grace, Some(Duration::from_secs(60)));
    }

    // B31: загрузчика по сроку снимает сразу SIGKILL; ход загрузки в текст отказа не идёт.
    #[test]
    fn b31_overdue_fetch_is_killed_without_progress_in_text() {
        let fx = Fx::new("slow");
        fx.hook("fetch", "trap 'echo INT > \"$D/ints\"' INT; echo download 5 9; i=0; while [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done");
        let mut ops = fx.ops();
        ops.fetch_limits.bound = Duration::from_secs(10);
        assert_eq!(install(&ops), Err(PackageOpError::Fetch("не закончилась за 10 с, снята".into())));
        assert!(!fx.d.join("ints").exists());
    }

    // B31: каталог списков — из `lists_dir` в любом из двух видов, без него — умолчание opkg.
    #[test]
    fn b31_lists_dir_is_taken_from_config() {
        for (line, dir) in [
            ("lists_dir ext /opt/lists", "opt/lists"),
            ("option lists_dir /opt/lists", "opt/lists"),
            ("option overlay_root /opt/lists", "opt/var/opkg-lists"),
        ] {
            let fx = Fx::new("lists");
            fx.write("root/opt/etc/opkg.conf", format!("dest root /\n{line}\n"));
            let lists = fx.d.join("root/opt/var/opkg-lists");
            let to = fx.d.join("root").join(dir);
            fs::rename(&lists, fx.d.join("moved")).unwrap();
            fs::rename(fx.d.join("moved"), to).unwrap();
            assert_eq!(fx.install(), Ok(()), "{line}");
            assert_eq!(fx.requests()[0].url, URL, "{line}");
        }
    }

    // B31: из каталога opkg читаются только `*.conf` — как это делает opkg; байты не в UTF-8 в них
    // не мешают.
    #[test]
    fn b31_only_conf_files_are_read_and_any_bytes_are_fine() {
        let fx = Fx::new("conf");
        fx.write("root/opt/etc/opkg/zz.conf.bak", "lists_dir ext /opt/nowhere\n");
        fx.write("root/opt/etc/opkg/awg_manager.conf", [b"# \xcf\xf0\xe8\xe2\xe5\xf2\n", OUR_CONF.as_bytes()].concat());
        fx.install().unwrap();
        assert_eq!(fx.requests()[0].url, URL);
    }

    // B31: каталог ipk создаёт слой, доступ к нему — только владельцу.
    #[test]
    fn b31_ipk_dir_is_private() {
        use std::os::unix::fs::PermissionsExt;
        let fx = Fx::new("private");
        fx.install().unwrap();
        assert_eq!(fs::metadata(fx.d.join("ipk")).unwrap().permissions().mode() & 0o777, 0o700);
    }

    // B31: модуль со всей группой убит посреди `opkg install` — opkg пишет вывод дальше и
    // доделывает установку. Модулем служит этот же тест в отдельном процессе.
    #[test]
    fn b31_opkg_outlives_module() {
        const DIR: &str = "AWGM_FIRC_TEST_MODULE";
        if let Some(d) = std::env::var_os(DIR) {
            let _ = install(&ops_at(Path::new(&d), Arc::default()));
            return;
        }
        let fx = Fx::new("outlives");
        let (mut seen, ours) = fifo(&fx.d.join("seen"));
        let (_, release) = fifo(&fx.d.join("release"));
        fx.hook("install", &format!("exec 3> \"$D/seen\" 4< \"$D/release\"; printf x >&3; cat <&4; echo out; echo err >&2; {}; printf done >&3", fx.installs(VERSION)));
        // Пишущий конец — у модуля (stdin): кончится раньше времени — чтение вернёт конец файла.
        let mut module = Command::new(std::env::current_exe().unwrap())
            .args(["--exact", "pkgops::tests::b31_opkg_outlives_module"])
            .env(DIR, &*fx.d)
            .process_group(0)
            .stdin(ours)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let mut entered = [0];
        let n = seen.read(&mut entered).unwrap();
        // SAFETY: системный вызов без указателей; процесс ещё не подобран.
        unsafe { libc::kill(-(module.id() as libc::pid_t), libc::SIGKILL) };
        module.wait().unwrap();
        drop(release);
        assert_eq!((n, rest(seen).as_str()), (1, "done"));
        assert!(matches!(detect(&fx.d.join("root"), MINIMUM_VERSION), Ok(PackageInfo::Ready { .. })));
    }

    // B33: пока операция идёт — и между её шагами — вторая получает `Busy` без команд и не меняет
    // состояние первой; оно читается, не дожидаясь команды.
    #[test]
    fn b33_parallel_operation_is_busy_without_side_effects() {
        let fx = Fx::new("parallel");
        let (mut seen, ours) = fifo(&fx.d.join("seen"));
        let (_, release) = fifo(&fx.d.join("release"));
        // Ждёт только первая загрузка: дойди до неё вторая операция, тест упадёт, а не зависнет.
        fx.hook("fetch", "[ $(wc -l < \"$D/requests\") = 1 ] || exit 9; exec 4< \"$D/release\"; printf x > \"$D/seen\"; cat <&4; cp \"$D/source.ipk\" \"$out\"");
        let ops = fx.ops();
        let busy = |calls: usize| {
            let going = OpStatus { busy: true, action: Some(Action::Install), error: None };
            assert_eq!(fx.lock.status(), going);
            assert_eq!(ops.prepare_install().unwrap_err(), PackageOpError::Busy);
            assert_eq!(ops.prepare_upgrade().unwrap_err(), PackageOpError::Busy);
            assert!(fx.lock.begin(Action::Upgrade).is_none());
            assert_eq!((fx.calls().len(), fx.lock.status()), (calls, going));
        };
        thread::scope(|scope| {
            let op = scope.spawn(|| {
                // Пишущий конец — у операции: кончилась, не дойдя до загрузки, — чтение вернёт 0.
                let _ours = ours;
                ops.prepare_install()
            });
            let release = release;
            if seen.read(&mut [0]).unwrap() == 0 {
                panic!("операция кончилась до загрузки: {:?}", op.join());
            }
            busy(3);
            drop(release);
            let ready = op.join().unwrap().unwrap();
            busy(3);
            let (result, guard) = ready.install();
            result.unwrap();
            busy(4);
            drop(guard);
        });
        assert_eq!(fx.lock.status(), OpStatus::default());
    }

    // B33, B31: отказ установки замка не отпускает — `fircd` ещё не восстановлен; ошибка видна с
    // концом операции.
    #[test]
    fn b33_lock_outlives_failed_install() {
        let fx = Fx::new("held");
        fx.hook("install", "exit 1");
        let ops = fx.ops();
        let (result, guard) = ops.prepare_install().unwrap().install();
        assert_eq!(result, Err(PackageOpError::Install("код 1".into())));
        assert_eq!(ops.prepare_upgrade().unwrap_err(), PackageOpError::Busy);
        assert!(fx.lock.begin(Action::Install).is_none() && fx.lock.status().busy);
        drop(guard);
        assert_eq!(fx.lock.status(), OpStatus { error: Some("opkg install: код 1".into()), ..OpStatus::default() });
    }

    // B33: брошенная подготовка удаляет ipk и освобождает замок, установки нет.
    #[test]
    fn b33_dropped_preparation_frees_lock_and_file() {
        let fx = Fx::new("dropped");
        let ops = fx.ops();
        let ready = ops.prepare_install().unwrap();
        assert_eq!((fx.left(), fx.lock.status().busy), (vec!["firc.ipk".to_owned()], true));
        drop(ready);
        assert_eq!((fx.left(), fx.lock.status()), (vec![], OpStatus::default()));
        assert_eq!(fx.calls(), fx.whole()[..3]);
    }

    // B33: ошибка живёт до начала следующей операции.
    #[test]
    fn b33_next_operation_clears_previous_error() {
        let fx = Fx::new("clearerr");
        fx.hook("install", "exit 1");
        let e = fx.install().unwrap_err().to_string();
        assert_eq!(fx.lock.status().error, Some(e));
        fx.hook("install", &fx.installs(VERSION));
        let ops = fx.ops();
        let ready = ops.prepare_install().unwrap();
        assert_eq!(fx.lock.status().error, None);
        drop(ready);
        install(&ops).unwrap();
        assert_eq!(fx.lock.status(), OpStatus::default());
    }
}
