//! `awgm-core status` настоящим бинарём: замки и файлы ядра, а не HTTP.

use std::os::fd::AsRawFd;

use super::start::{Rig, files, finish, kill, started};
use super::stop::{command, exited};

fn status(r: &Rig) -> (Option<i32>, String, String) {
    finish(&mut command(r, "status"))
}

fn down() -> (Option<i32>, String, String) {
    (Some(1), "AWG Manager не работает\n".to_owned(), String::new())
}

// Мутации: код 0 без ядра; адреса не записаны ядром; `status` пишет или удаляет → красный.
#[test]
fn status_reports_running_core() {
    let r = Rig::new("ss-run", false);
    assert_eq!(status(&r), down());
    assert_eq!(r.start(), started(r.port));
    r.ready();
    let (_, core) = r.running();
    let was = files(&r.t.join("root"));
    let want = format!("AWG Manager работает, pid {core}\n  http://{}\nАдресов в домашней сети нет: панель открывается только с самого роутера\n", r.addr());
    assert_eq!(status(&r), (Some(0), want, String::new()));
    assert_eq!(files(&r.t.join("root")), was);
    assert_eq!(finish(&mut command(&r, "stop")).0, Some(0));
    assert_eq!(status(&r), down());
}

// Замок старта держится от взятия `core.lock` до готовности. Мутации: не взят или отпущен сразу; не отпущен → красный.
#[test]
fn status_has_starting_lock_until_ready() {
    let r = Rig::new("ss-start", true);
    assert_eq!(r.start(), started(r.port));
    let (_, core) = r.running();
    assert_eq!(r.holder("starting.lock"), Some(core));
    r.rci.release();
    r.ready();
    assert_eq!(r.holder("starting.lock"), None);
}

// B13, B17: ядро умерло до готовности и не перезапущено.
#[test]
fn status_reports_crash_reason() {
    let r = Rig::new("ss-crash", true);
    assert_eq!(r.start(), started(r.port));
    let (sup, core) = r.running();
    assert!(kill(core, libc::SIGKILL));
    exited(sup);
    r.rci.release();
    let (code, out, _) = status(&r);
    let want = "AWG Manager не работает\nПоследняя авария только что: ядро убито сигналом 9, ядро автоматически не перезапускалось; подробности — в журнале роутера\n";
    assert_eq!((code, out.as_str()), (Some(1), want));
}

// `status`, дождавшийся прежнего замка старта, на миг держит его сам: новое ядро берёт свой файл. Здесь за него —
// тест. Мутация: прежний файл не снят → отказ старта, красный.
#[test]
fn status_waiter_does_not_block_new_core() {
    let r = Rig::new("ss-waiter", false);
    let old = r.t.file("root/var/run/awgm-core/starting.lock", "");
    let f = std::fs::OpenOptions::new().write(true).open(old).unwrap();
    // SAFETY: `flock` — POD, нули — «весь файл от начала»; дескриптор открыт.
    unsafe {
        let mut l: libc::flock = std::mem::zeroed();
        l.l_type = libc::F_WRLCK as _;
        assert_eq!(libc::fcntl(f.as_raw_fd(), libc::F_SETLK, &l), 0);
    }
    assert_eq!(r.start(), started(r.port));
    r.ready();
}
