//! `awgm-core start` настоящим бинарём: ответ, отказы, трубы и окружение вызвавшего, перезапуск после аварии.

use std::io::{BufRead, BufReader};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixDatagram;
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::process::ExitStatus;

use super::login::page;
use super::*;

/// Каталог теста, его роутер и всё, что под ним запустил `start`: `Drop` не оставляет ни надзора, ни ядра.
pub(super) struct Rig {
    pub(super) t: TmpDir,
    pub(super) rci: Rci,
    pub(super) port: u16,
}

impl Drop for Rig {
    fn drop(&mut self) {
        // Сначала надзор: он запустил бы ядро снова.
        for role in ["supervise", "serve"] {
            for pid in self.pids(role) {
                kill(pid, libc::SIGKILL);
            }
        }
    }
}

pub(super) fn kill(pid: i32, sig: i32) -> bool {
    // SAFETY: kill(2) без указателей.
    unsafe { libc::kill(pid, sig) == 0 }
}

impl Rig {
    /// Порт панели — в `core.json`; `held` — роутер молчит до `rci.release`.
    pub(super) fn new(name: &str, held: bool) -> Rig {
        let r = Rig { t: tmp(name), rci: Rci::start(held), port: free_port() };
        r.t.file("data/core.json", serde_json::json!({"schema": 1, "listen": {"port": r.port}}).to_string());
        r
    }

    fn core_json(&self) -> PathBuf {
        self.t.join("data/core.json")
    }

    pub(super) fn addr(&self) -> String {
        format!("127.0.0.1:{}", self.port)
    }

    /// `prog` — сам `awgm-core start …` или обёртка, которой он достаётся аргументами.
    pub(super) fn cmd(&self, prog: &[&str]) -> Command {
        let mut argv = prog.iter().map(std::ffi::OsString::from).collect::<Vec<_>>();
        argv.extend([env!("CARGO_BIN_EXE_awgm-core"), "start", "--rci", &self.rci.addr].map(Into::into));
        argv.extend(["--data-dir".into(), self.t.join("data").into(), "--sys-root".into(), self.t.join("root").into()]);
        let mut c = Command::new(&argv[0]);
        c.args(&argv[1..]);
        c
    }

    /// Код и вывод; ждёт и конца труб.
    pub(super) fn start(&self) -> (Option<i32>, String, String) {
        finish(&mut self.cmd(&[]))
    }

    /// Живые процессы этого каталога с командой `role`. Дитя, ещё не дошедшее до `exec`, носит командную строку
    /// родителя: рядом с ним оно не считается.
    pub(super) fn pids(&self, role: &str) -> Vec<i32> {
        let root = self.t.join("root");
        let ours = |pid: &i32| {
            let args = std::fs::read(format!("/proc/{pid}/cmdline")).unwrap_or_default();
            let mut args = args.split(|b| *b == 0);
            args.nth(1) == Some(role.as_bytes()) && args.any(|a| a == root.as_os_str().as_encoded_bytes())
        };
        let found: Vec<i32> = std::fs::read_dir("/proc").unwrap().filter_map(|e| e.unwrap().file_name().to_str()?.parse().ok()).filter(ours).collect();
        let parent = |pid: i32| -> Option<i32> {
            let status = std::fs::read_to_string(format!("/proc/{pid}/status")).ok()?;
            status.lines().find_map(|l| l.strip_prefix("PPid:"))?.trim().parse().ok()
        };
        found.iter().copied().filter(|&pid| parent(pid).is_some_and(|p| !found.contains(&p))).collect()
    }

    /// Надзор и ядро: по одному, и каждый держит свой замок.
    pub(super) fn running(&self) -> (i32, i32) {
        let (sup, core) = (self.pids("supervise"), self.pids("serve"));
        assert_eq!((sup.len(), core.len()), (1, 1), "{sup:?} {core:?}");
        assert_eq!((self.holder("supervisor.lock"), self.holder("core.lock")), (Some(sup[0]), Some(core[0])));
        (sup[0], core[0])
    }

    /// Не по `/proc/locks`: список читается кусками, и строка пропадает, когда рядом снимают чужие замки.
    pub(super) fn holder(&self, lock: &str) -> Option<i32> {
        let f = std::fs::File::open(self.t.join("root").join(awgm_proto::RUN_DIR.trim_start_matches('/')).join(lock)).ok()?;
        let mut l = whole(libc::F_RDLCK);
        // SAFETY: указатель на живую `l`; дескриптор открыт.
        assert_eq!(unsafe { libc::fcntl(f.as_raw_fd(), libc::F_GETLK, &mut l) }, 0, "{}", std::io::Error::last_os_error());
        (l.l_type != libc::F_UNLCK as libc::c_short).then_some(l.l_pid)
    }

    /// Ждёт готовности ядра: ручка молчит до неё.
    pub(super) fn ready(&self) {
        assert_eq!(page(&self.addr(), "GET", "/api/auth/status", "", "").0, 200);
    }
}

/// Замок `kind` на весь файл.
pub(super) fn whole(kind: libc::c_int) -> libc::flock {
    // SAFETY: `flock` — POD, нули — «весь файл от начала».
    let mut l: libc::flock = unsafe { std::mem::zeroed() };
    l.l_type = kind as _;
    l
}

/// `start` не вернулся или держит трубы — провал, а не вечный тест.
fn in_time<T: Send + 'static>(f: impl FnOnce() -> T + Send + 'static) -> T {
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || tx.send(f()));
    rx.recv_timeout(WAIT).expect("start не вернулся или держит трубы")
}

pub(super) fn finish(c: &mut Command) -> (Option<i32>, String, String) {
    let child = c.stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    let o = in_time(move || child.wait_with_output().unwrap());
    let text = |b| String::from_utf8(b).unwrap();
    (o.status.code(), text(o.stdout), text(o.stderr))
}

pub(super) fn started(port: u16) -> (Option<i32>, String, String) {
    let out = format!("AWG Manager запущен: http://127.0.0.1:{port}\nАдреса в домашней сети покажет awgm-core status\n");
    (Some(0), out, String::new())
}

fn already() -> (Option<i32>, String, String) {
    (Some(0), "AWG Manager уже работает\n".to_owned(), String::new())
}

/// `sh serve <root>` с подоболочкой: у неё та же командная строка, что у дитяти ядра между `fork` и `exec`.
#[test]
fn pids_skips_child_before_exec() {
    let r = Rig::new("fork", false);
    r.t.file("serve", "exec 3<&0; (echo; read x <&3) & wait");
    let mut sh = Command::new("sh").arg("serve").arg(r.t.join("root")).current_dir(r.t.join("")).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn().unwrap();
    BufReader::new(sh.stdout.take().unwrap()).read_line(&mut String::new()).unwrap();
    assert_eq!(r.pids("serve"), [sh.id() as i32]);
    // Конец ввода — конец подоболочки и `sh`.
    sh.wait().unwrap();
}

// B10, B11. Роутер молчит: ответ — по замкам, а не по готовности. Мутации: `Locked` после `Ready` → отказ по
// сроку; ядро или надзор не берёт замок → красный.
#[test]
fn start_returns_after_locks_not_after_ndms() {
    let r = Rig::new("st-locks", true);
    let (m, lock) = (modules_dir(&r.t), r.t.file("root/tmp/engine.lock", ""));
    put_module(&m, "aa");
    let file = m.join("aa/1/manifest.json");
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&file).unwrap()).unwrap();
    v["exclusive"] = serde_json::json!({"group": "routing", "locks": [{"path": "/tmp/engine.lock", "title": "Движок"}]});
    std::fs::write(&file, v.to_string()).unwrap();
    std::fs::write(r.core_json(), serde_json::json!({"schema": 1, "listen": {"port": r.port}, "exclusive": {"routing": "aa"}}).to_string()).unwrap();
    assert_eq!(r.start(), started(r.port));
    r.running();
    let taken = std::fs::File::open(&lock).unwrap().try_lock();
    assert!(matches!(taken, Err(std::fs::TryLockError::WouldBlock)), "{taken:?}");
    assert_eq!(page(&r.addr(), "GET", "/api/health", "", "").2["ready"], false);
    r.rci.release();
    r.ready();
}

/// Всё под `dir`: путь и метка файла.
pub(super) fn files(dir: &Path) -> Vec<(PathBuf, (u64, i64, i64))> {
    let mut all: Vec<_> = std::fs::read_dir(dir).unwrap().map(|e| e.unwrap()).collect();
    all.sort_by_key(|e| e.path());
    let below = |e: std::fs::DirEntry| {
        let sub = if e.file_type().unwrap().is_dir() { files(&e.path()) } else { Vec::new() };
        let m = e.metadata().unwrap();
        std::iter::once((e.path(), (m.ino(), m.mtime(), m.mtime_nsec()))).chain(sub)
    };
    all.into_iter().flat_map(below).collect()
}

/// Ядро, чьи сообщения надзору читает тест: одна труба на журнал и сообщения, порядок строк — порядок событий.
pub(super) fn talking(r: &Rig) -> super::Core {
    let (out, w) = std::io::pipe().unwrap();
    let mut c = Command::new(env!("CARGO_BIN_EXE_awgm-core"));
    c.args(["serve", "--rci", &r.rci.addr, "--data-dir"]).arg(r.t.join("data")).arg("--sys-root").arg(r.t.join("root"));
    let child = c.env("AWGM_SUPERVISED", "1").stdout(w.try_clone().unwrap()).stderr(w).spawn().unwrap();
    let (tx, lines) = mpsc::channel();
    thread::spawn(move || BufReader::new(out).lines().map_while(Result::ok).for_each(|l| drop(tx.send(l))));
    super::Core { child: Some(child), lines, seen: Vec::new() }
}

// B10: о замках ядро говорит, когда попробовало взять все. Мутация: `Locked` до `Exclusive::start` → красный.
#[test]
fn core_says_locked_after_trying_group_locks() {
    let r = Rig::new("st-order", true);
    std::fs::write(r.core_json(), serde_json::json!({"schema": 1, "listen": {"port": r.port}, "exclusive": {"routing": "aa"}}).to_string()).unwrap();
    let mut core = talking(&r);
    assert_eq!(core.wait_line(r#"{"locked":"#), format!(r#"{{"port":{}}}}}"#, r.port));
    assert!(core.seen.iter().any(|l| l.starts_with("W модуль aa: группа routing: ")), "{:#?}", core.seen);
}

// B11. Мутации: надзор не берёт замок либо `Already` — отказ → красный.
#[test]
fn start_twice_is_noop() {
    let r = Rig::new("st-twice", false);
    // Двое разом: запускает один, второй уже застал его.
    let mut both = thread::scope(|s| [s.spawn(|| r.start()), s.spawn(|| r.start())].map(|h| h.join().unwrap()));
    both.sort();
    let mut want = [started(r.port), already()];
    want.sort();
    assert_eq!(both, want);
    r.ready();
    let was = (r.running(), files(&r.t.join("root")));
    assert_eq!(r.start(), already());
    assert_eq!((r.running(), files(&r.t.join("root"))), was);
}

// Ядро, запущенное руками или пережившее надзор, — тоже «уже работает». Мутация: `core.lock` не проверен → красный.
#[test]
fn start_leaves_lone_core_alone() {
    let r = Rig::new("st-lone", false);
    let mut core = Core::listen(&r.t, &r.rci, None);
    core.wait_line("I ядро готово");
    assert_eq!(r.start(), already());
    assert_eq!((r.pids("supervise"), r.pids("serve")), (vec![], vec![core.child.as_ref().unwrap().id() as i32]));
}

// B10. Мутации: код 0; причина не дошла до stderr → красный.
#[test]
fn start_refusals_exit_1_with_reason() {
    let refused = |r: &Rig, why: &[&str]| {
        let was = std::fs::read(r.core_json()).unwrap();
        let (code, out, err) = r.start();
        assert_eq!((code, out.as_str(), err.lines().count()), (Some(1), "", 1), "{err}");
        assert!(why.iter().all(|w| err.contains(w)), "{err}");
        assert_eq!((r.pids("supervise"), r.pids("serve")), (vec![], vec![]));
        assert_eq!((r.holder("supervisor.lock"), r.holder("core.lock")), (None, None));
        assert_eq!(std::fs::read(r.core_json()).unwrap(), was, "файл изменён");
        assert_eq!(std::fs::read_dir(r.t.join("data")).unwrap().count(), 1, "рядом что-то создано");
    };
    let r = Rig::new("st-refuse", false);
    let busy = TcpListener::bind(r.addr()).unwrap();
    refused(&r, &[&r.addr()]);
    drop(busy);

    let good = std::fs::read(r.core_json()).unwrap();
    std::fs::write(r.core_json(), "{\n oops\n}").unwrap();
    refused(&r, &["core.json", "line 2"]);
    std::fs::write(r.core_json(), &good).unwrap();

    let xml = r.t.file("root/etc/components.xml", r#"<components platform="KN-1810" model="KN-1810" version="4.03.C.1.0-1" hw_id="KN-1810"/>"#);
    refused(&r, &["KeeneticOS < 5.0 не поддерживается"]);
    std::fs::remove_file(xml).unwrap();
    // Причина ушла — запускается.
    assert_eq!(r.start(), started(r.port));
}

// Отказавший надзор подобран: `start` вернулся — ни его, ни замка нет. Мутация: `start` не ждёт его конца → красный.
#[test]
fn start_waits_for_refused_supervisor() {
    let r = Rig::new("st-wait", false);
    std::fs::write(r.core_json(), "{").unwrap();
    // `sleep` — приёмный родитель (`SUBREAPER` переживает `exec`), и детей не подбирает: брошенный остался бы за ним.
    let mut c = r.cmd(&["/bin/sh", "-c", r#""$0" "$@" & exec sleep 1000 2>/dev/null"#]);
    // SAFETY: prctl(2) без указателей — между `fork` и `exec` можно.
    unsafe { c.pre_exec(|| if libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1) == 0 { Ok(()) } else { Err(std::io::Error::last_os_error()) }) };
    let mut child = c.stderr(Stdio::piped()).spawn().unwrap();
    let (pid, mut err) = (child.id(), child.stderr.take().unwrap());
    let _guard = Core { child: Some(child), lines: mpsc::channel().1, seen: Vec::new() };
    let said = in_time(move || std::io::read_to_string(&mut err).unwrap());
    assert!(said.contains("core.json"), "{said}");
    let left = std::fs::read_to_string(format!("/proc/{pid}/task/{pid}/children")).unwrap();
    assert_eq!(left.split_whitespace().count(), 1, "только сам start: {left}");
}

// B25: чистая установка. Порт — по умолчанию; занят кем-то на машине сборки — отказ, и `core.json` не появился
// тоже. Мутация: `core.json` пишется на старте → красный.
#[test]
fn start_clean_install_no_core_json() {
    let mut r = Rig::new("st-clean", false);
    r.port = 2222;
    std::fs::remove_dir_all(r.t.join("data")).unwrap();
    let got = r.start();
    if got.0 == Some(0) {
        assert_eq!(got, started(2222));
        r.ready();
    } else {
        assert!(got.2.contains(&r.addr()), "{got:?}");
    }
    assert!(!r.core_json().exists());
}

// Труба вызвавшего кончается с возвратом `start`, хотя ядро живёт: `opkg` и `ssh` не ждут его смерти. Мутации:
// stderr наследуется; `keep_own_fds` не вызван (труба на fd 3) → нет конца, красный.
#[test]
fn start_releases_callers_pipes() {
    let r = Rig::new("st-pipes", false);
    let (mut extra, theirs) = std::io::pipe().unwrap();
    let mut c = r.cmd(&["/bin/sh", "-c", r#"exec "$0" "$@" 3>&0 0</dev/null"#]);
    let child = c.stdin(theirs).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    // Копии этого процесса закрыты: трубу держит только запущенное.
    drop(c);
    let got = in_time(move || {
        let o = child.wait_with_output().unwrap();
        let mut b = Vec::new();
        extra.read_to_end(&mut b).unwrap();
        (o.status.code(), b)
    });
    assert_eq!(got, (Some(0), vec![]));
    r.running();
}

/// Поле `/proc/<pid>/status`.
fn status(pid: i32, field: &str) -> String {
    let s = std::fs::read_to_string(format!("/proc/{pid}/status")).unwrap();
    s.lines().find_map(|l| l.strip_prefix(field)?.strip_prefix(':')).unwrap().trim().to_owned()
}

// Надзор и ядро начинают с одного и того же, кто бы их ни звал. Мутации: без сброса маски / диспозиций / umask;
// без `env_clear`; без `current_dir` → красный.
#[test]
fn start_does_not_inherit_callers_environment() {
    let r = Rig::new("st-env", false);
    let mut c = r.cmd(&["/bin/sh", "-c", r#"trap '' HUP INT TERM CHLD; umask 077; exec "$0" "$@""#]);
    c.current_dir(&*r.t).env_clear().env("PATH", "/opt/bin:/bin").env("TZ", "MSK-3").env("LD_LIBRARY_PATH", "/x").env("PKG_ROOT", "/y");
    // SAFETY: между `fork` и `exec` — только системные вызовы; `set` — живая локальная переменная.
    unsafe {
        c.pre_exec(|| {
            let mut set: libc::sigset_t = std::mem::zeroed();
            libc::sigfillset(&mut set);
            libc::sigprocmask(libc::SIG_SETMASK, &set, std::ptr::null_mut());
            Ok(())
        });
    }
    assert_eq!(finish(&mut c), started(r.port));
    r.ready();
    let (sup, core) = r.running();
    let env = |pid| {
        let e = std::fs::read(format!("/proc/{pid}/environ")).unwrap();
        let mut e: Vec<_> = e.split(|b| *b == 0).filter(|v| !v.is_empty()).map(|v| String::from_utf8(v.to_vec()).unwrap()).collect();
        e.sort();
        e
    };
    assert_eq!(env(sup), ["PATH=/opt/bin:/bin", "TZ=MSK-3"]);
    assert_eq!(env(core), ["AWGM_SUPERVISED=1", "PATH=/opt/bin:/bin", "TZ=MSK-3"]);
    for pid in [sup, core] {
        let hex = |f| u64::from_str_radix(&status(pid, f), 16).unwrap();
        // На время `spawn` libc сама закрывает все сигналы: унаследованная маска не открылась бы никогда.
        assert!((0..WAIT.as_millis()).any(|_| hex("SigBlk") == 0 || { thread::sleep(Duration::from_millis(1)); false }), "маска сигналов {pid}");
        // SIGPIPE закрывает сам Rust.
        assert_eq!((hex("SigIgn"), status(pid, "Umask")), (1 << (libc::SIGPIPE - 1), "0022".to_owned()));
        assert_eq!(std::fs::read_link(format!("/proc/{pid}/cwd")).unwrap(), Path::new("/"));
        assert_eq!(std::fs::read_link(format!("/proc/{pid}/fd/0")).unwrap(), Path::new("/dev/null"));
    }
}

// Ни смерть вызвавшего, ни сигнал его группе ядра не касаются. Мутация: без `setsid` → красный.
#[test]
fn supervise_survives_caller_exit() {
    let r = Rig::new("st-orphan", false);
    let mut c = r.cmd(&["/bin/sh", "-c", r#""$0" "$@"; exec kill -KILL 0"#]);
    let mut sh = c.process_group(0).stdout(Stdio::null()).spawn().unwrap();
    let ended: ExitStatus = sh.wait().unwrap();
    assert_eq!(ended.signal(), Some(libc::SIGKILL));
    r.ready();
    let (sup, core) = r.running();
    for pid in [sup, core] {
        // SAFETY: getsid(2) без указателей.
        assert_eq!(unsafe { libc::getsid(pid) }, sup, "свой сеанс — ни терминала, ни его SIGHUP");
    }
    assert_eq!(status(core, "PPid"), sup.to_string());
}

/// Готовое ядро под надзором и пиды обоих; журнал роутера прочитан до первой строки ядра — она после того,
/// как порт занят.
pub(super) fn supervised(r: &Rig) -> (impl Fn(&str) -> Vec<String> + use<>, i32, i32) {
    let wait = journal(r);
    assert_eq!(r.start(), started(r.port));
    r.ready();
    let (sup, core) = r.running();
    wait(&format!(" awgm-core[{core}]: тестовый режим"));
    (wait, sup, core)
}

/// Сокет журнала роутера под корнем: ждёт строку с `text` и отдаёт все прочитанные до неё включительно.
fn journal(r: &Rig) -> impl Fn(&str) -> Vec<String> + use<> {
    std::fs::create_dir_all(r.t.join("root/dev")).unwrap();
    let journal = UnixDatagram::bind(r.t.join("root/dev/log")).unwrap();
    journal.set_read_timeout(Some(WAIT)).unwrap();
    // Свой поток: очередь сокета коротка, а полная теряет строки.
    let (tx, lines) = mpsc::channel();
    thread::spawn(move || {
        let mut b = [0; 4096];
        while let Ok(n) = journal.recv(&mut b) {
            if tx.send(String::from_utf8_lossy(&b[..n]).into_owned()).is_err() {
                return;
            }
        }
    });
    move |text| {
        let mut seen = Vec::new();
        loop {
            seen.push(lines.recv_timeout(WAIT).unwrap_or_else(|_| panic!("нет в журнале: {text}; {seen:#?}")));
            if seen.last().is_some_and(|l| l.contains(text)) {
                return seen;
            }
        }
    }
}

// Q2, B16, B17 на настоящем ядре: упало после готовности — работает новое, и панель это знает. Мутации: `Ready`
// не послан → нет перезапуска; `crash` не прочитан на старте → красный.
#[test]
fn supervise_restarts_real_core() {
    let r = Rig::new("st-crash", false);
    let key = seed_key(&r.t.join("data"));
    let (wait, sup, core) = supervised(&r);
    assert_eq!(api(&r.addr(), &key, "/api/system").1.get("crash"), None);
    // Не SIGABRT: обработчик дампов держал бы убитое ядро.
    assert!(kill(core, libc::SIGKILL));
    let line = wait("упало").pop().unwrap();
    assert!(line.starts_with("<27>") && line.ends_with(&format!(" awgm-core[{sup}]: ядро упало: сигнал 9; перезапуск")), "{line}");
    wait(": тестовый режим");
    r.ready();
    let (same, new) = r.running();
    assert!(same == sup && new != core);
    let v = api(&r.addr(), &key, "/api/system").1;
    assert_eq!((&v["crash"]["signal"], &v["crash"]["restarted"]), (&serde_json::json!(9), &serde_json::json!(true)), "{v}");
}
