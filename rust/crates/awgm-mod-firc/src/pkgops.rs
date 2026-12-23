//! Независимая часть пакетных операций FIRC (B31, B33, Q6).
//!
//! Библиотечный слой не управляет меткой `disabled`, остановкой/запуском
//! `fircd`, владением и takeover: эти предусловия остаются вызывающему
//! (B31/B32). Здесь только проверенная последовательность пакетной операции:
//! проверка состояния → один `opkg update` → `opkg info` и выбор актуальной
//! записи → адрес и `Filename` → проверка минимальной версии и новизны версии
//! → загрузка → потоковая проверка SHA-256, размера и `Version` внутри ipk →
//! `opkg install` локального ipk (зависимости разрешает opkg) → повторное
//! определение состояния пакета. Любая ошибка прекращает операцию с текстом и
//! без автоматического повтора.

use std::cmp::Ordering;
use std::error::Error;
use std::ffi::{OsStr, OsString};
use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};

use crate::ipk::{IpkError, version_from_ipk};
use crate::opkg::{PackageRecord, VerifyError, newest_record, valid_sha256, verify_file};
use crate::package::{
    MINIMUM_VERSION, PackageInfo, UnsupportedReason, compare_versions, detect, is_supported,
};

/// Предел текста вывода команды в ошибке, байт (как `clip(out, 2048)` в Go).
const OUTPUT_MAX: usize = 2048;
const PACKAGE_NAME: &str = "firc";
const OPKG_CONF: &str = "opt/etc/opkg.conf";
const OPKG_CONF_DIR: &str = "opt/etc/opkg";

/// Результат запуска внешней команды.
///
/// stdout и stderr хранятся целиком: диагностика берёт хвост, а разбор
/// успешного `opkg info` не должен зависеть от усечения.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutput {
    pub success: bool,
    pub stdout: String,
    pub stderr: String,
}

impl RunOutput {
    /// Диагностический текст отказа: хвост вывода (не больше [`OUTPUT_MAX`]),
    /// stderr приоритетнее stdout; URL заменены на `[url]` (B17).
    pub fn diagnostic(&self) -> String {
        let source = if self.stderr.trim().is_empty() {
            &self.stdout
        } else {
            &self.stderr
        };
        command_text(source)
    }
}

/// Боевой запуск через `std::process::Command`: без shell, stdin — `/dev/null`
/// или переданные байты, stdout и stderr читаются раздельно.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl SystemRunner {
    pub fn run(
        &self,
        program: &Path,
        args: &[OsString],
        stdin: Option<&[u8]>,
    ) -> Result<RunOutput, String> {
        let mut command = Command::new(program);
        command
            .args(args)
            .stdin(if stdin.is_some() {
                Stdio::piped()
            } else {
                Stdio::null()
            })
            .stdout(Stdio::piped())
            .stderr(Stdio::piped());
        let mut child = command
            .spawn()
            .map_err(|e| format!("{}: {e}", program.display()))?;
        let pipe = child.stdin.take();
        let (output, written) = std::thread::scope(|scope| {
            let writer = pipe.map(|mut pipe| {
                let data = stdin.unwrap_or_default();
                scope.spawn(move || {
                    let result = pipe.write_all(data).and_then(|()| pipe.flush());
                    drop(pipe);
                    result
                })
            });
            let output = child.wait_with_output();
            let written = writer.map(|handle| handle.join());
            (output, written)
        });
        let output = output.map_err(|e| format!("{}: {e}", program.display()))?;
        let write_error = match written {
            None => None,
            Some(Ok(Ok(()))) => None,
            Some(Ok(Err(e))) => Some(e.to_string()),
            Some(Err(_)) => Some("поток записи stdin завершился аварийно".to_owned()),
        };
        let success = output.status.success();
        if success && let Some(error) = write_error {
            return Err(format!("{}: stdin: {error}", program.display()));
        }
        Ok(RunOutput {
            success,
            stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
            stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
        })
    }
}

/// Действие пакетной операции (пока только независимые установка и обновление).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Action {
    Install,
    Upgrade,
}

impl fmt::Display for Action {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Install => f.write_str("install"),
            Self::Upgrade => f.write_str("upgrade"),
        }
    }
}

/// Наблюдаемое состояние пакетной операции; читается без блокировки на ходе.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct OpStatus {
    pub busy: bool,
    pub action: Option<Action>,
    pub error: Option<String>,
}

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

/// Ошибка проверки скачанного артефакта.
#[derive(Debug)]
pub enum ArtifactError {
    Verify(VerifyError),
    Ipk(IpkError),
    VersionMismatch { expected: String, actual: String },
}

impl fmt::Display for ArtifactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Verify(error) => write!(f, "файл не прошёл проверку: {error}"),
            Self::Ipk(error) => write!(f, "пакет не разобран: {error}"),
            Self::VersionMismatch { expected, actual } => {
                write!(f, "версия в ipk {actual}, ожидалась {expected}")
            }
        }
    }
}

impl Error for ArtifactError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Verify(error) => Some(error),
            Self::Ipk(error) => Some(error),
            Self::VersionMismatch { .. } => None,
        }
    }
}

/// Проверяет скачанный ipk: SHA-256, необязательный размер и версию в
/// `control.tar.gz/control`; возвращает версию из пакета.
///
/// Сначала сверяется файл целиком (потоково), затем разбирается ipk; неверный
/// файл не читается как архив пакета.
pub fn verify_artifact(
    path: &Path,
    expected_version: &str,
    expected_sha256: &str,
    expected_size: Option<u64>,
) -> Result<String, ArtifactError> {
    verify_file(path, expected_sha256, expected_size).map_err(ArtifactError::Verify)?;
    let actual = version_from_ipk(path).map_err(ArtifactError::Ipk)?;
    if actual != expected_version {
        return Err(ArtifactError::VersionMismatch {
            expected: expected_version.to_owned(),
            actual,
        });
    }
    Ok(actual)
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Artifact {
    url: String,
    filename: String,
    version: String,
    sha256: String,
    size: Option<u64>,
}

/// Независимый исполнитель пакетных операций FIRC.
///
/// Одновременно идёт не более одной операции: вторая получает [`PackageOpError::Busy`]
/// и не запускает команд, не меняя состояние текущей. `status()` не ждёт команду.
/// Операции синхронны; вызывающий модуль запускает их фоновой задачей, чтобы
/// обрыв HTTP-клиента не отменял уже начатую операцию (B33). Метка `disabled`,
/// остановка/запуск `fircd` и takeover в этот слой не входят (B31/B32).
pub struct PackageOps {
    root: PathBuf,
    run_dir: PathBuf,
    opkg: PathBuf,
    fetch: PathBuf,
    state: Mutex<OpStatus>,
}

impl PackageOps {
    pub fn new(
        root: impl Into<PathBuf>,
        run_dir: impl Into<PathBuf>,
        opkg: impl Into<PathBuf>,
        fetch: impl Into<PathBuf>,
    ) -> Self {
        Self {
            root: root.into(),
            run_dir: run_dir.into(),
            opkg: opkg.into(),
            fetch: fetch.into(),
            state: Mutex::new(OpStatus::default()),
        }
    }

    pub fn status(&self) -> OpStatus {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Установка допустима только при отсутствии пакета FIRC.
    pub fn install(&self) -> Result<(), PackageOpError> {
        self.run(Action::Install, |ops| {
            ops.check_install_state()?;
            ops.execute(None)
        })
    }

    /// Обновление допустимо только при установленном пакете и версии в фиде
    /// новее установленной.
    pub fn upgrade(&self) -> Result<(), PackageOpError> {
        self.run(Action::Upgrade, |ops| {
            let current = ops.check_upgrade_state()?;
            ops.execute(Some(&current))
        })
    }

    fn run(
        &self,
        action: Action,
        f: impl FnOnce(&Self) -> Result<(), PackageOpError>,
    ) -> Result<(), PackageOpError> {
        let guard = self.begin(action)?;
        let result = f(self);
        guard.finish(&result);
        result
    }

    fn begin(&self, action: Action) -> Result<OpGuard<'_>, PackageOpError> {
        let mut state = self.state.lock().unwrap_or_else(PoisonError::into_inner);
        if state.busy {
            return Err(PackageOpError::Busy);
        }
        *state = OpStatus {
            busy: true,
            action: Some(action),
            error: None,
        };
        drop(state);
        Ok(OpGuard {
            ops: self,
            finished: false,
        })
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

    fn execute(&self, installed: Option<&str>) -> Result<(), PackageOpError> {
        // Ровно один update на действие пользователя; зависимости ставит opkg.
        self.run_command(&self.opkg, &[OsString::from("update")], None, PackageOpError::Update)?;

        // Полный stdout успешного opkg info разбирается без диагностического усечения.
        let info = self.run_command(
            &self.opkg,
            &[OsString::from("info"), OsString::from(PACKAGE_NAME)],
            None,
            PackageOpError::Info,
        )?;
        let record = newest_record(&info.stdout, PACKAGE_NAME)
            .map_err(|e| PackageOpError::Info(e.to_string()))?
            .ok_or_else(|| {
                PackageOpError::Refused(format!("в фидах opkg нет пакета {PACKAGE_NAME}"))
            })?;
        let artifact = self.artifact_from_record(record)?;

        // Минимальная версия проверяется до загрузки и установки.
        if !is_supported(&artifact.version, MINIMUM_VERSION) {
            return Err(PackageOpError::Refused(format!(
                "версия пакета {} ниже минимальной {MINIMUM_VERSION}",
                artifact.version
            )));
        }
        if let Some(installed) = installed
            && compare_versions(&artifact.version, installed) != Ordering::Greater
        {
            return Err(PackageOpError::Refused(format!(
                "версия {} не новее установленной {installed}",
                artifact.version
            )));
        }

        self.run_transaction(&artifact)
    }

    fn artifact_from_record(&self, record: PackageRecord) -> Result<Artifact, PackageOpError> {
        if !valid_filename(&record.filename) {
            return Err(PackageOpError::Refused(format!(
                "недопустимое имя файла пакета {:?}",
                record.filename
            )));
        }
        if record.version.trim().is_empty()
            || record
                .version
                .bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err(PackageOpError::Refused(
                "версия пакета пуста или содержит недопустимые символы".to_owned(),
            ));
        }
        let Some(sha256) = record.sha256.clone() else {
            return Err(PackageOpError::Refused(
                "в записи opkg info нет SHA256sum".to_owned(),
            ));
        };
        if !valid_sha256(&sha256) {
            return Err(PackageOpError::Refused(
                "SHA256 пакета должен быть 64 hex-символами".to_owned(),
            ));
        }
        let (feeds, lists_dir) = self.feeds()?;
        let feed = feeds
            .iter()
            .find(|feed| list_has_record(&lists_dir.join(&feed.name), &record))
            .or_else(|| feeds.first())
            .ok_or_else(|| PackageOpError::Refused("в opkg.conf нет фидов".to_owned()))?;
        let url = format!("{}/{}", feed.url.trim_end_matches('/'), record.filename);
        validate_url(&url).map_err(PackageOpError::Refused)?;
        Ok(Artifact {
            url,
            filename: record.filename,
            version: record.version,
            sha256,
            size: record.size,
        })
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
            let text = match fs::read_to_string(&file) {
                Ok(text) => text,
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

    fn run_transaction(&self, artifact: &Artifact) -> Result<(), PackageOpError> {
        fs::create_dir_all(&self.run_dir)
            .map_err(|e| PackageOpError::State(format!("{}: {e}", self.run_dir.display())))?;
        let dest = self.run_dir.join(&artifact.filename);
        let artifact_file = ArtifactFile::new(dest);
        artifact_file
            .clear()
            .map_err(|e| PackageOpError::State(format!("{}: {e}", artifact_file.path.display())))?;

        // До появления в upstream контракта `awgm-fetch file` (одна строка JSON
        // в stdin, путь из AWGM_FETCH, проверка SHA-256/размера внутри загрузчика)
        // используется существующая форма загрузчика; stdin уже поддерживается
        // SystemRunner, локальная проверка артефакта сохраняется.
        let fetch_args = [
            OsString::from(&artifact.url),
            OsString::from(artifact_file.path.as_os_str()),
        ];
        self.run_command(&self.fetch, &fetch_args, None, PackageOpError::Fetch)?;
        verify_artifact(
            &artifact_file.path,
            &artifact.version,
            &artifact.sha256,
            artifact.size,
        )
        .map_err(|e| PackageOpError::Verify(e.to_string()))?;

        self.run_command(
            &self.opkg,
            &[
                OsString::from("install"),
                OsString::from(artifact_file.path.as_os_str()),
            ],
            None,
            PackageOpError::Install,
        )?;

        match self.detect()? {
            PackageInfo::Ready { version } if version == artifact.version => Ok(()),
            PackageInfo::Ready { version } => Err(PackageOpError::State(format!(
                "после установки версия {version}, ожидалась {}",
                artifact.version
            ))),
            PackageInfo::Unsupported(reason) => Err(PackageOpError::State(format!(
                "после установки пакет не поддерживается: {reason}"
            ))),
            PackageInfo::Absent => Err(PackageOpError::State(
                "после opkg install пакет firc не установлен".to_owned(),
            )),
        }
    }

    fn run_command(
        &self,
        program: &Path,
        args: &[OsString],
        stdin: Option<&[u8]>,
        variant: fn(String) -> PackageOpError,
    ) -> Result<RunOutput, PackageOpError> {
        let out = SystemRunner
            .run(program, args, stdin)
            .map_err(|e| variant(command_text(&e)))?;
        if out.success {
            Ok(out)
        } else {
            Err(variant(out.diagnostic()))
        }
    }
}

struct OpGuard<'a> {
    ops: &'a PackageOps,
    finished: bool,
}

impl OpGuard<'_> {
    fn finish(mut self, result: &Result<(), PackageOpError>) {
        let mut state = self.ops.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.busy = false;
        state.action = None;
        state.error = result.as_ref().err().map(ToString::to_string);
        self.finished = true;
    }
}

impl Drop for OpGuard<'_> {
    fn drop(&mut self) {
        if self.finished {
            return;
        }
        let mut state = self.ops.state.lock().unwrap_or_else(PoisonError::into_inner);
        state.busy = false;
        state.action = None;
    }
}

/// Скачанный файл и его `.part` (тем же суффиксом пользуется `awgm-fetch`):
/// удаляются в любом исходе, включая ошибки.
struct ArtifactFile {
    path: PathBuf,
    part: PathBuf,
}

impl ArtifactFile {
    fn new(path: PathBuf) -> Self {
        let mut part = path.as_os_str().to_owned();
        part.push(".part");
        Self {
            path,
            part: PathBuf::from(part),
        }
    }

    fn clear(&self) -> io::Result<()> {
        for path in [&self.path, &self.part] {
            match fs::remove_file(path) {
                Ok(()) => {}
                Err(e) if e.kind() == io::ErrorKind::NotFound => {}
                Err(e) => return Err(e),
            }
        }
        Ok(())
    }
}

impl Drop for ArtifactFile {
    fn drop(&mut self) {
        let _ = self.clear();
    }
}

fn validate_url(url: &str) -> Result<(), String> {
    let rest = url
        .strip_prefix("https://")
        .ok_or_else(|| "URL пакета должен начинаться с https://".to_owned())?;
    let authority = rest.split('/').next().unwrap_or("");
    if authority.is_empty() || authority.contains('@') {
        return Err("URL пакета не содержит допустимого хоста".to_owned());
    }
    if url.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control()) {
        return Err("URL пакета содержит недопустимые символы".to_owned());
    }
    Ok(())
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

#[derive(Debug, Clone, PartialEq, Eq)]
struct Feed {
    name: String,
    url: String,
}

fn rooted(root: &Path, path: &str) -> PathBuf {
    let relative = path.strip_prefix('/').unwrap_or(path);
    root.join(relative)
}

fn list_has_record(path: &Path, record: &PackageRecord) -> bool {
    let Ok(text) = fs::read_to_string(path) else {
        return false;
    };
    let text = text.replace("\r\n", "\n");
    text.split("\n\n").any(|block| {
        let mut package = None;
        let mut filename = None;
        let mut version = None;
        for line in block.lines() {
            let Some((key, value)) = line.split_once(':') else {
                continue;
            };
            let value = value.trim();
            match key {
                "Package" => package = Some(value),
                "Filename" => filename = Some(value),
                "Version" => version = Some(value),
                _ => {}
            }
        }
        package == Some(PACKAGE_NAME)
            && filename == Some(record.filename.as_str())
            && version == Some(record.version.as_str())
    })
}

fn tail(text: &str, max: usize) -> &str {
    if text.len() <= max {
        return text;
    }
    let mut start = text.len() - max;
    while !text.is_char_boundary(start) {
        start += 1;
    }
    &text[start..]
}

/// Текст сбоя команды: хвост, trim и URL заменены на `[url]` (B17).
fn command_text(text: &str) -> String {
    let redacted = redact_urls(text);
    let clean = tail(redacted.trim(), OUTPUT_MAX).trim();
    if clean.is_empty() {
        "команда завершилась с ошибкой".to_owned()
    } else {
        clean.to_owned()
    }
}

fn redact_urls(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = find_url(rest) {
        out.push_str(&rest[..start]);
        out.push_str("[url]");
        let tail = &rest[start..];
        let end = tail
            .char_indices()
            .find(|(i, c)| {
                *i > 0
                    && (matches!(c, ')' | ']' | '}' | '"' | '\'')
                        || c.is_whitespace()
                        || c.is_control())
            })
            .map_or(tail.len(), |(i, _)| i);
        rest = &tail[end..];
    }
    out.push_str(rest);
    out
}

fn find_url(text: &str) -> Option<usize> {
    [text.find("http://"), text.find("https://")]
        .into_iter()
        .flatten()
        .min()
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;
    use sha2::{Digest, Sha256};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::thread;
    use tar::{Builder, EntryType, Header};

    const VERSION: &str = "0.9.2-1";

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new(name: &str) -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nonce = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
            let path = std::env::temp_dir().join(format!(
                "awgm-mod-firc-pkg-{}-{nonce}-{name}",
                std::process::id()
            ));
            let _ = fs::remove_dir_all(&path);
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    struct Fixture {
        dir: TempDir,
        root: PathBuf,
        run: PathBuf,
        bin: PathBuf,
        log: PathBuf,
        info: PathBuf,
    }

    impl Fixture {
        fn new(name: &str) -> Self {
            let dir = TempDir::new(name);
            let root = dir.path.join("root");
            let run = dir.path.join("run");
            let bin = dir.path.join("bin");
            let log = dir.path.join("calls.log");
            let info = dir.path.join("info.txt");
            Self {
                dir,
                root,
                run,
                bin,
                log,
                info,
            }
        }

        fn write_file(&self, path: &Path, bytes: &[u8]) {
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("родительский каталог");
            }
            fs::write(path, bytes).expect("файл записан");
        }

        fn write_root(&self, relative: &str, bytes: &[u8]) {
            self.write_file(&self.root.join(relative), bytes);
        }

        fn write_control(&self, version: &str) {
            self.write_root(
                "opt/lib/opkg/info/firc.control",
                format!("Package: firc\nVersion: {version}\n").as_bytes(),
            );
        }

        fn feeds(&self, urls: &[&str]) {
            let mut text = String::new();
            for (index, url) in urls.iter().enumerate() {
                text.push_str(&format!("src/gz feed{index} {url}\n"));
            }
            self.write_root("opt/etc/opkg.conf", text.as_bytes());
        }

        fn script(&self, name: &str, body: &str) -> PathBuf {
            let path = self.bin.join(name);
            self.write_file(&path, format!("#!/bin/sh\n{body}\n").as_bytes());
            let mut perms = fs::metadata(&path).expect("метаданные").permissions();
            perms.set_mode(0o755);
            fs::set_permissions(&path, perms).expect("права");
            path
        }

        fn log_snippet(&self) -> String {
            format!(
                "{{ printf '%s' \"$0\"; for a in \"$@\"; do printf '\\t%s' \"$a\"; done; printf '\\n'; }} >> {}",
                sh_quote(&self.log.to_string_lossy())
            )
        }

        fn calls(&self) -> Vec<Vec<String>> {
            match fs::read_to_string(&self.log) {
                Ok(text) => text
                    .lines()
                    .filter(|line| !line.is_empty())
                    .map(|line| line.split('\t').map(str::to_owned).collect())
                    .collect(),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Vec::new(),
                Err(e) => panic!("журнал вызовов не прочитан: {e}"),
            }
        }

        fn assert_run_empty(&self) {
            if self.run.exists() {
                let names: Vec<_> = fs::read_dir(&self.run)
                    .expect("run_dir читается")
                    .map(|entry| entry.expect("entry").file_name())
                    .collect();
                assert!(names.is_empty(), "в run_dir остались файлы: {names:?}");
            }
        }
    }

    fn sh_quote(value: &str) -> String {
        format!("'{}'", value.replace('\'', "'\\''"))
    }

    fn call(program: &Path, args: &[&str]) -> Vec<String> {
        std::iter::once(program.display().to_string())
            .chain(args.iter().map(|arg| (*arg).to_owned()))
            .collect()
    }

    fn tar_gz(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let encoder = GzEncoder::new(Vec::new(), Compression::default());
        let mut builder = Builder::new(encoder);
        for (name, body) in entries {
            let mut header = Header::new_gnu();
            header.set_size(body.len() as u64);
            header.set_mode(0o644);
            header.set_mtime(0);
            header.set_entry_type(EntryType::Regular);
            header.set_cksum();
            builder.append_data(&mut header, name, *body).expect("член tar");
        }
        let encoder = builder.into_inner().expect("tar закрыт");
        encoder.finish().expect("gzip закрыт")
    }

    fn ipk_bytes(version: &str) -> Vec<u8> {
        let control = format!("Package: firc\nVersion: {version}\n");
        let control_tgz = tar_gz(&[("./control", control.as_bytes())]);
        tar_gz(&[
            ("debian-binary", b"2.0\n"),
            ("control.tar.gz", &control_tgz),
        ])
    }

    fn sha256_hex(bytes: &[u8]) -> String {
        let mut h = Sha256::new();
        h.update(bytes);
        h.finalize().iter().map(|b| format!("{b:02x}")).collect()
    }

    fn filename_for(version: &str) -> String {
        format!("firc_{version}_mipsel.ipk")
    }

    fn info_block(version: &str, filename: &str, sha: &str, size: Option<u64>) -> String {
        let mut text =
            format!("Package: firc\nVersion: {version}\nFilename: {filename}\nSHA256sum: {sha}\n");
        if let Some(size) = size {
            text.push_str(&format!("Size: {size}\n"));
        }
        text.push('\n');
        text
    }

    fn simple_opkg(fx: &Fixture, info: &str, install_version: &str) -> PathBuf {
        fx.write_file(&fx.info, info.as_bytes());
        let log = fx.log_snippet();
        let info_q = sh_quote(&fx.info.to_string_lossy());
        let info_dir_q = sh_quote(&fx.root.join("opt/lib/opkg/info").to_string_lossy());
        let control_q = sh_quote(&format!(
            "Package: firc\nVersion: {install_version}\n"
        ));
        let control_path_q = sh_quote(
            &fx.root
                .join("opt/lib/opkg/info/firc.control")
                .to_string_lossy(),
        );
        fx.script(
            "opkg",
            &format!(
                "{log}\ncase \"$1\" in\nupdate) exit 0 ;;\ninfo) cat {info_q}; exit 0 ;;\ninstall)\n  [ \"$#\" -eq 2 ] && [ -f \"$2\" ] || exit 91\n  mkdir -p {info_dir_q}\n  printf '%s' {control_q} > {control_path_q}\nexit 0 ;;\n*) exit 90 ;;\nesac"
            ),
        )
    }

    fn simple_fetch(fx: &Fixture, source: &Path) -> PathBuf {
        let log = fx.log_snippet();
        let source_q = sh_quote(&source.to_string_lossy());
        fx.script(
            "awgm-fetch",
            &format!(
                "{log}\n[ \"$#\" -eq 2 ] || exit 92\nprintf 'part' > \"$2.part\"\ncp {source_q} \"$2\" || exit 93\nprintf 'fetched\\n'"
            ),
        )
    }

    fn install_fixture(fx: &Fixture, version: &str, bytes: &[u8]) -> (PathBuf, PathBuf) {
        fx.feeds(&["https://feed.example/entware"]);
        let filename = filename_for(version);
        let info = info_block(
            version,
            &filename,
            &sha256_hex(bytes),
            Some(bytes.len() as u64),
        );
        let opkg = simple_opkg(fx, &info, version);
        let src = fx.dir.path.join("source.ipk");
        fx.write_file(&src, bytes);
        let fetch = simple_fetch(fx, &src);
        (opkg, fetch)
    }

    fn mkfifo(path: &Path) {
        let status = Command::new("mkfifo")
            .arg(path)
            .status()
            .expect("mkfifo запускается");
        assert!(status.success(), "mkfifo {}: {status}", path.display());
    }

    // B31/Q6: установка — update → info → fetch → install, ровно один запуск
    // каждой команды; артефакт и .part удаляются, состояние перечитывается.
    #[test]
    fn b31_install_update_info_fetch_install_once_and_cleans() {
        let fx = Fixture::new("sequence");
        let version = VERSION;
        let bytes = ipk_bytes(version);
        let filename = filename_for(version);
        let (opkg, fetch) = install_fixture(&fx, version, &bytes);
        let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
        ops.install().expect("установка");

        let dest = fx.run.join(&filename);
        let dest_s = dest.to_string_lossy().into_owned();
        let url = format!("https://feed.example/entware/{filename}");
        assert_eq!(
            fx.calls(),
            vec![
                call(&opkg, &["update"]),
                call(&opkg, &["info", "firc"]),
                call(&fetch, &[&url, &dest_s]),
                call(&opkg, &["install", &dest_s]),
            ]
        );
        assert!(!dest.exists(), "артефакт удалён");
        assert!(!PathBuf::from(format!("{dest_s}.part")).exists());
        fx.assert_run_empty();
        assert_eq!(ops.status(), OpStatus::default());
        assert_eq!(
            detect(&fx.root, MINIMUM_VERSION).unwrap(),
            PackageInfo::Ready {
                version: version.to_owned()
            }
        );
    }

    // B31/Q6: устаревшие списки — info вызывается после update и берёт свежую
    // запись; старый Filename/URL не используется.
    #[test]
    fn b31_stale_indexes_use_metadata_after_update() {
        let fx = Fixture::new("stale");
        fx.feeds(&["https://feed.example/entware"]);
        let version = VERSION;
        let bytes = ipk_bytes(version);
        let filename = filename_for(version);
        let sha = sha256_hex(&bytes);
        let fresh = info_block(version, &filename, &sha, Some(bytes.len() as u64));
        let old = info_block(
            "0.9.1-1",
            "firc_0.9.1-1_old.ipk",
            &"0".repeat(64),
            Some(1),
        );
        fx.write_file(&fx.info, old.as_bytes());

        let log = fx.log_snippet();
        let info_q = sh_quote(&fx.info.to_string_lossy());
        let fresh_q = sh_quote(&fresh);
        let info_dir_q = sh_quote(&fx.root.join("opt/lib/opkg/info").to_string_lossy());
        let control_q = sh_quote(&format!("Package: firc\nVersion: {version}\n"));
        let control_path_q = sh_quote(
            &fx.root
                .join("opt/lib/opkg/info/firc.control")
                .to_string_lossy(),
        );
        let opkg = fx.script(
            "opkg",
            &format!(
                "{log}\ncase \"$1\" in\nupdate) printf '%s' {fresh_q} > {info_q}; exit 0 ;;\ninfo) cat {info_q}; exit 0 ;;\ninstall) mkdir -p {info_dir_q}; printf '%s' {control_q} > {control_path_q}; exit 0 ;;\n*) exit 90 ;;\nesac"
            ),
        );
        let src = fx.dir.path.join("source.ipk");
        fx.write_file(&src, &bytes);
        let fetch = simple_fetch(&fx, &src);
        let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
        ops.install().expect("свежая запись после update");

        let dest = fx.run.join(&filename);
        let dest_s = dest.to_string_lossy().into_owned();
        let url = format!("https://feed.example/entware/{filename}");
        assert_eq!(
            fx.calls(),
            vec![
                call(&opkg, &["update"]),
                call(&opkg, &["info", "firc"]),
                call(&fetch, &[&url, &dest_s]),
                call(&opkg, &["install", &dest_s]),
            ]
        );
        assert!(!dest.exists());
        fx.assert_run_empty();
    }

    // B31/Q6: адрес пакета строится по фиду, в обновлённом списке которого
    // есть выбранная запись; дополнительный conf-файл тоже учитывается.
    #[test]
    fn b31_feed_address_uses_feed_list_containing_record() {
        let fx = Fixture::new("feed-address");
        let bytes = ipk_bytes(VERSION);
        let filename = filename_for(VERSION);
        let info = info_block(
            VERSION,
            &filename,
            &sha256_hex(&bytes),
            Some(bytes.len() as u64),
        );
        fx.write_root(
            "opt/etc/opkg.conf",
            b"src/gz entware https://feed.example/entware\nlists_dir ext /opt/var/opkg-lists\n",
        );
        fx.write_root(
            "opt/etc/opkg/awg_manager.conf",
            b"src/gz custom https://feed.example/custom/\n",
        );
        fx.write_root("opt/var/opkg-lists/entware", b"Package: other\nVersion: 1\nFilename: other.ipk\n\n");
        fx.write_root("opt/var/opkg-lists/custom", info.as_bytes());
        let opkg = simple_opkg(&fx, &info, VERSION);
        let src = fx.dir.path.join("source.ipk");
        fx.write_file(&src, &bytes);
        let fetch = simple_fetch(&fx, &src);
        let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
        ops.install().expect("установка с выбором фида");

        let dest = fx.run.join(&filename);
        let dest_s = dest.to_string_lossy().into_owned();
        let url = format!("https://feed.example/custom/{filename}");
        assert_eq!(
            fx.calls()[2],
            call(&fetch, &[&url, &dest_s]),
            "должен использоваться фид с записью"
        );
        assert!(!dest.exists());
        fx.assert_run_empty();
    }

    // B31/Q6: обновление — та же последовательность; версия записи должна быть
    // новее установленной и не ниже минимальной.
    #[test]
    fn b31_upgrade_uses_newer_record_and_runs_once() {
        let fx = Fixture::new("upseq");
        fx.write_control("0.9.1-1");
        let bytes = ipk_bytes(VERSION);
        let filename = filename_for(VERSION);
        let (opkg, fetch) = install_fixture(&fx, VERSION, &bytes);
        let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
        ops.upgrade().expect("обновление");

        let dest = fx.run.join(&filename);
        let dest_s = dest.to_string_lossy().into_owned();
        let url = format!("https://feed.example/entware/{filename}");
        assert_eq!(
            fx.calls(),
            vec![
                call(&opkg, &["update"]),
                call(&opkg, &["info", "firc"]),
                call(&fetch, &[&url, &dest_s]),
                call(&opkg, &["install", &dest_s]),
            ]
        );
        assert!(!dest.exists());
        fx.assert_run_empty();
        assert_eq!(ops.status(), OpStatus::default());
        assert_eq!(
            detect(&fx.root, MINIMUM_VERSION).unwrap(),
            PackageInfo::Ready {
                version: VERSION.to_owned()
            }
        );
    }

    // B31/B33: неверное состояние — отказ до команд; неуспешная версия — отказ
    // после update/info, но до загрузки и установки.
    #[test]
    fn b31_state_and_version_refusals_run_no_install_commands() {
        let fx = Fixture::new("refuse");
        let bytes = ipk_bytes(VERSION);
        let record = info_block(
            VERSION,
            &filename_for(VERSION),
            &sha256_hex(&bytes),
            Some(bytes.len() as u64),
        );
        let opkg = simple_opkg(&fx, &record, VERSION);
        let src = fx.dir.path.join("source.ipk");
        fx.write_file(&src, &bytes);
        let fetch = simple_fetch(&fx, &src);

        // Установка при уже установленном пакете — до любых команд.
        fx.write_control("0.9.1-1");
        let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
        let err = ops.install().expect_err("пакет уже установлен");
        assert!(err.to_string().contains("уже установлен"), "{err}");
        assert!(fx.calls().is_empty());
        assert_eq!(ops.status().error.as_deref(), Some(err.to_string().as_str()));

        // Обновление при отсутствующем пакете — до любых команд.
        let fx2 = Fixture::new("refuse-absent");
        let (opkg2, fetch2) = install_fixture(&fx2, VERSION, &bytes);
        let ops2 = PackageOps::new(&fx2.root, &fx2.run, &opkg2, &fetch2);
        let err = ops2.upgrade().expect_err("пакет не установлен");
        assert!(err.to_string().contains("не установлен"), "{err}");
        assert!(fx2.calls().is_empty());

        // Бинарь без пакета — тоже до команд.
        let fx3 = Fixture::new("refuse-binary");
        let (opkg3, fetch3) = install_fixture(&fx3, VERSION, &bytes);
        fx3.write_root("opt/sbin/fircd", b"x");
        let ops3 = PackageOps::new(&fx3.root, &fx3.run, &opkg3, &fetch3);
        let err = ops3.install().expect_err("бинарь без пакета");
        assert!(err.to_string().contains("уже присутствует"), "{err}");
        let err = ops3.upgrade().expect_err("бинарь без пакета");
        assert!(err.to_string().contains("без пакета"), "{err}");
        assert!(fx3.calls().is_empty());

        // Версия ниже минимальной — после update/info, но без fetch/install.
        let fx4 = Fixture::new("below-min-install");
        let low = "0.9.0-1";
        let low_bytes = ipk_bytes(low);
        let (opkg4, fetch4) = install_fixture(&fx4, low, &low_bytes);
        let ops4 = PackageOps::new(&fx4.root, &fx4.run, &opkg4, &fetch4);
        let err = ops4.install().expect_err("версия ниже минимальной");
        assert!(err.to_string().contains("ниже минимальной"), "{err}");
        assert!(err.to_string().contains(MINIMUM_VERSION), "{err}");
        assert_eq!(
            fx4.calls(),
            vec![
                call(&opkg4, &["update"]),
                call(&opkg4, &["info", "firc"]),
            ]
        );
        assert!(!fx4.run.exists(), "загрузка не начиналась");

        // Та же проверка для upgrade: запись ниже минимальной отвергается до загрузки.
        let fx5 = Fixture::new("below-min-upgrade");
        fx5.write_control("0.8.5-1");
        let low2 = "0.9.0-2";
        let low2_bytes = ipk_bytes(low2);
        let (opkg5, fetch5) = install_fixture(&fx5, low2, &low2_bytes);
        let ops5 = PackageOps::new(&fx5.root, &fx5.run, &opkg5, &fetch5);
        let err = ops5.upgrade().expect_err("версия ниже минимальной");
        assert!(err.to_string().contains("ниже минимальной"), "{err}");
        assert_eq!(
            fx5.calls(),
            vec![
                call(&opkg5, &["update"]),
                call(&opkg5, &["info", "firc"]),
            ]
        );
        assert!(!fx5.run.exists());

        // Версия не новее установленной — после update/info, до загрузки.
        for (name, candidate) in [
            ("same-version", VERSION),
            ("older-version", "0.9.1-1"),
        ] {
            let fx = Fixture::new(name);
            fx.write_control(VERSION);
            let bytes = ipk_bytes(candidate);
            let (opkg, fetch) = install_fixture(&fx, candidate, &bytes);
            let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
            let err = ops.upgrade().expect_err("не новее");
            assert!(err.to_string().contains("не новее"), "{err}");
            assert_eq!(
                fx.calls(),
                vec![
                    call(&opkg, &["update"]),
                    call(&opkg, &["info", "firc"]),
                ]
            );
            assert!(!fx.run.exists());
        }
    }

    // B31/Q6: ошибка update прекращает операцию без дальнейших команд и без повтора.
    #[test]
    fn b31_update_failure_stops_without_further_commands() {
        let fx = Fixture::new("update-fail");
        let log = fx.log_snippet();
        let opkg = fx.script(
            "opkg",
            &format!(
                "{log}\ncase \"$1\" in\nupdate) printf 'Cannot update feeds https://feed.invalid/secret?token=x\\n' >&2; exit 5 ;;\ninfo) exit 91 ;;\ninstall) exit 92 ;;\nesac"
            ),
        );
        let fetch = fx.script("awgm-fetch", &format!("{log}\nexit 93"));
        let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
        let err = ops.install().expect_err("update упал");
        let text = err.to_string();
        assert!(matches!(err, PackageOpError::Update(_)), "{err}");
        assert!(text.contains("Cannot update feeds"), "{text}");
        assert!(text.contains("[url]"), "{text}");
        assert!(!text.contains("feed.invalid") && !text.contains("token"), "{text}");
        assert_eq!(fx.calls(), vec![call(&opkg, &["update"])]);
        assert!(!fx.run.exists());
        let status = ops.status();
        assert!(!status.busy && status.action.is_none());
        assert_eq!(status.error.as_deref(), Some(text.as_str()));
    }

    // B31/Q6: успешный opkg info больше 2048 байт разбирается целиком, а не по
    // усечённой диагностике; актуальная запись находится в конце вывода.
    #[test]
    fn b31_large_info_is_parsed_without_truncation() {
        let fx = Fixture::new("large-info");
        fx.feeds(&["https://feed.example/entware"]);
        let bytes = ipk_bytes(VERSION);
        let filename = filename_for(VERSION);
        let mut info = String::new();
        for index in 0..60 {
            info.push_str(&format!(
                "Package: other{index}\nVersion: 1.0.{index}\nFilename: other{index}.ipk\n\n"
            ));
        }
        info.push_str(&info_block(
            VERSION,
            &filename,
            &sha256_hex(&bytes),
            Some(bytes.len() as u64),
        ));
        assert!(info.len() > OUTPUT_MAX, "{}", info.len());
        let opkg = simple_opkg(&fx, &info, VERSION);
        let src = fx.dir.path.join("source.ipk");
        fx.write_file(&src, &bytes);
        let fetch = simple_fetch(&fx, &src);
        let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
        ops.install().expect("info разобран целиком");
        let dest = fx.run.join(&filename);
        assert!(!dest.exists());
        assert_eq!(fx.calls().len(), 4);
    }

    // B31/Q6/B17: все стадии отказывают текстом, без повтора; артефакт и .part
    // убираются, ошибка остаётся в статусе до следующей операции.
    #[test]
    fn b31_stage_errors_cleanup_text_and_no_retry() {
        for mode in [
            "fetch",
            "verify-sha",
            "verify-size",
            "verify-ipk",
            "verify-version",
            "info",
            "install",
            "absent",
            "unsupported",
            "mismatch",
        ] {
            let fx = Fixture::new(mode);
            fx.feeds(&["https://feed.example/entware"]);
            let version = VERSION;
            let good = ipk_bytes(version);
            let (record_version, record_sha, record_size, downloaded) = match mode {
                "verify-sha" => (
                    version.to_owned(),
                    "0".repeat(64),
                    Some(good.len() as u64),
                    good.clone(),
                ),
                "verify-size" => (
                    version.to_owned(),
                    sha256_hex(&good),
                    Some(good.len() as u64 + 1),
                    good.clone(),
                ),
                "verify-ipk" => {
                    let bad = b"not an ipk".to_vec();
                    (
                        version.to_owned(),
                        sha256_hex(&bad),
                        Some(bad.len() as u64),
                        bad,
                    )
                }
                "verify-version" => {
                    let old = ipk_bytes("0.9.1-1");
                    (
                        version.to_owned(),
                        sha256_hex(&old),
                        Some(old.len() as u64),
                        old,
                    )
                }
                _ => (
                    version.to_owned(),
                    sha256_hex(&good),
                    Some(good.len() as u64),
                    good.clone(),
                ),
            };
            let filename = filename_for(&record_version);
            let info = info_block(&record_version, &filename, &record_sha, record_size);
            let log = fx.log_snippet();
            let info_q = sh_quote(&fx.info.to_string_lossy());
            let info_dir_q = sh_quote(&fx.root.join("opt/lib/opkg/info").to_string_lossy());
            let control_path_q = sh_quote(
                &fx.root
                    .join("opt/lib/opkg/info/firc.control")
                    .to_string_lossy(),
            );

            let install_body = match mode {
                "install" => "printf 'opkg install failed\\n' >&2; exit 1".to_owned(),
                "absent" => "exit 0".to_owned(),
                "unsupported" => format!(
                    "mkdir -p {info_dir_q}; printf '%s' {} > {control_path_q}; exit 0",
                    sh_quote("Package: firc\nVersion: 0.8.0\n")
                ),
                "mismatch" => format!(
                    "mkdir -p {info_dir_q}; printf '%s' {} > {control_path_q}; exit 0",
                    sh_quote("Package: firc\nVersion: 0.9.3-1\n")
                ),
                _ => format!(
                    "mkdir -p {info_dir_q}; printf '%s' {} > {control_path_q}; exit 0",
                    sh_quote(&format!("Package: firc\nVersion: {version}\n"))
                ),
            };
            let opkg_body = match mode {
                "info" => format!(
                    "{log}\ncase \"$1\" in\nupdate) exit 0 ;;\ninfo) printf 'opkg info failed\\n' >&2; exit 1 ;;\ninstall) exit 92 ;;\nesac"
                ),
                _ => {
                    fx.write_file(&fx.info, info.as_bytes());
                    format!(
                        "{log}\ncase \"$1\" in\nupdate) exit 0 ;;\ninfo) cat {info_q}; exit 0 ;;\ninstall) {install_body} ;;\n*) exit 90 ;;\nesac"
                    )
                }
            };
            let opkg = fx.script("opkg", &opkg_body);

            let fetch_body = match mode {
                "fetch" => format!(
                    "{log}\nprintf 'partial' > \"$2\"\nprintf 'part' > \"$2.part\"\nprintf 'fetch https://feed.invalid/secret/firc.ipk: tls: bad cert\\n' >&2\nexit 1"
                ),
                _ => {
                    let src = fx.dir.path.join("source.ipk");
                    fx.write_file(&src, &downloaded);
                    let src_q = sh_quote(&src.to_string_lossy());
                    format!(
                        "{log}\n[ \"$#\" -eq 2 ] || exit 92\nprintf 'part' > \"$2.part\"\ncp {src_q} \"$2\" || exit 93\nexit 0"
                    )
                }
            };
            let fetch = fx.script("awgm-fetch", &fetch_body);

            let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
            let err = ops.install().expect_err(mode);
            let got = fx.calls();
            let text = err.to_string();
            let dest = fx.run.join(&filename);
            let update_count = got
                .iter()
                .filter(|c| c.first() == Some(&opkg.display().to_string()) && c.get(1).map(String::as_str) == Some("update"))
                .count();
            let fetch_count = got
                .iter()
                .filter(|c| c.first() == Some(&fetch.display().to_string()))
                .count();
            let install_count = got
                .iter()
                .filter(|c| c.first() == Some(&opkg.display().to_string()) && c.get(1).map(String::as_str) == Some("install"))
                .count();
            assert!(update_count <= 1 && fetch_count <= 1 && install_count <= 1, "{mode}: {got:?}");

            match mode {
                "fetch" => {
                    assert_eq!(update_count, 1, "{got:?}");
                    assert_eq!(fetch_count, 1, "{got:?}");
                    assert_eq!(install_count, 0, "{got:?}");
                    assert!(text.contains("tls: bad cert"), "{text}");
                    assert!(!text.contains("feed.invalid") && !text.contains("secret"), "{text}");
                }
                "verify-sha" | "verify-size" | "verify-ipk" | "verify-version" => {
                    assert_eq!(update_count, 1, "{got:?}");
                    assert_eq!(fetch_count, 1, "{got:?}");
                    assert_eq!(install_count, 0, "{got:?}");
                    assert!(matches!(err, PackageOpError::Verify(_)), "{mode}: {err}");
                    if mode == "verify-version" {
                        assert!(text.contains("0.9.1-1") && text.contains(version), "{text}");
                    }
                }
                "info" => {
                    assert_eq!(update_count, 1, "{got:?}");
                    assert_eq!(fetch_count, 0, "{got:?}");
                    assert_eq!(install_count, 0, "{got:?}");
                    assert!(text.contains("opkg info failed"), "{text}");
                }
                "install" => {
                    assert_eq!(update_count, 1, "{got:?}");
                    assert_eq!(fetch_count, 1, "{got:?}");
                    assert_eq!(install_count, 1, "{got:?}");
                    assert!(text.contains("opkg install failed"), "{text}");
                }
                "absent" | "unsupported" | "mismatch" => {
                    assert_eq!(update_count, 1, "{got:?}");
                    assert_eq!(fetch_count, 1, "{got:?}");
                    assert_eq!(install_count, 1, "{got:?}");
                    assert!(matches!(err, PackageOpError::State(_)), "{mode}: {err}");
                    match mode {
                        "absent" => assert!(text.contains("не установлен"), "{text}"),
                        "unsupported" => {
                            assert!(text.contains("0.8.0") && text.contains("не поддерживается"), "{text}")
                        }
                        "mismatch" => {
                            assert!(text.contains("0.9.3-1") && text.contains(version), "{text}")
                        }
                        _ => {}
                    }
                }
                _ => unreachable!(),
            }
            assert!(!dest.exists(), "{mode}: артефакт не удалён");
            assert!(
                !PathBuf::from(format!("{}.part", dest.display())).exists(),
                "{mode}: .part не удалён"
            );
            fx.assert_run_empty();
            let status = ops.status();
            assert!(!status.busy && status.action.is_none(), "{mode}: {status:?}");
            assert_eq!(status.error.as_deref(), Some(text.as_str()), "{mode}");
        }
    }

    // B31/B17: диагностика сохраняет хвост, stderr приоритетнее stdout; большой
    // вывод не прячет причину отказа.
    #[test]
    fn b31_diagnostics_keep_tail_and_stderr_priority() {
        let fx = Fixture::new("diag");
        let bytes = ipk_bytes(VERSION);
        let filename = filename_for(VERSION);
        let (opkg, fetch) = install_fixture(&fx, VERSION, &bytes);
        let log = fx.log_snippet();
        let info_q = sh_quote(&fx.info.to_string_lossy());
        let failing_opkg = fx.script(
            "opkg",
            &format!(
                "{log}\ncase \"$1\" in\nupdate) exit 0 ;;\ninfo) cat {info_q}; exit 0 ;;\ninstall)\n  i=1; while [ \"$i\" -le 200 ]; do printf 'stdout line %s\\n' \"$i\"; i=$((i+1)); done\n  i=1; while [ \"$i\" -le 200 ]; do printf 'stderr line %s\\n' \"$i\" >&2; i=$((i+1)); done\n  printf 'Cannot install package firc: final cause\\n' >&2\n  exit 1 ;;\nesac"
            ),
        );
        let ops = PackageOps::new(&fx.root, &fx.run, &failing_opkg, &fetch);
        let err = ops.install().expect_err("install упал");
        let text = err.to_string();
        assert!(text.contains("Cannot install package firc: final cause"), "{text}");
        assert!(text.contains("stderr line 200"), "{text}");
        assert!(!text.contains("stderr line 1\n"), "{text}");
        assert!(!text.contains("stdout line 200"), "{text}");
        assert!(text.len() <= "opkg install: ".len() + OUTPUT_MAX, "{}", text.len());
        let dest = fx.run.join(&filename);
        assert!(!dest.exists());
        fx.assert_run_empty();
        let _ = opkg;
    }

    // B34/B31: проверка скачанного ipk до установки.
    #[test]
    fn b34_artifact_check_rejects_bad_file_and_spec() {
        let fx = Fixture::new("artifact");
        let good = ipk_bytes(VERSION);
        let path = fx.dir.path.join("firc.ipk");
        fx.write_file(&path, &good);
        let sha = sha256_hex(&good);
        assert_eq!(
            verify_artifact(&path, VERSION, &sha, Some(good.len() as u64)).unwrap(),
            VERSION
        );
        assert!(matches!(
            verify_artifact(&path, VERSION, &"0".repeat(64), None),
            Err(ArtifactError::Verify(VerifyError::Sha256Mismatch { .. }))
        ));
        assert!(matches!(
            verify_artifact(&path, VERSION, &sha, Some(1)),
            Err(ArtifactError::Verify(VerifyError::SizeMismatch { .. }))
        ));
        assert!(matches!(
            verify_artifact(&path, "0.9.1-1", &sha, None),
            Err(ArtifactError::VersionMismatch { .. })
        ));
        assert!(matches!(
            verify_artifact(&path, VERSION, "zz", None),
            Err(ArtifactError::Verify(VerifyError::InvalidSha256))
        ));
        assert!(matches!(
            verify_artifact(&path, "", &sha, None),
            Err(ArtifactError::VersionMismatch { .. })
        ));
        fx.write_file(&path, b"broken");
        let broken_sha = sha256_hex(b"broken");
        assert!(matches!(
            verify_artifact(&path, VERSION, &broken_sha, Some(6)),
            Err(ArtifactError::Ipk(_))
       ));
    }

    // B31/B34: негодная запись opkg info и фиды отклоняются до загрузки.
    #[test]
    fn b31_bad_record_and_feed_are_refused_before_download() {
        let bytes = ipk_bytes(VERSION);
        let filename = filename_for(VERSION);
        let sha = sha256_hex(&bytes);
        let cases: Vec<(&str, Option<&str>, String)> = vec![
            ("no-feeds", None, info_block(VERSION, &filename, &sha, Some(bytes.len() as u64))),
            (
                "http-feed",
                Some("http://feed.example/entware"),
                info_block(VERSION, &filename, &sha, Some(bytes.len() as u64)),
            ),
            (
                "bad-filename-path",
                Some("https://feed.example/entware"),
                info_block(VERSION, "../firc.ipk", &sha, Some(bytes.len() as u64)),
            ),
            (
                "bad-filename-ext",
                Some("https://feed.example/entware"),
                info_block(VERSION, "firc.txt", &sha, Some(bytes.len() as u64)),
            ),
            (
                "bad-filename-prefix",
                Some("https://feed.example/entware"),
                info_block(VERSION, "firc2_1_all.ipk", &sha, Some(bytes.len() as u64)),
            ),
            (
                "missing-sha",
                Some("https://feed.example/entware"),
                format!("Package: firc\nVersion: {VERSION}\nFilename: {filename}\n\n"),
            ),
            (
                "bad-sha",
                Some("https://feed.example/entware"),
                info_block(VERSION, &filename, "abc", Some(bytes.len() as u64)),
            ),
            (
                "bad-size",
                Some("https://feed.example/entware"),
                format!(
                    "Package: firc\nVersion: {VERSION}\nFilename: {filename}\nSHA256sum: {sha}\nSize: 4x\n\n"
                ),
            ),
            (
                "empty-version",
                Some("https://feed.example/entware"),
                info_block("", &filename, &sha, Some(bytes.len() as u64)),
            ),
        ];
        for (name, feed, info) in cases {
            let fx = Fixture::new(name);
            if let Some(feed) = feed {
                fx.feeds(&[feed]);
            }
            let opkg = simple_opkg(&fx, &info, VERSION);
            let fetch = fx.script("awgm-fetch", &format!("{}\nexit 93", fx.log_snippet()));
            let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
            let err = ops.install().expect_err(name);
            assert!(
                matches!(err, PackageOpError::Refused(_) | PackageOpError::Info(_)),
                "{name}: {err}"
            );
            assert_eq!(
                fx.calls(),
                vec![
                    call(&opkg, &["update"]),
                    call(&opkg, &["info", "firc"]),
                ],
                "{name}"
            );
            assert!(!fx.run.exists(), "{name}: загрузка не начиналась");
        }
    }

    // B33: параллельная операция получает Busy без команд и не меняет состояние
    // текущей; статус читается во время операции.
    #[test]
    fn b33_parallel_operation_is_busy_without_side_effects() {
        let fx = Fixture::new("parallel");
        fx.feeds(&["https://feed.example/entware"]);
        let bytes = ipk_bytes(VERSION);
        let filename = filename_for(VERSION);
        let info = info_block(
            VERSION,
            &filename,
            &sha256_hex(&bytes),
            Some(bytes.len() as u64),
        );
        let opkg = simple_opkg(&fx, &info, VERSION);
        let src = fx.dir.path.join("source.ipk");
        fx.write_file(&src, &bytes);
        let entered = fx.dir.path.join("entered.fifo");
        let release = fx.dir.path.join("release.fifo");
        mkfifo(&entered);
        mkfifo(&release);
        let log = fx.log_snippet();
        let entered_q = sh_quote(&entered.to_string_lossy());
        let release_q = sh_quote(&release.to_string_lossy());
        let src_q = sh_quote(&src.to_string_lossy());
        let fetch = fx.script(
            "awgm-fetch",
            &format!(
                "{log}\nprintf 'x' > {entered_q}\ncat {release_q} > /dev/null\ncp {src_q} \"$2\" || exit 93"
            ),
        );
        let ops = Arc::new(PackageOps::new(&fx.root, &fx.run, &opkg, &fetch));
        let op = ops.clone();
        let handle = thread::spawn(move || op.install());

        {
            use std::io::Read;
            let mut fifo = fs::File::open(&entered).expect("вход в fetch");
            let mut byte = [0u8; 1];
            fifo.read_exact(&mut byte).expect("байт входа");
        }
        assert_eq!(
            ops.status(),
            OpStatus {
                busy: true,
                action: Some(Action::Install),
                error: None,
            }
        );
        assert_eq!(ops.install(), Err(PackageOpError::Busy));
        assert_eq!(ops.upgrade(), Err(PackageOpError::Busy));
        assert_eq!(fx.calls().len(), 3, "вторая операция не запускает команд");
        assert_eq!(
            ops.status(),
            OpStatus {
                busy: true,
                action: Some(Action::Install),
                error: None,
            }
        );
        {
            let mut fifo = fs::OpenOptions::new()
                .write(true)
                .open(&release)
                .expect("выпуск fetch");
            fifo.write_all(b"go").expect("сигнал выпуска");
        }
        handle.join().expect("поток операции").expect("установка");
        assert_eq!(ops.status(), OpStatus::default());
        assert_eq!(fx.calls().len(), 4);
        fx.assert_run_empty();
    }

    // B33: ошибка не остаётся навсегда — следующая операция сбрасывает status.error.
    #[test]
    fn b33_next_operation_clears_previous_error() {
        let fx = Fixture::new("clearerr");
        fx.feeds(&["https://feed.example/entware"]);
        let bytes = ipk_bytes(VERSION);
        let filename = filename_for(VERSION);
        let info = info_block(
            VERSION,
            &filename,
            &sha256_hex(&bytes),
            Some(bytes.len() as u64),
        );
        let opkg = simple_opkg(&fx, &info, VERSION);
        let src = fx.dir.path.join("source.ipk");
        fx.write_file(&src, &bytes);
        let flag = fx.dir.path.join("fail.flag");
        fx.write_file(&flag, b"1");
        let log = fx.log_snippet();
        let flag_q = sh_quote(&flag.to_string_lossy());
        let src_q = sh_quote(&src.to_string_lossy());
        let fetch = fx.script(
            "awgm-fetch",
            &format!(
                "{log}\nif [ -e {flag_q} ]; then printf 'fetch failed\\n' >&2; exit 1; fi\ncp {src_q} \"$2\" || exit 93"
            ),
        );
        let ops = PackageOps::new(&fx.root, &fx.run, &opkg, &fetch);
        let err = ops.install().expect_err("первый отказ");
        assert!(err.to_string().contains("fetch failed"), "{err}");
        assert!(ops.status().error.is_some());
        fs::remove_file(&flag).expect("флаг снят");
        ops.install().expect("вторая попытка");
        assert_eq!(ops.status(), OpStatus::default());
        assert!(!fx.run.join(&filename).exists());
        fx.assert_run_empty();
    }

    // B31: SystemRunner передаёт stdin дочернему процессу и сохраняет полный stdout/stderr.
    #[test]
    fn b31_system_runner_passes_stdin_and_captures_output() {
        let fx = Fixture::new("stdin");
        let script = fx.script(
            "echo-stdin",
            "cat > \"$1\"\nprintf 'arg=%s\\n' \"$2\"",
        );
        let out1 = fx.dir.path.join("stdin-1.txt");
        let out1_q = out1.to_string_lossy().into_owned();
        let payload = b"{\"url\":\"https://feed.example/file.ipk\"}\n";
        let got = SystemRunner
            .run(
                &script,
                &[OsString::from(&out1_q), OsString::from("yes")],
                Some(payload),
            )
            .expect("запуск со stdin");
        assert!(got.success, "{got:?}");
        assert_eq!(got.stdout, "arg=yes\n");
        assert!(got.stderr.is_empty(), "{got:?}");
        assert_eq!(fs::read(&out1).unwrap(), payload);

        let out2 = fx.dir.path.join("stdin-2.txt");
        let out2_q = out2.to_string_lossy().into_owned();
        let got = SystemRunner
            .run(
                &script,
                &[OsString::from(&out2_q), OsString::from("none")],
                None,
            )
            .expect("запуск без stdin");
        assert!(got.success, "{got:?}");
        assert!(fs::read(&out2).unwrap().is_empty());
    }
}
