//! Независимая часть пакетных операций FIRC (B31, B33, Q6).
//!
//! Библиотечный слой не управляет меткой `disabled`, остановкой/запуском
//! `fircd`, владением и takeover: эти предусловия остаются вызывающему
//! (B31/B32). Здесь только проверенная последовательность пакетной операции:
//! `awgm-fetch` → проверка артефакта → один `opkg update` → `opkg install`
//! локального ipk (зависимости разрешает opkg) → проверка состояния пакета.
//! Любая ошибка прекращает операцию с текстом и без повтора.

use std::cmp::Ordering;
use std::error::Error;
use std::ffi::OsString;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex, PoisonError};

use crate::ipk::{IpkError, version_from_ipk};
use crate::opkg::{VerifyError, verify_file};
use crate::package::{
    MINIMUM_VERSION, PackageInfo, UnsupportedReason, compare_versions, detect,
};

/// Предел текста вывода команды в ошибке, байт (как `clip(out, 2048)` в Go).
const OUTPUT_MAX: usize = 2048;

/// Источник пакета FIRC: URL для `awgm-fetch` и ожидаемые свойства артефакта.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Artifact {
    pub url: String,
    pub filename: String,
    pub version: String,
    pub sha256: String,
    pub size: Option<u64>,
}

/// Результат запуска внешней команды.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOutput {
    pub success: bool,
    pub output: String,
}

/// Запуск внешних команд; тесты подставляют запись вызовов и сбои.
pub trait CommandRunner: Send + Sync {
    fn run(&self, program: &Path, args: &[OsString]) -> Result<RunOutput, String>;
}

/// Боевой запуск через `std::process::Command`: без shell, stdin — `/dev/null`,
/// stdout и stderr объединены, вывод ограничен [`OUTPUT_MAX`] байтами.
#[derive(Debug, Default, Clone, Copy)]
pub struct SystemRunner;

impl CommandRunner for SystemRunner {
    fn run(&self, program: &Path, args: &[OsString]) -> Result<RunOutput, String> {
        let out = Command::new(program)
            .args(args.iter())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .output()
            .map_err(|e| format!("{}: {e}", program.display()))?;
        let mut text = String::from_utf8_lossy(&out.stdout).into_owned();
        let err = String::from_utf8_lossy(&out.stderr);
        if !err.is_empty() {
            if !text.is_empty() && !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&err);
        }
        Ok(RunOutput {
            success: out.status.success(),
            output: clip(&text, OUTPUT_MAX),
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
    Fetch(String),
    Verify(String),
    Update(String),
    Install(String),
    State(String),
}

impl fmt::Display for PackageOpError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Busy => f.write_str("операция с пакетом уже выполняется"),
            Self::Refused(m) => write!(f, "операция отклонена: {m}"),
            Self::Fetch(m) => write!(f, "awgm-fetch: {m}"),
            Self::Verify(m) => write!(f, "проверка артефакта: {m}"),
            Self::Update(m) => write!(f, "opkg update: {m}"),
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
    EmptyExpectedVersion,
    VersionMismatch { expected: String, actual: String },
}

impl fmt::Display for ArtifactError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Verify(error) => write!(f, "файл не прошёл проверку: {error}"),
            Self::Ipk(error) => write!(f, "пакет не разобран: {error}"),
            Self::EmptyExpectedVersion => f.write_str("ожидаемая версия пакета пуста"),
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
            Self::EmptyExpectedVersion | Self::VersionMismatch { .. } => None,
        }
    }
}

/// Проверяет скачанный ipk: SHA-256, необязательный размер и версию в
/// `control.tar.gz/control`; возвращает версию из пакета.
///
/// Сначала сверяется файл целиком (потоково), затем разбирается ipk; неверный
/// файл не читается как архив пакета. Ожидаемая версия обязательна.
pub fn verify_artifact(
    path: &Path,
    expected_version: &str,
    expected_sha256: &str,
    expected_size: Option<u64>,
) -> Result<String, ArtifactError> {
    if expected_version.trim().is_empty() {
        return Err(ArtifactError::EmptyExpectedVersion);
    }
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
    runner: Arc<dyn CommandRunner>,
    state: Mutex<OpStatus>,
}

impl PackageOps {
    pub fn new(
        root: impl Into<PathBuf>,
        run_dir: impl Into<PathBuf>,
        opkg: impl Into<PathBuf>,
        fetch: impl Into<PathBuf>,
        runner: Arc<dyn CommandRunner>,
    ) -> Self {
        Self {
            root: root.into(),
            run_dir: run_dir.into(),
            opkg: opkg.into(),
            fetch: fetch.into(),
            runner,
            state: Mutex::new(OpStatus::default()),
        }
    }

    pub fn status(&self) -> OpStatus {
        self.state.lock().unwrap_or_else(PoisonError::into_inner).clone()
    }

    /// Установка допустима только при отсутствии пакета FIRC.
    pub fn install(&self, artifact: &Artifact) -> Result<(), PackageOpError> {
        self.run(Action::Install, |ops| {
            check_artifact(artifact)?;
            ops.check_install_state()?;
            ops.run_transaction(artifact)
        })
    }

    /// Обновление допустимо только при установленном пакете и версии новее
    /// установленной.
    pub fn upgrade(&self, artifact: &Artifact) -> Result<(), PackageOpError> {
        self.run(Action::Upgrade, |ops| {
            check_artifact(artifact)?;
            ops.check_upgrade_state(&artifact.version)?;
            ops.run_transaction(artifact)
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

    fn check_upgrade_state(&self, new_version: &str) -> Result<(), PackageOpError> {
        let current = match self.detect()? {
            PackageInfo::Absent => {
                return Err(PackageOpError::Refused("пакет firc не установлен".to_owned()));
            }
            PackageInfo::Ready { version } => version,
            PackageInfo::Unsupported(UnsupportedReason::BinaryWithoutPackage { .. }) => {
                return Err(PackageOpError::Refused(
                    "fircd установлен без пакета firc — обновлять нечего".to_owned(),
                ));
            }
            PackageInfo::Unsupported(UnsupportedReason::VersionBelowMinimum { version, .. }) => {
                if version.is_empty() {
                    return Err(PackageOpError::Refused(
                        "версия установленного пакета firc не определена".to_owned(),
                    ));
                }
                version
            }
        };
        if compare_versions(new_version, &current) != Ordering::Greater {
            return Err(PackageOpError::Refused(format!(
                "версия {new_version} не новее установленной {current}"
            )));
        }
        Ok(())
    }

    fn detect(&self) -> Result<PackageInfo, PackageOpError> {
        detect(&self.root, MINIMUM_VERSION).map_err(|e| PackageOpError::State(e.to_string()))
    }

    fn run_transaction(&self, artifact: &Artifact) -> Result<(), PackageOpError> {
        fs::create_dir_all(&self.run_dir)
            .map_err(|e| PackageOpError::State(format!("{}: {e}", self.run_dir.display())))?;
        let dest = self.run_dir.join(&artifact.filename);
        let artifact_file = ArtifactFile::new(dest);
        artifact_file
            .clear()
            .map_err(|e| PackageOpError::State(format!("{}: {e}", artifact_file.path.display())))?;

        let fetch_args = [
            OsString::from(&artifact.url),
            OsString::from(artifact_file.path.as_os_str()),
        ];
        self.run_command(&self.fetch, &fetch_args, PackageOpError::Fetch)?;
        verify_artifact(
            &artifact_file.path,
            &artifact.version,
            &artifact.sha256,
            artifact.size,
        )
        .map_err(|e| PackageOpError::Verify(e.to_string()))?;

        // Ровно один update на действие пользователя; зависимости ставит opkg.
        self.run_command(&self.opkg, &[OsString::from("update")], PackageOpError::Update)?;
        self.run_command(
            &self.opkg,
            &[
                OsString::from("install"),
                OsString::from(artifact_file.path.as_os_str()),
            ],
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
        variant: fn(String) -> PackageOpError,
    ) -> Result<(), PackageOpError> {
        let out = self
            .runner
            .run(program, args)
            .map_err(|e| variant(command_text(&e)))?;
        if out.success {
            return Ok(());
        }
        Err(variant(command_text(&out.output)))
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

fn check_artifact(artifact: &Artifact) -> Result<(), PackageOpError> {
    validate_url(&artifact.url).map_err(PackageOpError::Refused)?;
    if !valid_filename(&artifact.filename) {
        return Err(PackageOpError::Refused(format!(
            "недопустимое имя файла пакета {:?}",
            artifact.filename
        )));
    }
    if artifact.version.trim().is_empty()
        || artifact.version.bytes().any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
    {
        return Err(PackageOpError::Refused(
            "версия пакета пуста или содержит недопустимые символы".to_owned(),
        ));
    }
    if !valid_sha256(&artifact.sha256) {
        return Err(PackageOpError::Refused(
            "SHA256 пакета должен быть 64 hex-символами".to_owned(),
        ));
    }
    Ok(())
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
        && name.ends_with(".ipk")
        && name
            .bytes()
            .all(|b| b.is_ascii_graphic() && b != b'/' && b != b'\\')
}

fn valid_sha256(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|b| b.is_ascii_hexdigit())
}

fn clip(text: &str, max: usize) -> String {
    if text.len() <= max {
        return text.to_owned();
    }
    let mut end = max;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// Текст сбоя команды: обрезан, trim и URL заменены на `[url]` (B17).
fn command_text(text: &str) -> String {
    let clipped = clip(text.trim(), OUTPUT_MAX);
    let clean = redact_urls(&clipped);
    let clean = clean.trim();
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
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::sync::Condvar;
    use std::thread;
    use tar::{Builder, EntryType, Header};

    const VERSION: &str = "0.9.1-1";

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
            fs::create_dir_all(&path).expect("временный каталог");
            Self { path }
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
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

    fn artifact_for(version: &str, bytes: &[u8]) -> Artifact {
        Artifact {
            url: format!("https://repo.invalid/firc_{version}_kn.ipk"),
            filename: format!("firc_{version}_kn.ipk"),
            version: version.to_owned(),
            sha256: sha256_hex(bytes),
            size: Some(bytes.len() as u64),
        }
    }

    fn write_control(root: &Path, version: &str) {
        let info = root.join("opt/lib/opkg/info");
        fs::create_dir_all(&info).expect("каталог opkg");
        fs::write(
            info.join("firc.control"),
            format!("Package: firc\nVersion: {version}\n"),
        )
        .expect("control");
    }

    fn temp_paths(name: &str) -> (TempDir, PathBuf, PathBuf) {
        let dir = TempDir::new(name);
        let root = dir.path.join("root");
        let run = dir.path.join("run");
        fs::create_dir_all(&root).expect("корень");
        (dir, root, run)
    }

    type Call = (PathBuf, Vec<OsString>);
    type FakeRun = Box<dyn Fn(&Path, &[OsString]) -> Result<RunOutput, String> + Send + Sync>;

    struct FakeRunner {
        calls: Arc<Mutex<Vec<Call>>>,
        run: FakeRun,
    }

    impl CommandRunner for FakeRunner {
        fn run(&self, program: &Path, args: &[OsString]) -> Result<RunOutput, String> {
            self.calls
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push((program.to_path_buf(), args.to_vec()));
            (self.run)(program, args)
        }
    }

    fn fake_ops(
        root: PathBuf,
        run_dir: PathBuf,
        run: impl Fn(&Path, &[OsString]) -> Result<RunOutput, String> + Send + Sync + 'static,
    ) -> (Arc<PackageOps>, Arc<Mutex<Vec<Call>>>, PathBuf, PathBuf) {
        let calls = Arc::new(Mutex::new(Vec::new()));
        let opkg = PathBuf::from("/fake/opkg");
        let fetch = PathBuf::from("/fake/awgm-fetch");
        let ops = PackageOps::new(
            root,
            run_dir,
            &opkg,
            &fetch,
            Arc::new(FakeRunner {
                calls: calls.clone(),
                run: Box::new(run),
            }),
        );
        (Arc::new(ops), calls, opkg, fetch)
    }

    fn calls_snapshot(calls: &Arc<Mutex<Vec<Call>>>) -> Vec<Call> {
        calls
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn args(values: &[&str]) -> Vec<OsString> {
        values.iter().map(OsString::from).collect()
    }

    fn assert_empty_run(run_dir: &Path) {
        if run_dir.exists() {
            let names: Vec<_> = fs::read_dir(run_dir)
                .expect("run_dir читается")
                .map(|e| e.expect("entry").file_name())
                .collect();
            assert!(names.is_empty(), "в run_dir остались файлы: {names:?}");
        }
    }

    // B31/Q6: установка — fetch → проверка → один update → install локального ipk → проверка
    // состояния; артефакт удаляется, файл данных пакета не трогается.
    #[test]
    fn b31_install_fetches_verifies_updates_installs_and_cleans() {
        let (dir, root, run) = temp_paths("seq");
        let bytes = ipk_bytes(VERSION);
        let artifact = artifact_for(VERSION, &bytes);
        let root_for_run = root.clone();
        let bytes_for_run = bytes.clone();
        let url = artifact.url.clone();
        let (ops, calls, opkg, fetch) = fake_ops(root.clone(), run.clone(), move |program, args| {
            if program == Path::new("/fake/awgm-fetch") {
                assert_eq!(args.len(), 2);
                assert_eq!(args[0].to_str(), Some(url.as_str()));
                fs::write(Path::new(&args[1]), &bytes_for_run).expect("файл скачан");
                Ok(RunOutput { success: true, output: "3 bytes\n".into() })
            } else {
                assert_eq!(program, opkg_path());
                match args[0].to_str() {
                    Some("update") => {
                        assert_eq!(args.len(), 1);
                        Ok(RunOutput { success: true, output: "updated".into() })
                    }
                    Some("install") => {
                        assert_eq!(args.len(), 2);
                        assert!(Path::new(&args[1]).is_file(), "ipk ещё на месте перед install");
                        write_control(&root_for_run, VERSION);
                        Ok(RunOutput { success: true, output: "installed".into() })
                    }
                    other => panic!("неожиданная команда opkg: {other:?}"),
                }
            }
        });
        // `opkg_path` в замыкании — та же константа, что в fake_ops.
        ops.install(&artifact).expect("установка");
        let got = calls_snapshot(&calls);
        let dest = run.join(&artifact.filename);
        assert_eq!(
            got,
            vec![
                (fetch, args(&[&artifact.url, dest.to_str().unwrap()])),
                (opkg.clone(), args(&["update"])),
                (opkg, args(&["install", dest.to_str().unwrap()])),
            ]
        );
        assert!(!dest.exists(), "артефакт удалён после установки");
        assert_empty_run(&run);
        assert_eq!(ops.status(), OpStatus::default());
        assert_eq!(
            detect(&root, MINIMUM_VERSION).unwrap(),
            PackageInfo::Ready { version: VERSION.into() }
        );
        assert!(!dir.path.join("data").exists());
    }

    fn opkg_path() -> &'static Path {
        Path::new("/fake/opkg")
    }

    // B31/Q6: обновление — та же последовательность, версия новее; текущий unsupported
    // разрешён, а equal/older отказываются до любых команд.
    #[test]
    fn b31_upgrade_checks_version_and_runs_once() {
        let (dir, root, run) = temp_paths("upseq");
        write_control(&root, "0.9.0");
        let bytes = ipk_bytes(VERSION);
        let artifact = artifact_for(VERSION, &bytes);
        let root_for_run = root.clone();
        let bytes_for_run = bytes.clone();
        let (ops, calls, opkg, fetch) = fake_ops(root, run.clone(), move |program, args| {
            if program == Path::new("/fake/awgm-fetch") {
                fs::write(Path::new(&args[1]), &bytes_for_run).expect("файл скачан");
                Ok(RunOutput { success: true, output: String::new() })
            } else {
                match args[0].to_str() {
                    Some("update") => Ok(RunOutput { success: true, output: String::new() }),
                    Some("install") => {
                        write_control(&root_for_run, VERSION);
                        Ok(RunOutput { success: true, output: String::new() })
                    }
                    other => panic!("неожиданная команда opkg: {other:?}"),
                }
            }
        });
        ops.upgrade(&artifact).expect("обновление");
        let dest = run.join(&artifact.filename);
        assert_eq!(
            calls_snapshot(&calls),
            vec![
                (fetch, args(&[&artifact.url, dest.to_str().unwrap()])),
                (opkg.clone(), args(&["update"])),
                (opkg, args(&["install", dest.to_str().unwrap()])),
            ]
        );
        assert_empty_run(&run);
        assert_eq!(ops.status(), OpStatus::default());
        let _ = dir;
    }

    // B31/B33: неверное состояние/версия — отказ до команд, без изменения пакета и файла.
    #[test]
    fn b31_state_refusals_run_no_commands() {
        let (dir, root, run) = temp_paths("refuse");
        let bytes = ipk_bytes("0.9.2-1");
        let artifact = artifact_for("0.9.2-1", &bytes);
        let same = artifact_for("0.9.1-1", &ipk_bytes("0.9.1-1"));
        let make = |root: &Path, run: &Path| {
            fake_ops(root.to_owned(), run.to_owned(), |_, _| {
                panic!("команда не должна запускаться")
            })
        };

        let (ops, calls, _, _) = make(&root, &run);
        let e = ops.upgrade(&artifact).expect_err("пакет отсутствует");
        assert!(matches!(e, PackageOpError::Refused(_)), "{e}");
        assert!(e.to_string().contains("не установлен"), "{e}");
        assert_eq!(ops.status().error.as_deref(), Some(e.to_string().as_str()));
        assert!(calls_snapshot(&calls).is_empty());

        write_control(&root, "0.9.1-1");
        let (ops, calls, _, _) = make(&root, &run);
        let e = ops.install(&artifact).expect_err("пакет уже установлен");
        assert!(e.to_string().contains("уже установлен") && e.to_string().contains("0.9.1-1"), "{e}");
        assert!(calls_snapshot(&calls).is_empty());

        let old = artifact_for("0.9.0", &ipk_bytes("0.9.0"));
        for candidate in [same, old] {
            let (ops, calls, _, _) = make(&root, &run);
            let e = ops.upgrade(&candidate).expect_err("не новее");
            assert!(e.to_string().contains("не новее"), "{e}");
            assert!(calls_snapshot(&calls).is_empty(), "версия {candidate:?}");
        }

        fs::remove_dir_all(root.join("opt/lib/opkg")).unwrap();
        fs::create_dir_all(root.join("opt/sbin")).unwrap();
        fs::write(root.join("opt/sbin/fircd"), b"x").unwrap();
        let (ops, calls, _, _) = make(&root, &run);
        let e = ops.install(&artifact).expect_err("бинарь без пакета");
        assert!(e.to_string().contains("уже присутствует"), "{e}");
        let (ops, calls2, _, _) = make(&root, &run);
        let e = ops.upgrade(&artifact).expect_err("бинарь без пакета");
        assert!(e.to_string().contains("без пакета"), "{e}");
        assert!(calls_snapshot(&calls).is_empty());
        assert!(calls_snapshot(&calls2).is_empty());
        let _ = dir;
    }

    // B33/Q6: все стадии отказывают текстом, без повтора; артефакт и .part убираются;
    // ошибка остаётся в статусе до следующей операции.
    #[test]
    fn b31_op_errors_are_textual_cleanup_and_do_not_retry() {
        for mode in [
            "fetch",
            "verify-sha",
            "verify-size",
            "verify-ipk",
            "verify-version",
            "update",
            "install",
            "absent",
            "unsupported",
            "mismatch",
        ] {
            let (_dir, root, run) = temp_paths(mode);
            let (bytes, mut artifact) = match mode {
                "verify-ipk" => {
                    let b = b"not an ipk".to_vec();
                    let a = artifact_for(VERSION, &b);
                    (b, a)
                }
                "verify-version" => {
                    let b = ipk_bytes("0.9.2-1");
                    let a = artifact_for(VERSION, &b);
                    (b, a)
                }
                _ => {
                    let b = ipk_bytes(VERSION);
                    let a = artifact_for(VERSION, &b);
                    (b, a)
                }
            };
            match mode {
                "verify-sha" => artifact.sha256 = "0".repeat(64),
                "verify-size" => artifact.size = Some((bytes.len() + 1) as u64),
                _ => {}
            }
            let root_for_run = root.clone();
            let bytes_for_run = bytes.clone();
            let mode_s = mode.to_owned();
            let (ops, calls, opkg, fetch) = fake_ops(root, run.clone(), move |program, a| {
                if program == Path::new("/fake/awgm-fetch") {
                    let dest = Path::new(&a[1]);
                    if mode_s == "fetch" {
                        fs::write(dest, b"partial").unwrap();
                        fs::write(format!("{}.part", dest.display()), b"part").unwrap();
                        return Ok(RunOutput {
                            success: false,
                            output: "fetch https://feed.invalid/secret/firc.ipk: tls: bad cert".into(),
                        });
                    }
                    fs::write(dest, &bytes_for_run).unwrap();
                    return Ok(RunOutput { success: true, output: "ok".into() });
                }
                match a[0].to_str() {
                    Some("update") if mode_s == "update" => Ok(RunOutput {
                        success: false,
                        output: "opkg update: feed down https://feed.invalid/a?token=x\n".into(),
                    }),
                    Some("update") => Ok(RunOutput { success: true, output: String::new() }),
                    Some("install") if mode_s == "install" => Ok(RunOutput {
                        success: false,
                        output: "opkg: no such package".into(),
                    }),
                    Some("install") => {
                        match mode_s.as_str() {
                            "unsupported" => write_control(&root_for_run, "0.8.0"),
                            "mismatch" => write_control(&root_for_run, "0.9.2-1"),
                            "absent" => {}
                            _ => write_control(&root_for_run, VERSION),
                        }
                        Ok(RunOutput { success: true, output: String::new() })
                    }
                    other => panic!("неожиданная команда opkg: {other:?}"),
                }
            });
            let err = ops.install(&artifact).expect_err("операция должна отказать");
            let got = calls_snapshot(&calls);
            let update_count = got
                .iter()
                .filter(|(p, a)| p == &opkg && a[0].to_str() == Some("update"))
                .count();
            let install_count = got
                .iter()
                .filter(|(p, a)| p == &opkg && a[0].to_str() == Some("install"))
                .count();
            let text = err.to_string();
            match mode {
                "fetch" => {
                    assert_eq!(got.len(), 1, "{got:?}");
                    assert_eq!(got[0].0, fetch);
                    assert!(text.contains("tls: bad cert"), "{text}");
                    assert!(!text.contains("feed.invalid") && !text.contains("secret"), "{text}");
                }
                "verify-sha" | "verify-size" | "verify-ipk" | "verify-version" => {
                    assert_eq!(got.len(), 1, "{mode}: {got:?}");
                    assert!(matches!(err, PackageOpError::Verify(_)), "{mode}: {err}");
                    assert_eq!(update_count, 0);
                    assert_eq!(install_count, 0);
                    if mode == "verify-version" {
                        assert!(text.contains("0.9.2-1") && text.contains(VERSION), "{text}");
                    }
                }
                "update" => {
                    assert_eq!(update_count, 1, "{got:?}");
                    assert_eq!(install_count, 0);
                    assert!(text.contains("feed down"), "{text}");
                    assert!(!text.contains("feed.invalid") && !text.contains("token"), "{text}");
                }
                "install" => {
                    assert_eq!(update_count, 1, "{got:?}");
                    assert_eq!(install_count, 1);
                    assert!(text.contains("no such package"), "{text}");
                }
                "absent" | "unsupported" | "mismatch" => {
                    assert_eq!(update_count, 1);
                    assert_eq!(install_count, 1);
                    assert!(matches!(err, PackageOpError::State(_)), "{mode}: {err}");
                    match mode {
                        "absent" => assert!(text.contains("не установлен"), "{text}"),
                        "unsupported" => assert!(text.contains("0.8.0") && text.contains("не поддерживается"), "{text}"),
                        "mismatch" => assert!(text.contains("0.9.2-1") && text.contains(VERSION), "{text}"),
                        _ => {}
                    }
                }
                _ => unreachable!(),
            }
            // Одна попытка каждой команды, никаких повторов.
            assert!(update_count <= 1 && install_count <= 1, "{mode}: {got:?}");
            assert_empty_run(&run);
            let status = ops.status();
            assert!(!status.busy && status.action.is_none(), "{mode}: {status:?}");
            assert_eq!(status.error.as_deref(), Some(text.as_str()), "{mode}");
            let _ = opkg;
        }
    }

    // B34/B31: проверка артефакта до запуска opkg; неверная спецификация отклоняется без команд.
    #[test]
    fn b34_artifact_check_and_spec_validation() {
        let dir = TempDir::new("artifact");
        let good = ipk_bytes(VERSION);
        let path = dir.path.join("firc.ipk");
        fs::write(&path, &good).unwrap();
        let sha = sha256_hex(&good);
        assert_eq!(verify_artifact(&path, VERSION, &sha, Some(good.len() as u64)).unwrap(), VERSION);
        assert!(matches!(
            verify_artifact(&path, "", &sha, None),
            Err(ArtifactError::EmptyExpectedVersion)
        ));
        assert!(matches!(
            verify_artifact(&path, VERSION, &"0".repeat(64), None),
            Err(ArtifactError::Verify(VerifyError::Sha256Mismatch { .. }))
        ));
        assert!(matches!(
            verify_artifact(&path, VERSION, &sha, Some(1)),
            Err(ArtifactError::Verify(VerifyError::SizeMismatch { .. }))
        ));
        assert!(matches!(
            verify_artifact(&path, "0.9.2-1", &sha, None),
            Err(ArtifactError::VersionMismatch { .. })
        ));
        assert!(matches!(
            verify_artifact(&path, VERSION, "zz", None),
            Err(ArtifactError::Verify(VerifyError::InvalidSha256))
        ));
        fs::write(&path, b"broken").unwrap();
        let broken_sha = sha256_hex(b"broken");
        assert!(matches!(
            verify_artifact(&path, VERSION, &broken_sha, Some(6)),
            Err(ArtifactError::Ipk(_))
        ));

        let root = dir.path.join("root");
        let run = dir.path.join("run");
        fs::create_dir_all(&root).unwrap();
        let (ops, calls, _, _) = fake_ops(root, run, |_, _| panic!("команда не должна зваться"));
        let valid = artifact_for(VERSION, &good);
        let bad = [
            Artifact { url: "http://repo.invalid/firc.ipk".into(), ..valid.clone() },
            Artifact { url: "https://repo.invalid/a b.ipk".into(), ..valid.clone() },
            Artifact { url: "https://user@repo.invalid/firc.ipk".into(), ..valid.clone() },
            Artifact { filename: "../firc.ipk".into(), ..valid.clone() },
            Artifact { filename: "firc.txt".into(), ..valid.clone() },
            Artifact { version: " ".into(), ..valid.clone() },
            Artifact { version: "0.9.1 1".into(), ..valid.clone() },
            Artifact { sha256: "abc".into(), ..valid.clone() },
            Artifact { sha256: "z".repeat(64), ..valid.clone() },
        ];
        for artifact in bad {
            let err = ops.install(&artifact).expect_err("негодная спецификация");
            assert!(matches!(err, PackageOpError::Refused(_)), "{artifact:?}: {err}");
            assert!(calls_snapshot(&calls).is_empty(), "{artifact:?}");
        }
    }

    struct Gate {
        state: Mutex<(bool, bool)>,
        cv: Condvar,
    }

    impl Gate {
        fn new() -> Self {
            Self { state: Mutex::new((false, false)), cv: Condvar::new() }
        }

        fn block(&self) {
            let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            s.0 = true;
            self.cv.notify_all();
            while !s.1 {
                s = self.cv.wait(s).unwrap_or_else(PoisonError::into_inner);
            }
        }

        fn wait_entered(&self) {
            let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            while !s.0 {
                s = self.cv.wait(s).unwrap_or_else(PoisonError::into_inner);
            }
        }

        fn release(&self) {
            let mut s = self.state.lock().unwrap_or_else(PoisonError::into_inner);
            s.1 = true;
            self.cv.notify_all();
        }
    }

    // B33: во время операции статус читается, вторая операция получает Busy без команд и
    // не меняет состояние первой; после завершения блокировка снята.
    #[test]
    fn b33_parallel_operation_is_busy_without_side_effects() {
        let (_dir, root, run) = temp_paths("parallel");
        let bytes = ipk_bytes(VERSION);
        let artifact = artifact_for(VERSION, &bytes);
        let gate = Arc::new(Gate::new());
        let gate_run = gate.clone();
        let root_for_run = root.clone();
        let bytes_for_run = bytes.clone();
        let (ops, calls, _, _) = fake_ops(root, run.clone(), move |program, args| {
            if program == Path::new("/fake/awgm-fetch") {
                gate_run.block();
                fs::write(Path::new(&args[1]), &bytes_for_run).unwrap();
                Ok(RunOutput { success: true, output: String::new() })
            } else {
                match args[0].to_str() {
                    Some("update") => Ok(RunOutput { success: true, output: String::new() }),
                    Some("install") => {
                        write_control(&root_for_run, VERSION);
                        Ok(RunOutput { success: true, output: String::new() })
                    }
                    other => panic!("неожиданная opkg {other:?}"),
                }
            }
        });
        let op = ops.clone();
        let art = artifact.clone();
        let handle = thread::spawn(move || op.install(&art));
        gate.wait_entered();
        assert_eq!(
            ops.status(),
            OpStatus { busy: true, action: Some(Action::Install), error: None }
        );
        let second = artifact_for("0.9.2-1", &ipk_bytes("0.9.2-1"));
        assert_eq!(ops.install(&second), Err(PackageOpError::Busy));
        assert_eq!(ops.upgrade(&second), Err(PackageOpError::Busy));
        assert_eq!(calls_snapshot(&calls).len(), 1, "вторая операция не запускает команд");
        assert_eq!(
            ops.status(),
            OpStatus { busy: true, action: Some(Action::Install), error: None }
        );
        gate.release();
        handle.join().expect("поток операции").expect("установка");
        assert_eq!(ops.status(), OpStatus::default());
        assert_eq!(calls_snapshot(&calls).len(), 3);
        assert_empty_run(&run);
    }

    // B33: ошибка не остаётся навсегда — следующая операция сбрасывает status.error.
    #[test]
    fn b33_next_operation_clears_previous_error() {
        let (_dir, root, run) = temp_paths("clearerr");
        let bytes = ipk_bytes(VERSION);
        let artifact = artifact_for(VERSION, &bytes);
        let fail = Arc::new(std::sync::atomic::AtomicBool::new(true));
        let fail_run = fail.clone();
        let root_for_run = root.clone();
        let bytes_for_run = bytes.clone();
        let (ops, _, _, _) = fake_ops(root, run.clone(), move |program, args| {
            if program == Path::new("/fake/awgm-fetch") {
                fs::write(Path::new(&args[1]), &bytes_for_run).unwrap();
                return Ok(RunOutput { success: true, output: String::new() });
            }
            match args[0].to_str() {
                Some("update") if fail_run.load(AtomicOrdering::Acquire) => {
                    Ok(RunOutput { success: false, output: "feed down".into() })
                }
                Some("update") => Ok(RunOutput { success: true, output: String::new() }),
                Some("install") => {
                    write_control(&root_for_run, VERSION);
                    Ok(RunOutput { success: true, output: String::new() })
                }
                other => panic!("неожиданная opkg {other:?}"),
            }
        });
        let err = ops.install(&artifact).expect_err("первый отказ");
        assert!(ops.status().error.is_some(), "{err}");
        fail.store(false, AtomicOrdering::Release);
        ops.install(&artifact).expect("вторая попытка");
        assert_eq!(ops.status(), OpStatus::default());
        assert_empty_run(&run);
    }

    #[test]
    fn b34_system_runner_invokes_exact_argv_and_captures_output() {
        let dir = TempDir::new("real");
        let root = dir.path.join("root");
        let run_dir = dir.path.join("run");
        let script_dir = dir.path.join("bin");
        fs::create_dir_all(&root).unwrap();
        fs::create_dir_all(&script_dir).unwrap();
        let bytes = ipk_bytes(VERSION);
        let src = dir.path.join("source.ipk");
        fs::write(&src, &bytes).unwrap();
        let fetch_log = dir.path.join("fetch.log");
        let opkg_log = dir.path.join("opkg.log");
        let fetch_script = script_dir.join("awgm-fetch");
        fs::write(
            &fetch_script,
            format!(
                "#!/bin/sh\n[ \"$#\" -eq 2 ] || exit 90\nprintf '%s\\n%s\\n' \"$1\" \"$2\" > '{}'\ncp '{}' \"$2\" || exit 91\nprintf 'fetched\\n'\n",
                fetch_log.display(),
                src.display()
            ),
        )
        .unwrap();
        let opkg_script = script_dir.join("opkg");
        fs::write(
            &opkg_script,
            format!(
                "#!/bin/sh\nprintf '%s\\n' \"$*\" >> '{}'\nif [ \"$1\" = update ]; then exit 0; fi\nif [ \"$1\" = install ]; then mkdir -p '{}/opt/lib/opkg/info' && printf 'Package: firc\\nVersion: {}\\n' > '{}/opt/lib/opkg/info/firc.control'; exit 0; fi\nexit 92\n",
                opkg_log.display(),
                root.display(),
                VERSION,
                root.display()
            ),
        )
        .unwrap();
        for p in [&fetch_script, &opkg_script] {
            let mut perms = fs::metadata(p).unwrap().permissions();
            perms.set_mode(0o755);
            fs::set_permissions(p, perms).unwrap();
        }
        let artifact = artifact_for(VERSION, &bytes);
        let ops = PackageOps::new(
            &root,
            &run_dir,
            &opkg_script,
            &fetch_script,
            Arc::new(SystemRunner),
        );
        ops.install(&artifact).expect("установка реальными процессами");
        let dest = run_dir.join(&artifact.filename);
        assert_eq!(
            fs::read_to_string(&fetch_log).unwrap(),
            format!("{}\n{}\n", artifact.url, dest.display())
        );
        assert_eq!(
            fs::read_to_string(&opkg_log).unwrap(),
            format!("update\ninstall {}\n", dest.display())
        );
        assert_empty_run(&run_dir);
        assert_eq!(ops.status(), OpStatus::default());

        // Ненулевой выход и stderr: текст сохраняется, URL вырезается.
        let fail_script = script_dir.join("fail-fetch");
        fs::write(
            &fail_script,
            "#!/bin/sh\nprintf 'boom https://feed.invalid/private?token=x\\n' >&2\nexit 7\n",
        )
        .unwrap();
        let mut perms = fs::metadata(&fail_script).unwrap().permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&fail_script, perms).unwrap();
        let artifact2 = artifact_for("0.9.2-1", &ipk_bytes("0.9.2-1"));
        fs::remove_dir_all(root.join("opt/lib/opkg")).unwrap();
        let ops2 = PackageOps::new(&root, &run_dir, &opkg_script, &fail_script, Arc::new(SystemRunner));
        let err = ops2.install(&artifact2).expect_err("fetch падает");
        let text = err.to_string();
        assert!(text.contains("boom"), "{text}");
        assert!(!text.contains("feed.invalid") && !text.contains("token"), "{text}");
        assert_empty_run(&run_dir);
    }
}
