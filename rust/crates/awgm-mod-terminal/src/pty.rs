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
pub const LOGIN: [&str; 3] = ["/opt/bin/login", "/bin/login", "/usr/bin/login"];

const TERM: &str = "xterm-256color";

/// Размер окна в знаках (B11).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Size {
    pub cols: u16,
    pub rows: u16,
}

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
pub mod tests;
