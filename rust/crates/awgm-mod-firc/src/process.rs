use std::error::Error;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::thread;

use crate::package::{PackageInfo, is_supported};

/// Минимальная версия FIRC с изменениями PR firc #89.
///
/// В 0.9.2 этих изменений ещё нет. Следующий релиз 0.9.3 должен выйти с ними;
/// до его выпуска сборочные версии `0.9.3~git…` отклоняются, потому что не
/// доказывают наличие изменений. Поэтому production-запуск закрыт до выхода
/// 0.9.3 или отдельного маркера возможностей upstream.
pub const MINIMUM_EXTERNAL_LIFECYCLE_VERSION: &str = "0.9.3";

/// Проверенный запуск существующего `fircd`.
///
/// Поля закрыты: значение можно получить только через [`LaunchSpec::authorize`],
/// который проверяет установленный пакет и минимальную версию.
#[derive(Debug, Clone)]
pub struct LaunchSpec {
    executable: PathBuf,
    config: PathBuf,
}

/// Отказ допустить бинарь к production-запуску.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchRefused {
    NotReady(PackageInfo),
    VersionBelowMinimum { version: String, minimum: String },
}

impl fmt::Display for LaunchRefused {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotReady(info) => write!(f, "пакет firc не готов к запуску: {info:?}"),
            Self::VersionBelowMinimum { version, minimum } => write!(
                f,
                "версия firc {version} ниже минимальной для внешнего управления {minimum}"
            ),
        }
    }
}

impl Error for LaunchRefused {}

impl LaunchSpec {
    /// Разрешает запуск executable с конфигурацией для установленного пакета.
    ///
    /// Проверяется версия из метаданных установленного пакета; сам бинарь не
    /// опрашивается, путь к нему вызывающий берёт из доверенной установки.
    /// Группа процессов не меняется: дочерний процесс наследует группу модуля.
    pub fn authorize(
        executable: impl Into<PathBuf>,
        config: impl Into<PathBuf>,
        package: &PackageInfo,
    ) -> Result<Self, LaunchRefused> {
        let PackageInfo::Ready { version } = package else {
            return Err(LaunchRefused::NotReady(package.clone()));
        };
        if !is_supported(version, MINIMUM_EXTERNAL_LIFECYCLE_VERSION) {
            return Err(LaunchRefused::VersionBelowMinimum {
                version: version.clone(),
                minimum: MINIMUM_EXTERNAL_LIFECYCLE_VERSION.to_owned(),
            });
        }
        Ok(Self {
            executable: executable.into(),
            config: config.into(),
        })
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    pub fn config(&self) -> &Path {
        &self.config
    }
}

/// Ошибка запуска дочернего процесса.
#[derive(Debug)]
pub struct SpawnError {
    executable: PathBuf,
    source: io::Error,
}

impl SpawnError {
    pub fn executable(&self) -> &Path {
        &self.executable
    }
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.executable.display(), self.source)
    }
}

impl Error for SpawnError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// Ошибка отправки SIGTERM.
#[derive(Debug)]
pub enum TerminateError {
    NotRunning,
    Io(io::Error),
}

impl fmt::Display for TerminateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunning => write!(f, "fircd уже не запущен"),
            Self::Io(error) => write!(f, "SIGTERM fircd: {error}"),
        }
    }
}

impl Error for TerminateError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Io(error) => Some(error),
            Self::NotRunning => None,
        }
    }
}

/// Ошибка ожидания завершения.
#[derive(Debug)]
pub struct WaitError {
    source: io::Error,
}

impl fmt::Display for WaitError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "ожидание fircd: {}", self.source)
    }
}

impl Error for WaitError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// Ошибка шага [`FircdProcess::shutdown`].
#[derive(Debug)]
pub enum ShutdownError {
    Terminate(TerminateError),
    Wait(WaitError),
}

impl fmt::Display for ShutdownError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Terminate(error) => error.fmt(f),
            Self::Wait(error) => error.fmt(f),
        }
    }
}

impl Error for ShutdownError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        match self {
            Self::Terminate(error) => Some(error),
            Self::Wait(error) => Some(error),
        }
    }
}

/// Владелец запущенного foreground-процесса `fircd`.
///
/// Контракт владения:
/// - `spawn` передаёт исключительное владение `Child` и не ждёт готовности
///   демона;
/// - `wait` и `shutdown` потребляют значение, дожидаются процесса и
///   перехватывают его; после них дочернего процесса в системе не остаётся;
/// - `terminate` только посылает SIGTERM и требует последующего `wait` или
///   `shutdown`;
/// - `Drop` — аварийный путь, если владение не завершили явно. Он никогда не
///   ждёт: неблокирующе проверяет уже завершившийся процесс, живому посылает
///   SIGTERM best-effort и передаёт перехват временному потоку. Статус выхода
///   в этом пути теряется; если поток создать не удалось, перехват не
///   гарантируется. Группа процессов не меняется.
#[must_use = "fircd должен быть перехвачен через wait или shutdown"]
#[derive(Debug)]
pub struct FircdProcess {
    child: Option<Child>,
    pid: u32,
}

impl FircdProcess {
    /// Запускает проверенный `fircd` в foreground.
    ///
    /// stdin закрыт, stdout/stderr направлены в `/dev/null`: вывод не
    /// буферизуется, не логируется и не используется как признак жизни или
    /// готовности, поэтому память не зависит от его объёма, а pipe не может
    /// переполниться. Новая сессия и группа процессов не создаются.
    /// Успешный возврат означает только запуск процесса, не готовность демона.
    pub fn spawn(spec: LaunchSpec) -> Result<Self, SpawnError> {
        let executable = spec.executable.clone();
        let child = Command::new(&spec.executable)
            .arg("--config")
            .arg(&spec.config)
            .arg("--output-floor")
            .arg("error")
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|source| SpawnError { executable, source })?;
        let pid = child.id();
        Ok(Self {
            child: Some(child),
            pid,
        })
    }

    /// PID дочернего процесса.
    pub fn id(&self) -> u32 {
        self.pid
    }

    /// Отправляет SIGTERM только `fircd`.
    ///
    /// Сигнал не заменяет ожидание: после него нужен [`Self::wait`] или
    /// [`Self::shutdown`]. `tunvless` завершает teardown самого `fircd`.
    pub fn terminate(&mut self) -> Result<(), TerminateError> {
        if self.child.is_none() {
            return Err(TerminateError::NotRunning);
        }
        // SAFETY: pid получен от собственного Child и ещё не был перехвачен;
        // kill не разыменовывает память и безопасен для чужого pid.
        let rc = unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGTERM) };
        if rc == 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.raw_os_error() == Some(libc::ESRCH) {
            Err(TerminateError::NotRunning)
        } else {
            Err(TerminateError::Io(error))
        }
    }

    /// Блокирующе ждёт завершения и перехватывает процесс.
    ///
    /// Потребляет владение: повторный `wait` невозможен. `Drop` после
    /// успешного `wait` ничего не сигналит и не ждёт.
    pub fn wait(mut self) -> Result<ExitStatus, WaitError> {
        let mut child = self
            .child
            .take()
            .expect("FircdProcess владеет Child до wait или shutdown");
        child.wait().map_err(|source| WaitError { source })
    }

    /// Отправляет SIGTERM и блокирующе ждёт завершения.
    pub fn shutdown(mut self) -> Result<ExitStatus, ShutdownError> {
        self.terminate().map_err(ShutdownError::Terminate)?;
        self.wait().map_err(ShutdownError::Wait)
    }
}

impl Drop for FircdProcess {
    fn drop(&mut self) {
        let Some(mut child) = self.child.take() else {
            return;
        };
        // Неблокирующая проверка: уже завершившийся процесс перехватывается
        // здесь же, а при ошибке состояние неизвестно и сигналить нельзя.
        match child.try_wait() {
            Ok(Some(_)) => return,
            Ok(None) => {}
            Err(_) => return,
        }
        // SAFETY: pid принадлежит нашему Child и ещё не перехвачен.
        let _ = unsafe { libc::kill(self.pid as libc::pid_t, libc::SIGTERM) };
        // Ожидание в Drop запрещено: поток перехватит процесс, не блокируя
        // вызывающего. Он появляется только на аварийном пути; штатные
        // wait/shutdown потоков не создают. Если поток не создался, Drop
        // возвращается без ожидания и перехват остаётся невыполненным.
        let _ = spawn_reaper(child);
    }
}

fn spawn_reaper(mut child: Child) -> io::Result<thread::JoinHandle<()>> {
    thread::Builder::new()
        .name("fircd-reap".to_owned())
        .spawn(move || {
            let _ = child.wait();
        })
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::{self, File};
    use std::io::Read;
    use std::os::unix::fs::PermissionsExt;
    use std::os::unix::process::ExitStatusExt;
    use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
    use std::time::{SystemTime, UNIX_EPOCH};

    // Гонка ETXTBSY: пока открыт write-fd только что записанного скрипта,
    // fork в параллельном тесте наследует этот fd до своего exec, и exec
    // скрипта получает "Text file busy". Запись скрипта берёт write-lock,
    // любой spawn - read-lock: fork не происходит при открытом write-fd.
    static SPAWN_GUARD: std::sync::RwLock<()> = std::sync::RwLock::new(());

    fn spawn_guarded(spec: LaunchSpec) -> Result<FircdProcess, SpawnError> {
        let _guard = SPAWN_GUARD.read().unwrap_or_else(|e| e.into_inner());
        FircdProcess::spawn(spec)
    }

    const READY_VERSION: &str = "0.9.3";

    struct TempDir {
        path: PathBuf,
    }

    impl TempDir {
        fn new() -> Self {
            static NEXT: AtomicU64 = AtomicU64::new(0);
            let nonce = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("время не должно идти назад")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "awgm-mod-firc-process-{}-{nanos}-{nonce}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("временный каталог создаётся");
            Self { path }
        }

        fn script(&self, name: &str, body: &str) -> PathBuf {
            let _guard = SPAWN_GUARD.write().unwrap_or_else(|e| e.into_inner());
            let path = self.path.join(name);
            fs::write(&path, format!("#!/bin/sh\nset -eu\n{body}\n")).expect("скрипт записывается");
            let mut permissions = fs::metadata(&path).expect("метаданные").permissions();
            permissions.set_mode(0o755);
            fs::set_permissions(&path, permissions).expect("права скрипта");
            path
        }

        fn fifo(&self, name: &str) -> PathBuf {
            use std::os::unix::ffi::OsStrExt;
            let path = self.path.join(name);
            let raw = std::ffi::CString::new(path.as_os_str().as_bytes()).expect("в пути нет NUL");
            // SAFETY: mkfifo не разыменовывает память и получает валидный C-путь.
            assert_eq!(0, unsafe { libc::mkfifo(raw.as_ptr(), 0o600) });
            path
        }
    }

    impl Drop for TempDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

    fn spec(dir: &TempDir, script: &Path) -> LaunchSpec {
        LaunchSpec::authorize(
            script,
            dir.path.join("firc.conf"),
            &PackageInfo::Ready {
                version: READY_VERSION.to_owned(),
            },
        )
        .expect("версия разрешена")
    }

    fn read_byte(path: &Path) {
        let mut byte = [0u8; 1];
        File::open(path)
            .expect("FIFO открывается")
            .read_exact(&mut byte)
            .expect("байт синхронизации читается");
    }

    fn assert_reaped(pid: u32) {
        // SAFETY: kill с сигналом 0 проверяет существование процесса и не
        // разыменовывает память; pid принадлежал запущенному нами процессу.
        assert_eq!(-1, unsafe { libc::kill(pid as libc::pid_t, 0) });
        assert_eq!(Some(libc::ESRCH), io::Error::last_os_error().raw_os_error());
    }

    // B35: production-запуск разрешён только для совместимой версии.
    #[test]
    fn b35_authorize_requires_version_with_external_lifecycle() {
        let dir = TempDir::new();
        for (version, allowed) in [
            ("0.9.2-1", false),
            ("0.9.3~git20261221120000.abcdef1-1", false),
            ("0.9.3-1", true),
            ("0.9.4~git20270101000000.abcdef1-1", true),
            ("0.10.0", true),
        ] {
            let result = LaunchSpec::authorize(
                "/opt/sbin/fircd",
                "/opt/etc/firc/firc.conf",
                &PackageInfo::Ready {
                    version: version.to_owned(),
                },
            );
            assert_eq!(result.is_ok(), allowed, "{version}");
            if !allowed {
                assert!(matches!(
                    result.expect_err("должен быть отказ"),
                    LaunchRefused::VersionBelowMinimum { .. }
                ));
            }
        }
        for info in [
            PackageInfo::Absent,
            PackageInfo::Unsupported(crate::UnsupportedReason::BinaryWithoutPackage {
                path: PathBuf::from("/opt/sbin/fircd"),
            }),
        ] {
            assert!(matches!(
                LaunchSpec::authorize("/opt/sbin/fircd", dir.path.join("firc.conf"), &info),
                Err(LaunchRefused::NotReady(_))
            ));
        }
    }

    // B35: нормальный exit status сохраняется, процесс перехватывается.
    #[test]
    fn b35_wait_returns_exit_code_and_reaps() {
        let dir = TempDir::new();
        let script = dir.script("exit42.sh", "exit 42");
        let process = spawn_guarded(spec(&dir, &script)).expect("запуск");
        let pid = process.id();
        let status = process.wait().expect("ожидание");
        assert_eq!(status.code(), Some(42));
        assert_reaped(pid);
    }

    // B35: большой поток stdout/stderr не блокирует процесс и не копится в памяти.
    #[test]
    fn b35_output_is_discarded_without_blocking() {
        let dir = TempDir::new();
        let script = dir.script(
            "noisy.sh",
            "dd if=/dev/zero bs=1024 count=256 2>/dev/null\n\
             dd if=/dev/zero bs=1024 count=256 of=/dev/stderr 2>/dev/null\n\
             exit 42",
        );
        let process = spawn_guarded(spec(&dir, &script)).expect("запуск");
        let pid = process.id();
        let status = process.wait().expect("ожидание");
        assert_eq!(status.code(), Some(42));
        assert_reaped(pid);
    }

    // B35: аварийный сигнал виден в exit status, процесс перехватывается.
    #[test]
    fn b35_wait_reports_signal_exit() {
        let dir = TempDir::new();
        let script = dir.script("signal.sh", "kill -KILL $$");
        let process = spawn_guarded(spec(&dir, &script)).expect("запуск");
        let pid = process.id();
        let status = process.wait().expect("ожидание");
        assert_eq!(status.signal(), Some(libc::SIGKILL));
        assert_eq!(status.code(), None);
        assert_reaped(pid);
    }

    // B35: SIGTERM завершает процесс, shutdown ждёт и перехватывает.
    #[test]
    fn b35_shutdown_sends_sigterm_and_reaps() {
        let dir = TempDir::new();
        let ready = dir.fifo("ready");
        let script = dir.script(
            "sleep.sh",
            &format!("printf x > '{}'\nexec /bin/sleep 30", ready.display()),
        );
        let process = spawn_guarded(spec(&dir, &script)).expect("запуск");
        let pid = process.id();
        read_byte(&ready);
        let status = process.shutdown().expect("остановка");
        assert_eq!(status.signal(), Some(libc::SIGTERM));
        assert_reaped(pid);
    }

    // B35: terminate отделён от wait; обработчик SIGTERM может вернуть свой код.
    #[test]
    fn b35_terminate_is_separate_from_wait() {
        let dir = TempDir::new();
        let ready = dir.fifo("ready");
        let script = dir.script(
            "trap.sh",
            &format!(
                "trap 'exit 7' TERM\nprintf x > '{}'\nwhile :; do :; done",
                ready.display()
            ),
        );
        let mut process = spawn_guarded(spec(&dir, &script)).expect("запуск");
        let pid = process.id();
        read_byte(&ready);
        process.terminate().expect("SIGTERM");
        let status = process.wait().expect("ожидание");
        assert_eq!(status.code(), Some(7));
        assert_reaped(pid);
    }

    // B35: ошибка запуска отделена от exit status.
    #[test]
    fn b35_spawn_error_reports_executable() {
        let dir = TempDir::new();
        let missing = dir.path.join("missing-fircd");
        let process = spawn_guarded(spec(&dir, &missing));
        let error = process.expect_err("запуск должен упасть");
        assert_eq!(error.executable(), missing);

        let not_executable = dir.path.join("not-executable");
        fs::write(&not_executable, "#!/bin/sh\nexit 0\n").expect("файл записывается");
        let mut permissions = fs::metadata(&not_executable)
            .expect("метаданные")
            .permissions();
        permissions.set_mode(0o644);
        fs::set_permissions(&not_executable, permissions).expect("права файла");
        let process = spawn_guarded(spec(&dir, &not_executable));
        let error = process.expect_err("запуск без execute должен упасть");
        assert_eq!(error.executable(), not_executable);
    }

    // B35: потомки остаются в группе процессов модуля, новая сессия не создаётся.
    #[test]
    fn b35_child_and_descendant_inherit_module_process_group() {
        let dir = TempDir::new();
        let pids = dir.path.join("pids");
        let ready = dir.fifo("ready");
        let script = dir.script(
            "group.sh",
            &format!(
                "echo \"$$\" > '{}'\n/bin/sh -c 'echo $$ >> \"{}\"; printf x > \"{}\"; exec /bin/sleep 30' &\nwait $!",
                pids.display(),
                pids.display(),
                ready.display()
            ),
        );
        let process = spawn_guarded(spec(&dir, &script)).expect("запуск");
        read_byte(&ready);
        let text = fs::read_to_string(&pids).expect("pid-файл");
        let ids: Vec<libc::pid_t> = text
            .split_whitespace()
            .map(|value| value.parse().expect("pid"))
            .collect();
        assert_eq!(ids.len(), 2);
        // SAFETY: getpgid — системный вызов без указателей; 0 означает текущий процесс.
        let own_group = unsafe { libc::getpgid(0) };
        // SAFETY: pid получены от запущенных процессов и не разыменовывают память.
        assert_eq!(unsafe { libc::getpgid(ids[0]) }, own_group);
        // SAFETY: то же для потомка.
        assert_eq!(unsafe { libc::getpgid(ids[1]) }, own_group);

        assert_eq!(
            process.shutdown().expect("остановка").signal(),
            Some(libc::SIGTERM)
        );
        // SIGTERM ушёл только fircd: потомок остаётся жив в той же группе,
        // групповое завершение принадлежит супервизору ядра.
        // SAFETY: kill с сигналом 0 проверяет существование потомка.
        assert_eq!(0, unsafe { libc::kill(ids[1], 0) });
        // Потомок не входит в teardown фейка; тест обязан убрать его сам.
        // SAFETY: SIGKILL по pid потомка, полученному из /proc-независимого файла.
        let _ = unsafe { libc::kill(ids[1], libc::SIGKILL) };
    }

    // B35: фоновый сборщик аварийного Drop ждёт и перехватывает процесс.
    #[test]
    fn b35_drop_reaper_waits_and_reaps() {
        let dir = TempDir::new();
        let ready = dir.fifo("ready");
        let script = dir.script(
            "reap.sh",
            &format!("printf x > '{}'\nexec /bin/sleep 30", ready.display()),
        );
        let mut process = spawn_guarded(spec(&dir, &script)).expect("запуск");
        let pid = process.id();
        read_byte(&ready);
        let child = process
            .child
            .take()
            .expect("Child ещё принадлежит процессу");
        drop(process);
        // SAFETY: pid принадлежит нашему ещё не перехваченному Child.
        assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, libc::SIGTERM) });
        let reaper = spawn_reaper(child).expect("поток сборщика создаётся");
        reaper.join().expect("сборщик завершается без паники");
        assert_reaped(pid);
    }

    // B35: Drop не блокируется на ребёнке и best-effort посылает SIGTERM.
    #[test]
    fn b35_drop_does_not_wait_and_signals_running_child() {
        let dir = TempDir::new();
        let ready = dir.fifo("ready");
        let terminated = dir.fifo("terminated");
        let script = dir.script(
            "drop.sh",
            &format!(
                "trap 'printf x > \"{}\"; exit 0' TERM\nprintf x > '{}'\nwhile :; do :; done",
                terminated.display(),
                ready.display()
            ),
        );
        let process = spawn_guarded(spec(&dir, &script)).expect("запуск");
        read_byte(&ready);
        // Ребёнок заблокирован на записи в terminated до чтения ниже; значит,
        // Drop обязан вернуться, не дожидаясь его завершения.
        drop(process);
        read_byte(&terminated);
    }
}
