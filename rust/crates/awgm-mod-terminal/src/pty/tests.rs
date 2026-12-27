use super::*;
use std::os::unix::net::UnixStream;
use std::path::PathBuf;
use std::process::Command;

use awgm_devkit::{LIMIT, TmpDir, fifo, within};
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::unix::pipe;

/// Процесс жив и держит терминал, пока жив `sleep`; `wait` прерывается ловушками сигналов.
pub const STAY: &str = "sleep 1000 & while kill -0 $! 2>/dev/null; do wait; done";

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

/// FIFO, который пишет скрипт. Открыт и на запись: между записями нет конца файла.
pub fn from_child(p: &Path) -> BufReader<pipe::Receiver> {
    fifo(p);
    BufReader::new(pipe::OpenOptions::new().read_write(true).open_receiver(p).unwrap())
}

/// FIFO, который скрипт читает.
pub fn to_child(p: &Path) -> pipe::Sender {
    fifo(p);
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
    r.until("R\r\n").await;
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
    assert_eq!(r.hangup(LIMIT / 2).await, Exit::Code(0));
    assert_eq!(line(&mut said).await, "hup");
}

// Лидер и его потомок SIGHUP не слушают, оба держат FIFO; задача `set -m` — в своей группе и
// отвечает после `hangup`. Мутации: без SIGKILL → `hangup` не кончается; SIGKILL одному лидеру →
// у FIFO нет конца; SIGKILL всему сеансу → задача не ответит, красный.
#[tokio::test]
async fn hangup_kills_stubborn_leader_b14_b15() {
    let d = TmpDir::new("stubborn");
    let (f, a, b) = (d.join("f"), d.join("a"), d.join("b"));
    fifo(&f);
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
    r.hangup(LIMIT / 2).await;
    say.write_all(b"\n").await.unwrap();
    assert_eq!(line(&mut said).await, "alive");
}
