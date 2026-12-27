//! `POST /api/system/restart` настоящим бинарём (R079): под надзором — новое ядро без записи об аварии; без
//! надзора — отказ; без входа и с чужой страницы — отказ допуска.

use std::os::fd::AsRawFd;
use std::os::unix::process::CommandExt;

use super::login::{login, page, page_from};
use super::start::{Rig, kill, supervised, talking};
use super::stop::exited;
use super::*;

const RESTART: &str = "/api/system/restart";

// Мутации: выход с кодом 0 → ядро лежит; с кодом 1 → запись об аварии и «упало» в журнале; выход прямо из
// обработчика → ответа 202 нет; ручка не будит остановку → прежнее ядро; сессии не переживают → 401. Все — красные.
#[test]
fn http_restart_exits_with_restart_code() {
    let r = Rig::new("st-restart", false);
    r.t.file("root/opt/etc/shadow", SHADOW);
    let (wait, sup, core) = supervised(&r);
    let cookie = login(&r.addr());
    let (s, _, v) = page(&r.addr(), "POST", RESTART, &cookie, "");
    assert_eq!((s, v), (202, serde_json::Value::Null));
    // Первая строка нового ядра — после того как порт занят.
    let lines = wait(": тестовый режим");
    assert!(!lines.iter().any(|l| l.contains("упало")), "{lines:#?}");
    r.ready();
    let (same, new) = r.running();
    assert!(same == sup && new != core);
    assert!(!r.t.join("root/var/run/awgm-core/crash.json").exists());
    assert_eq!(page(&r.addr(), "GET", "/api/tunnels", &cookie, "").0, 200);
}

/// Берёт этому процессу замок надзора и держит до его смерти; пригодно и между `fork` и `exec`.
fn guard(root: &Path) -> impl FnMut() -> std::io::Result<()> + Send + Sync + 'static {
    let f = std::fs::File::options().write(true).create(true).truncate(false).open(root.join("var/run/awgm-core/supervisor.lock")).unwrap();
    move || {
        // SAFETY: `flock` — POD, нули — «весь файл от начала»; дескриптор открыт.
        let r = unsafe {
            let mut l: libc::flock = std::mem::zeroed();
            l.l_type = libc::F_WRLCK as _;
            libc::fcntl(f.as_raw_fd(), libc::F_SETLK, &l) | libc::fcntl(f.as_raw_fd(), libc::F_SETFD, 0)
        };
        if r < 0 { Err(std::io::Error::last_os_error()) } else { Ok(()) }
    }
}

fn refused(addr: &str, cookie: &str) -> (u16, Option<String>, Option<String>) {
    let (s, _, v) = page(addr, "POST", RESTART, cookie, "");
    let text = |v: &serde_json::Value| v.as_str().map(str::to_owned);
    (s, text(&v["code"]), text(&v["details"]["reason"]))
}

fn unsupervised() -> (u16, Option<String>, Option<String>) {
    (409, Some("conflict".into()), Some("unsupervised".into()))
}

// Надзор убит — поднять ядро некому, хотя запускал его он. Чужой держатель замка надзора — не надзор этого
// ядра; отказ чтения — не «есть». Мутации: смотреть на окружение; любой держатель; отказ чтения — «есть» → 202 и
// ядро вышло; отказ чтения — «нет» → 409 — красный.
#[test]
fn http_restart_needs_live_supervisor() {
    let r = Rig::new("st-killed", false);
    r.t.file("root/opt/etc/shadow", SHADOW);
    let (_, sup, core) = supervised(&r);
    let cookie = login(&r.addr());
    assert!(kill(sup, libc::SIGKILL));
    exited(sup);
    assert_eq!(refused(&r.addr(), &cookie), unsupervised());

    let root = r.t.join("root");
    let mut other = Command::new("sleep");
    // SAFETY: `guard` между `fork` и `exec` — только fcntl(2).
    unsafe { other.arg("1000").pre_exec(guard(&root)) };
    let mut other = other.spawn().unwrap();
    let (held, got) = (r.holder("supervisor.lock"), refused(&r.addr(), &cookie));
    other.kill().unwrap();
    other.wait().unwrap();
    assert_eq!((held, got), (Some(other.id() as i32), unsupervised()));

    let lock = root.join("var/run/awgm-core/supervisor.lock");
    std::fs::remove_file(&lock).unwrap();
    std::os::unix::fs::symlink(&lock, &lock).unwrap();
    assert_eq!(refused(&r.addr(), &cookie), (500, Some("internal".into()), None));
    assert_eq!((r.pids("serve"), page(&r.addr(), "GET", "/api/tunnels", &cookie, "").0), (vec![core], 200));
}

// Мутация: проверка надзора убрана → 202 и ядро вышло, красный.
#[test]
fn http_restart_unsupervised_409() {
    let (t, rci) = (tmp("norestart"), Rci::start(false));
    let (core, addr) = ready(&t, &rci);
    let cookie = login(&addr);
    assert_eq!(refused(&addr, &cookie), unsupervised());
    assert_eq!(page(&addr, "GET", "/api/tunnels", &cookie, "").0, 200);
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
}

// О начале остановки надзор узнаёт сразу и вместе с кодом: им и сочтётся конец, если ядро зависнет. Мутации: не
// сказано по просьбе или при отказе; код не тот → красный.
#[test]
fn core_says_stopping_with_its_code() {
    for (name, code) in [("st-term", 0), ("st-asked", 100), ("st-hooks", 1)] {
        let r = Rig::new(name, false);
        r.t.file("root/opt/etc/shadow", SHADOW);
        let mut core = talking(&r);
        core.wait_line("I ядро готово");
        let pid = core.child.as_ref().unwrap().id() as i32;
        match code {
            0 => assert!(kill(pid, libc::SIGTERM)),
            // Родитель ядра здесь — тест: он и надзор.
            100 => {
                let mut supervisor = guard(&r.t.join("root"));
                supervisor().unwrap();
                assert_eq!(page(&r.addr(), "POST", RESTART, &login(&r.addr()), "").0, 202);
            }
            _ => std::fs::remove_dir_all(r.t.join(format!("root{}", awgm_proto::SPOOL_DIR))).unwrap(),
        }
        assert_eq!(core.wait_line(r#"{"stopping":"#), format!(r#"{{"code":{code}}}}}"#));
        assert_eq!(exit_within(core.child.take().unwrap(), WAIT).code(), Some(code));
    }
}

// То же, когда старт отказал уже после замков: скрипт хука и `core.sock` не поставить (на их месте каталоги).
// Мутации: не сказано при отказе канала NDMS; при отказе сокета → красный.
#[test]
fn core_says_stopping_when_start_fails() {
    for (name, taken) in [("st-noscript", "opt/etc/ndm/ifcreated.d/50-awgm-core.sh/x"), ("st-nosock", "var/run/awgm-core/core.sock/x")] {
        let r = Rig::new(name, false);
        r.t.file(&format!("root/{taken}"), "x");
        let mut core = talking(&r);
        core.wait_line(r#"{"locked":"#);
        assert_eq!(core.wait_line(r#"{"stopping":"#), r#"{"code":1}}"#, "{name}");
        assert_eq!(exit_within(core.child.take().unwrap(), WAIT).code(), Some(1), "{name}");
    }
}

// Мутации: ручка в открытых `guard::class`; проверка `Origin` обойдена → красный.
#[test]
fn http_restart_needs_login() {
    let (t, rci) = (tmp("guarded"), Rci::start(false));
    let (core, addr) = ready(&t, &rci);
    let (s, _, v) = page(&addr, "POST", RESTART, "", "");
    assert_eq!((s, v["code"].as_str()), (401, Some("auth_required")), "{v}");
    let cookie = login(&addr);
    let (s, _, v) = page_from(&addr, "http://evil.example", "POST", RESTART, &cookie);
    assert_eq!((s, v["code"].as_str()), (403, Some("forbidden")), "{v}");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
}
