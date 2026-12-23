//! Псевдотерминал и программа в нём: запуск, размер, закрытие (B6–B11, B13–B15, B23).

use std::ffi::{CStr, OsStr};
use std::fs::{File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::OpenOptionsExt;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::ExitStatus;
use std::time::Duration;

use tokio::io::Interest;
use tokio::io::unix::AsyncFd;
use tokio::process::Child;

/// Сколько ждать выхода лидера после закрытия терминала (B14).
pub const HUP_BOUND: Duration = Duration::from_secs(3);
/// Где искать `login`, по порядку (B6).
#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 6"))]
pub const LOGIN: [&str; 3] = ["/opt/bin/login", "/bin/login", "/usr/bin/login"];

const TERM: &str = "xterm-256color";

/// Размер окна в знаках (B11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 6"))]
impl Size {
    pub const DEFAULT: Size = Size { cols: 80, rows: 24 };

    pub fn new(cols: u32, rows: u32) -> Option<Size> {
        ((2..=500).contains(&cols) && (1..=200).contains(&rows)).then_some(Size { cols: cols as u16, rows: rows as u16 })
    }
}

pub fn first_existing<'a>(candidates: &[&'a Path]) -> Option<&'a Path> {
    candidates.iter().copied().find(|p| p.is_file())
}

/// Главная сторона псевдотерминала.
pub struct Pty {
    fd: AsyncFd<File>,
    /// Подчинённая сторона открыта и у модуля. Иначе в миг, когда у программ она закрыта (`login`
    /// переоткрывает терминал), epoll сообщил бы EPOLLHUP; tokio такую готовность не снимает, и
    /// `readable` до конца сеанса срабатывал бы вхолостую. Повесить трубку она не мешает.
    slave: Option<OwnedFd>,
}

impl Pty {
    /// Любой дескриптор; O_NONBLOCK ставится здесь. Если у дескриптора закрыта другая сторона,
    /// `readable` готов всегда — у терминала из `spawn` этого не бывает (см. `slave`).
    pub fn from_fd(fd: OwnedFd) -> io::Result<Pty> {
        // SAFETY: дескриптор открыт и принадлежит `fd`; F_GETFL и F_SETFL указателей не берут.
        unsafe {
            let flags = cvt(libc::fcntl(fd.as_raw_fd(), libc::F_GETFL))?;
            cvt(libc::fcntl(fd.as_raw_fd(), libc::F_SETFL, flags | libc::O_NONBLOCK))?;
        }
        // SAFETY: `File` передан AsyncFd во владение: дескриптор не закрывается и не подменяется,
        // пока жив AsyncFd, а `as_raw_fd` всегда возвращает его же.
        let fd = unsafe { AsyncFd::register(File::from(fd)) }?;
        Ok(Pty { fd, slave: None })
    }

    pub async fn readable(&self) {
        // Ошибка — только остановка рантайма, вместе с ним снимается и ждущая задача.
        let _ = self.fd.readable().await;
    }

    /// Конца у чтения нет (B13): 0 и EIO — «нечего читать», `WouldBlock`. Он достоверен: вывод,
    /// о котором epoll ещё не сообщил, тоже отдаётся — после выхода лидера ждать его некому.
    /// `buf` не пуст: чтение в пустой даёт 0, и готовность снялась бы при непрочитанном выводе.
    pub fn try_read(&self, buf: &mut [u8]) -> io::Result<usize> {
        debug_assert!(!buf.is_empty(), "чтение в пустой буфер");
        let mut read = |mut f: &File| match f.read(buf) {
            Ok(0) => Err(io::ErrorKind::WouldBlock.into()),
            Err(e) if e.raw_os_error() == Some(libc::EIO) => Err(io::ErrorKind::WouldBlock.into()),
            r => r,
        };
        let mut ready = false;
        let got = self.fd.try_io(Interest::READABLE, |f| {
            ready = true;
            read(f)
        });
        // Без готовности `try_io` до чтения не дошёл; снимать нечего — читаем мимо него.
        if ready { got } else { read(self.fd.get_ref()) }
    }

    pub async fn writable(&self) {
        // См. `readable`.
        let _ = self.fd.writable().await;
    }

    pub fn try_write(&self, buf: &[u8]) -> io::Result<usize> {
        self.fd.try_io(Interest::WRITABLE, |mut f| f.write(buf))
    }

    /// SIGWINCH текущей группе шлёт ядро ОС — только если размер изменился.
    pub fn resize(&self, s: Size) -> io::Result<()> {
        set_size(self.fd.as_raw_fd(), s)
    }

    /// SIGWINCH текущей группе терминала при прежнем размере (B23).
    pub fn winch(&self) -> io::Result<()> {
        // SAFETY: дескриптор жив (`self.fd`); указателей нет.
        let group = cvt(unsafe { libc::tcgetpgrp(self.fd.as_raw_fd()) })?;
        // Сеанса у терминала уже нет — 0, а `kill(0)` послал бы сигнал группе самого модуля.
        if group == 0 {
            return Err(io::Error::from_raw_os_error(libc::ESRCH));
        }
        // SAFETY: kill(2) без указателей.
        cvt(unsafe { libc::kill(-group, libc::SIGWINCH) })?;
        Ok(())
    }
}

/// Программа на новом псевдотерминале (B8, B9): свой сеанс, подчинённая сторона — управляющий
/// терминал и fd 0–2, прочих дескрипторов нет, сигналы — по умолчанию, маска пуста; в окружении —
/// только TERM и `path`. Размер стоит до exec (B11).
pub fn spawn(program: &Path, args: &[&str], size: Size, path: Option<&OsStr>) -> io::Result<(Pty, Child)> {
    let (master, slave) = open()?;
    set_size(master.as_raw_fd(), size)?;
    let mut cmd = std::process::Command::new(program);
    cmd.args(args).env_clear().env("TERM", TERM).stdin(slave.try_clone()?).stdout(slave.try_clone()?).stderr(slave.try_clone()?);
    if let Some(p) = path {
        cmd.env("PATH", p);
    }
    let mut pty = Pty::from_fd(master)?;
    pty.slave = Some(slave);

    let mut fds: Vec<RawFd> = Vec::new();
    for e in std::fs::read_dir("/proc/self/fd")? {
        fds.extend(e?.file_name().to_str().and_then(|n| n.parse::<RawFd>().ok()).filter(|fd| *fd > 2));
    }
    // SAFETY: `sigset_t` — POD, `sigemptyset` заполняет её по указателю на живую переменную.
    let no_signals = unsafe {
        let mut set: libc::sigset_t = std::mem::zeroed();
        cvt(libc::sigemptyset(&mut set))?;
        set
    };
    // SAFETY: `in_child` пригодна между `fork` и `exec`; список и маска готовы до `fork`.
    unsafe { cmd.pre_exec(move || in_child(&fds, &no_signals)) };
    let child = tokio::process::Command::from(cmd).spawn()?;
    Ok((pty, child))
}

/// Потомок после `fork`, fd 0–2 уже на месте: только async-signal-safe вызовы, без выделения памяти.
fn in_child(fds: &[RawFd], no_signals: &libc::sigset_t) -> io::Result<()> {
    // SAFETY: указатель — на живую маску, остальные вызовы указателей не берут.
    unsafe {
        // Игнорирование и маска переживают exec, std их не сбрасывает. 127 — предел у MIPS; отказ
        // для SIGKILL, SIGSTOP, служебных и несуществующих номеров ничего не значит.
        for sig in 1..=127 {
            libc::signal(sig, libc::SIG_DFL);
        }
        cvt(libc::sigprocmask(libc::SIG_SETMASK, no_signals, std::ptr::null_mut()))?;
        cvt(libc::setsid())?;
        cvt(libc::ioctl(0, libc::TIOCSCTTY, 0))?;
        // Не закрываем: среди них канал, по которому std сообщает об отказе exec. EBADF —
        // дескриптор закрылся после составления списка.
        for &fd in fds {
            libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }
    }
    Ok(())
}

/// Чем кончилась программа.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Exit {
    Code(i32),
    Signal(i32),
}

impl From<ExitStatus> for Exit {
    fn from(s: ExitStatus) -> Exit {
        // `wait` сообщает только о выходе: кода нет — значит, был сигнал.
        s.code().map_or_else(|| Exit::Signal(s.signal().unwrap_or_default()), Exit::Code)
    }
}

/// B14: повесить трубку, ждать лидера до `bound`, затем SIGKILL его группе; лидер подобран.
/// Остальные процессы сеанса не трогаем (B15). Только для лидера своей группы (`spawn` или
/// `process_group(0)`): иначе SIGKILL уходит несуществующей группе, и ожидание без предела.
pub async fn hangup(pty: Pty, child: &mut Child, bound: Duration) -> Exit {
    // Номер группы лидера — его pid (`setsid`); пока лидер не подобран, номер не переиспользуется.
    let leader = child.id();
    drop(pty);
    let status = match tokio::time::timeout(bound, child.wait()).await {
        Ok(s) => s,
        Err(_) => {
            if let Some(pid) = leader {
                // SAFETY: kill(2) без указателей; ESRCH — группы уже нет.
                unsafe { libc::kill(-(pid as libc::pid_t), libc::SIGKILL) };
            }
            child.wait().await
        }
    };
    status.expect("потомка подбирает только модуль").into()
}

fn set_size(fd: RawFd, s: Size) -> io::Result<()> {
    let ws = libc::winsize { ws_row: s.rows, ws_col: s.cols, ws_xpixel: 0, ws_ypixel: 0 };
    // SAFETY: TIOCSWINSZ читает `winsize` по указателю на живой `ws`.
    cvt(unsafe { libc::ioctl(fd, libc::TIOCSWINSZ, &ws) })?;
    Ok(())
}

/// Главная и подчинённая стороны, обе с O_CLOEXEC и без захвата управляющего терминала.
fn open() -> io::Result<(OwnedFd, OwnedFd)> {
    // SAFETY: указателей нет; успешный `posix_openpt` отдаёт новый дескриптор, владелец — `master`.
    let master = unsafe { OwnedFd::from_raw_fd(cvt(libc::posix_openpt(libc::O_RDWR | libc::O_NOCTTY | libc::O_CLOEXEC))?) };
    let mut name: [libc::c_char; 64] = [0; 64];
    // SAFETY: дескриптор жив (`master`); `ptsname_r` пишет не больше длины буфера.
    let rc = unsafe {
        cvt(libc::grantpt(master.as_raw_fd()))?;
        cvt(libc::unlockpt(master.as_raw_fd()))?;
        libc::ptsname_r(master.as_raw_fd(), name.as_mut_ptr(), name.len())
    };
    if rc != 0 {
        return Err(io::Error::from_raw_os_error(rc));
    }
    // SAFETY: после успеха в `name` — строка с завершающим нулём.
    let name = OsStr::from_bytes(unsafe { CStr::from_ptr(name.as_ptr()) }.to_bytes());
    // O_CLOEXEC ставит std.
    let slave = OpenOptions::new().read(true).write(true).custom_flags(libc::O_NOCTTY).open(name)?;
    Ok((master, slave.into()))
}

fn cvt(rc: libc::c_int) -> io::Result<libc::c_int> {
    if rc < 0 { Err(io::Error::last_os_error()) } else { Ok(rc) }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;
    use std::process::Command;

    use awgm_devkit::TmpDir;
    use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
    use tokio::net::unix::pipe;

    /// Граница ожидания события: только чтобы сломанный код дал провал, а не зависание.
    pub const BOUND: Duration = Duration::from_secs(30);
    /// Процесс жив и держит терминал, пока жив `sleep`; `wait` прерывается ловушками сигналов.
    pub const STAY: &str = "sleep 1000 & while kill -0 $! 2>/dev/null; do wait; done";

    pub async fn within<T>(what: &str, f: impl Future<Output = T>) -> T {
        tokio::time::timeout(BOUND, f).await.unwrap_or_else(|_| panic!("не дождались: {what}"))
    }

    /// Прямо сейчас не готово.
    pub async fn idle(f: impl Future<Output = ()>) -> bool {
        tokio::select! {
            biased;
            () = f => false,
            () = std::future::ready(()) => true,
        }
    }

    /// Программа на терминале; в конце теста, и при провале, убиты группа лидера и текущая.
    struct Run {
        pty: Option<Pty>,
        child: Child,
        pid: i32,
        out: String,
    }

    impl Drop for Run {
        fn drop(&mut self) {
            // SAFETY: дескриптор терминала жив; указателей нет, ESRCH — группы уже нет.
            unsafe {
                if let Some(pty) = &self.pty {
                    let group = libc::tcgetpgrp(pty.fd.as_raw_fd());
                    if group > 0 {
                        libc::kill(-group, libc::SIGKILL);
                    }
                }
                libc::kill(-self.pid, libc::SIGKILL);
            }
        }
    }

    impl Run {
        fn new(script: &str, size: Size, path: Option<&OsStr>) -> Run {
            Run::program("/bin/sh", &["-c", script], size, path)
        }

        fn program(program: &str, args: &[&str], size: Size, path: Option<&OsStr>) -> Run {
            let (pty, child) = spawn(Path::new(program), args, size, path).unwrap();
            let pid = child.id().unwrap() as i32;
            Run { pty: Some(pty), child, pid, out: String::new() }
        }

        fn sh(script: &str) -> Run {
            Run::new(script, Size::DEFAULT, std::env::var_os("PATH").as_deref())
        }

        fn pty(&self) -> &Pty {
            self.pty.as_ref().unwrap()
        }

        /// Читает терминал, пока в выводе не появится `what`.
        async fn until(&mut self, what: &str) {
            let mut buf = [0; 4096];
            while !self.out.contains(what) {
                match self.pty().try_read(&mut buf) {
                    Ok(n) => self.out.push_str(std::str::from_utf8(&buf[..n]).unwrap()),
                    Err(e) => {
                        assert_eq!(e.kind(), io::ErrorKind::WouldBlock, "{e}");
                        within(&format!("{what:?} после {:?}", self.out), self.pty().readable()).await;
                    }
                }
            }
        }

        async fn hangup(&mut self, bound: Duration) -> Exit {
            let pty = self.pty.take().unwrap();
            within("hangup", hangup(pty, &mut self.child, bound)).await
        }

        fn proc(&self, file: &str) -> PathBuf {
            PathBuf::from(format!("/proc/{}/{file}", self.pid))
        }
    }

    fn mkfifo(p: &Path) {
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
        // SAFETY: строка с завершающим нулём живёт до конца вызова.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "{p:?}");
    }

    /// FIFO, который пишет скрипт. Открыт и на запись: между записями нет конца файла.
    pub fn from_child(p: &Path) -> BufReader<pipe::Receiver> {
        mkfifo(p);
        BufReader::new(pipe::OpenOptions::new().read_write(true).open_receiver(p).unwrap())
    }

    /// FIFO, который скрипт читает.
    pub fn to_child(p: &Path) -> pipe::Sender {
        mkfifo(p);
        pipe::OpenOptions::new().read_write(true).open_sender(p).unwrap()
    }

    pub async fn line(r: &mut BufReader<pipe::Receiver>) -> String {
        let mut s = String::new();
        within("строка из FIFO", r.read_line(&mut s)).await.unwrap();
        s.trim_end().to_owned()
    }

    fn would_block(r: io::Result<usize>) {
        assert_eq!(r.map_err(|e| e.kind()), Err(io::ErrorKind::WouldBlock));
    }

    #[test]
    fn size_bounds_b11() {
        for (cols, rows) in [(2, 1), (500, 200), (80, 24)] {
            assert_eq!(Size::new(cols, rows), Some(Size { cols: cols as u16, rows: rows as u16 }));
        }
        // Последние два — годные по младшим 16 битам.
        for (cols, rows) in [(1, 24), (501, 24), (80, 0), (80, 201), (0x1_0050, 24), (80, 0x1_0018)] {
            assert_eq!(Size::new(cols, rows), None, "{cols}x{rows}");
        }
        assert_eq!(Size::new(80, 24), Some(Size::DEFAULT));
    }

    #[test]
    fn first_existing_order_b6_b7() {
        let d = TmpDir::new("login");
        let at = LOGIN.map(|p| d.join(&p[1..]));
        let all = [at[0].as_path(), &at[1], &at[2]];
        // Каталог — не программа.
        std::fs::create_dir_all(&at[0]).unwrap();
        assert_eq!(first_existing(&all), None);
        std::fs::remove_dir(&at[0]).unwrap();
        for p in ["usr/bin/login", "bin/login", "opt/bin/login"].map(|p| d.join(p)) {
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(&p, "").unwrap();
            assert_eq!(first_existing(&all), Some(p.as_path()));
        }
    }

    // Мутации: без `setsid`; без TIOCSCTTY; без CLOEXEC → красный.
    #[tokio::test]
    async fn pty_child_owns_session_and_tty_b9() {
        // Дескриптор, который потомок унаследовал бы.
        let extra = File::open("/dev/null").unwrap();
        // SAFETY: дескриптор жив (`extra`); указателей нет.
        assert_eq!(unsafe { libc::fcntl(extra.as_raw_fd(), libc::F_SETFD, 0) }, 0);
        let mut r = Run::sh("echo R; read x");
        r.until("R").await;

        let mut fds: Vec<(String, PathBuf)> = std::fs::read_dir(r.proc("fd"))
            .unwrap()
            .map(|e| e.unwrap())
            .map(|e| (e.file_name().into_string().unwrap(), std::fs::read_link(e.path()).unwrap()))
            .collect();
        fds.sort();
        let tty = fds[0].1.clone();
        assert!(tty.starts_with("/dev/pts"), "{tty:?}");
        assert_eq!(fds, ["0", "1", "2"].map(|n| (n.to_owned(), tty.clone())));

        // Не оболочка: bash без управляющего терминала берёт его сам. После имени в скобках:
        // состояние, родитель, группа, сеанс, терминал, текущая группа.
        let mut r = Run::program("/bin/cat", &["/proc/self/stat", "/proc/self/fd/0"], Size::DEFAULT, None);
        r.until("\n").await;
        let tty = std::fs::read_link(r.proc("fd/0")).unwrap();
        let f: Vec<i64> = r.out.rsplit_once(") ").unwrap().1.split(' ').skip(2).take(4).map(|x| x.parse().unwrap()).collect();
        let rdev = std::os::unix::fs::MetadataExt::rdev(&std::fs::metadata(&tty).unwrap()) as i64;
        let pid = i64::from(r.pid);
        assert_eq!(f, [pid, pid, rdev, pid]);
    }

    // Программа, которую запускает не `spawn`, терминала не наследует. Мутация: `posix_openpt` без
    // O_CLOEXEC → красный.
    #[tokio::test]
    async fn pty_not_inherited_by_other_child_b9() {
        let mut r = Run::sh("echo R; read x");
        r.until("R").await;
        let tty = std::fs::read_link(r.proc("fd/0")).unwrap();
        let other = Command::new("/bin/sh")
            .args(["-c", "readlink /proc/$$/fd/*"])
            .stdin(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .output()
            .unwrap();
        let links = String::from_utf8(other.stdout).unwrap();
        assert!(links.contains("/dev/null"), "{links}");
        assert!(!links.contains("ptmx") && !links.lines().any(|l| Path::new(l) == tty), "{links}");
    }

    // Мутация: без `env_clear` → красный.
    #[tokio::test]
    async fn pty_child_env_is_term_and_path_b8() {
        for (path, want) in [(Some("/x:/usr/bin"), &["PATH=/x:/usr/bin", "TERM=xterm-256color"][..]), (None, &["TERM=xterm-256color"])] {
            let mut r = Run::new("echo R; read x", Size::DEFAULT, path.map(OsStr::new));
            r.until("R").await;
            let env = std::fs::read_to_string(r.proc("environ")).unwrap();
            let mut env: Vec<&str> = env.split_terminator('\0').collect();
            env.sort_unstable();
            assert_eq!(env, want);
        }
    }

    /// SIGHUP у процесса игнорируется, SIGUSR1 у потока заблокирован; прежнее — в Drop. Соседним
    /// тестам не мешает: SIGHUP процессу никто не шлёт, а их потомкам сигналы сбрасывает `spawn`.
    struct Signals {
        hup: libc::sighandler_t,
        mask: libc::sigset_t,
    }

    impl Signals {
        fn set() -> Signals {
            // SAFETY: `sigset_t` — POD, заполняется `sigemptyset`; указатели на живые переменные.
            unsafe {
                let (mut usr1, mut mask): (libc::sigset_t, libc::sigset_t) = (std::mem::zeroed(), std::mem::zeroed());
                libc::sigemptyset(&mut usr1);
                libc::sigaddset(&mut usr1, libc::SIGUSR1);
                assert_eq!(libc::pthread_sigmask(libc::SIG_BLOCK, &usr1, &mut mask), 0);
                Signals { hup: libc::signal(libc::SIGHUP, libc::SIG_IGN), mask }
            }
        }
    }

    impl Drop for Signals {
        fn drop(&mut self) {
            // SAFETY: возвращаются значения, полученные в `set`.
            unsafe {
                libc::signal(libc::SIGHUP, self.hup);
                libc::pthread_sigmask(libc::SIG_SETMASK, &self.mask, std::ptr::null_mut());
            }
        }
    }

    // Мутации: без `signal(SIG_DFL)`; без `sigprocmask` → красный.
    #[tokio::test]
    async fn pty_signals_reset_b9() {
        let set = Signals::set();
        // `exec`: у самой оболочки игнорирование своё (bash — SIGQUIT), программе она отдаёт полученное.
        let mut r = Run::sh("exec cat /proc/self/status");
        drop(set);
        r.until("SigCgt:").await;
        for name in ["SigIgn:", "SigBlk:"] {
            let v = r.out.lines().find_map(|l| l.strip_prefix(name)).unwrap().trim();
            assert_eq!(u128::from_str_radix(v, 16), Ok(0), "{name} {v}");
        }
    }

    // Мутации: размер до exec не ставится → `0 0`; `resize` — пустой → красный.
    #[tokio::test]
    async fn pty_initial_size_and_resize_b11() {
        let script = format!("trap 'stty size' WINCH; stty size; echo R; {STAY}");
        let mut r = Run::new(&script, Size::new(120, 40).unwrap(), std::env::var_os("PATH").as_deref());
        r.until("R").await;
        assert_eq!(r.out, "40 120\r\nR\r\n");
        r.pty().resize(Size::new(100, 30).unwrap()).unwrap();
        r.until("30 100").await;
    }

    // SIGWINCH получает текущая группа, а не лидер: у задачи `set -m` группа своя. Мутации:
    // `resize` тем же размером; сигнал группе лидера → `W` не придёт, красный.
    #[tokio::test]
    async fn pty_winch_without_resize_b23() {
        let mut r = Run::sh(&format!("set -m; sh -c 'trap \"echo W\" WINCH; echo R; {STAY}'"));
        r.until("R").await;
        r.pty().winch().unwrap();
        r.until("W").await;
        // Сеанса нет — текущей группы тоже. Мутация: без проверки на 0 → `Ok`, красный.
        // SAFETY: kill(2) без указателей; лидер не подобран.
        unsafe { libc::kill(-r.pid, libc::SIGKILL) };
        assert_eq!(Exit::from(within("выход", r.child.wait()).await.unwrap()), Exit::Signal(libc::SIGKILL));
        assert_eq!(r.pty().winch().unwrap_err().raw_os_error(), Some(libc::ESRCH));
    }

    // Мутация: `try_write` без записи → красный.
    #[tokio::test]
    async fn pty_write_reaches_program() {
        let mut r = Run::sh("stty -echo; echo R; read x; echo \"<$x>\"; read x");
        r.until("R").await;
        within("место для ввода", r.pty().writable()).await;
        assert_eq!(r.pty().try_write(b"ls\n").unwrap(), 3);
        r.until("<ls>").await;
    }

    // Программа закрыла терминал и живёт дальше. Мутация: `slave` не держать → `readable` готов
    // вхолостую, красный.
    #[tokio::test]
    async fn pty_eio_is_not_end() {
        let d = TmpDir::new("eio");
        let (a, b) = (d.join("a"), d.join("b"));
        let (mut said, mut say) = (from_child(&a), to_child(&b));
        let mut r = Run::sh(&format!(
            "exec </dev/null >/dev/null 2>&1; echo closed >{}; read x <{}; exit 5",
            a.display(),
            b.display()
        ));
        assert_eq!(line(&mut said).await, "closed");
        let mut buf = [0; 16];
        for _ in 0..3 {
            would_block(r.pty().try_read(&mut buf));
            // Закрытие было раньше строки в FIFO, а epoll у рантайма один: событие уже разобрано.
            assert!(idle(r.pty().readable()).await);
        }
        assert_eq!(r.child.try_wait().unwrap(), None);
        say.write_all(b"\n").await.unwrap();
        assert_eq!(Exit::from(within("выход", r.child.wait()).await.unwrap()), Exit::Code(5));
        would_block(r.pty().try_read(&mut buf));
    }

    // Мутации: EIO как ошибка; 0 как результат; чтение только по готовности → красный.
    #[tokio::test]
    async fn pty_read_has_no_end() {
        let mut buf = [0; 16];
        // Терминал, который никто не держит: чтение главной стороны — EIO.
        let (master, slave) = open().unwrap();
        drop(slave);
        would_block(Pty::from_fd(master).unwrap().try_read(&mut buf));
        // Конец файла — 0; то, что пришло до него, отдаётся сразу, до первого события epoll.
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(b"last").unwrap();
        drop(theirs);
        let pty = Pty::from_fd(ours.into()).unwrap();
        assert_eq!(pty.try_read(&mut buf).unwrap(), 4);
        would_block(pty.try_read(&mut buf));
    }

    // Мутация: без `debug_assert!` → `WouldBlock` при непрочитанном выводе, красный.
    #[tokio::test]
    #[should_panic(expected = "чтение в пустой буфер")]
    async fn pty_read_into_empty_buffer_panics() {
        let (ours, mut theirs) = UnixStream::pair().unwrap();
        theirs.write_all(b"x").unwrap();
        let _ = Pty::from_fd(ours.into()).unwrap().try_read(&mut []);
    }

    // Канал, по которому std узнаёт об отказе exec, цел. Мутация: `close` вместо FD_CLOEXEC → красный,
    // если номер канала попал в список; соседние тесты номера занимают, потому и повторы.
    #[tokio::test]
    async fn pty_spawn_reports_exec_failure() {
        let d = TmpDir::new("noexec");
        for _ in 0..20 {
            let Err(e) = spawn(&d.join("login"), &[], Size::DEFAULT, None) else { panic!("запустилось") };
            assert_eq!(e.kind(), io::ErrorKind::NotFound);
        }
    }

    // Мутация: `drop(pty)` после ожидания → SIGHUP не придёт, `Signal(9)`, красный.
    #[tokio::test]
    async fn hangup_sends_hup_b14() {
        let d = TmpDir::new("hup");
        let f = d.join("f");
        let mut said = from_child(&f);
        let mut r = Run::sh(&format!("trap 'echo hup >{}; exit 0' HUP; echo R; {STAY}", f.display()));
        r.until("R").await;
        assert_eq!(r.hangup(BOUND / 2).await, Exit::Code(0));
        assert_eq!(line(&mut said).await, "hup");
    }

    // Лидер и его потомок SIGHUP не слушают, оба держат FIFO; задача `set -m` — в своей группе и
    // отвечает после `hangup`. Мутации: без SIGKILL → `hangup` не кончается; SIGKILL одному лидеру →
    // у FIFO нет конца; SIGKILL всему сеансу → задача не ответит, красный.
    #[tokio::test]
    async fn hangup_kills_stubborn_leader_b14_b15() {
        let d = TmpDir::new("stubborn");
        let (f, a, b) = (d.join("f"), d.join("a"), d.join("b"));
        mkfifo(&f);
        let mut held = pipe::OpenOptions::new().open_receiver(&f).unwrap();
        let (mut said, mut say) = (from_child(&a), to_child(&b));
        let job = format!("echo up >{0}; read x <{1}; echo alive >{0}", a.display(), b.display());
        let mut r = Run::sh(&format!("trap '' HUP; set -m; sh -c '{job}' & set +m; exec 3>{}; echo R; {STAY}", f.display()));
        assert_eq!(line(&mut said).await, "up");
        r.until("R").await;
        let t = std::time::Instant::now();
        assert_eq!(r.hangup(HUP_BOUND).await, Exit::Signal(libc::SIGKILL));
        assert!(t.elapsed() >= HUP_BOUND);
        within("конец FIFO", held.read_to_end(&mut Vec::new())).await.unwrap();
        say.write_all(b"\n").await.unwrap();
        assert_eq!(line(&mut said).await, "alive");
    }

    // Задача отвечает уже после закрытия сеанса, а не просто числится. Мутация: SIGKILL группе и
    // после выхода лидера → красный.
    #[tokio::test]
    async fn hangup_leaves_nohup_job_b15() {
        let d = TmpDir::new("nohup");
        let (a, b) = (d.join("a"), d.join("b"));
        let (mut said, mut say) = (from_child(&a), to_child(&b));
        // Строка из задачи: SIGHUP в ней уже игнорируется.
        let job = format!("echo up >{0}; read x <{1}; echo alive >{0}", a.display(), b.display());
        let mut r = Run::sh(&format!("nohup sh -c '{job}' </dev/null >/dev/null 2>&1 & read x"));
        assert_eq!(line(&mut said).await, "up");
        r.hangup(BOUND / 2).await;
        say.write_all(b"\n").await.unwrap();
        assert_eq!(line(&mut said).await, "alive");
    }
}
