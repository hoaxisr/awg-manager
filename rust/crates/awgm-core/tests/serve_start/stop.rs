//! `awgm-core stop` настоящим бинарём: надзор и ядро кончаются оба и не поднимаются, соседи целы.

use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
use std::os::unix::process::CommandExt;

use super::start::{Rig, finish, kill, started};
use super::*;

/// Команда `role` под `--sys-root` теста.
pub(super) fn command(r: &Rig, role: &str) -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_awgm-core"));
    c.arg(role).arg("--sys-root").arg(r.t.join("root"));
    c
}

/// Ждёт конца чужого процесса: pidfd становится читаемым с его смертью.
pub(super) fn exited(pid: i32) {
    // SAFETY: pidfd_open(2) без указателей.
    let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) };
    // Уже подобран.
    if fd < 0 {
        return;
    }
    // SAFETY: дескриптор только что получен и больше никому не отдан.
    let fd = unsafe { OwnedFd::from_raw_fd(fd as i32) };
    let mut p = libc::pollfd { fd: fd.as_raw_fd(), events: libc::POLLIN, revents: 0 };
    // SAFETY: один живой `pollfd`.
    assert_eq!(unsafe { libc::poll(&mut p, 1, WAIT.as_millis() as i32) }, 1, "процесс {pid} не кончился");
}

fn quiet() -> (Option<i32>, String, String) {
    (Some(0), String::new(), String::new())
}

fn stopped(r: &Rig, pids: &[i32]) {
    assert_eq!((r.holder("supervisor.lock"), r.holder("core.lock")), (None, None));
    pids.iter().copied().for_each(exited);
    assert_eq!((r.pids("supervise"), r.pids("serve")), (vec![], vec![]));
}

// B12. Ничего не работало — тоже 0. Мутации: отказ без замков; конец без ожидания замков → красный.
#[test]
fn stop_ends_supervisor_and_core_for_good() {
    let r = Rig::new("sp-stop", false);
    assert_eq!(finish(&mut command(&r, "stop")), quiet());
    assert_eq!(r.start(), started(r.port));
    r.ready();
    let (sup, core) = r.running();
    assert_eq!(finish(&mut command(&r, "stop")), quiet());
    stopped(&r, &[sup, core]);
    let run = r.t.join("root/var/run/awgm-core");
    assert!(!run.join("crash.json").exists(), "остановка — не авария");
    assert_eq!(finish(&mut command(&r, "stop")), quiet());
    // После остановки запускается снова.
    assert_eq!(r.start(), started(r.port));
}

// Мутация: смотрится только замок надзора → ядро осталось, красный.
#[test]
fn stop_core_without_supervisor() {
    let r = Rig::new("sp-lone", false);
    assert_eq!(r.start(), started(r.port));
    r.ready();
    let (sup, core) = r.running();
    assert!(kill(sup, libc::SIGKILL));
    exited(sup);
    assert_eq!(finish(&mut command(&r, "stop")), quiet());
    stopped(&r, &[core]);
}

// Сигнал — pid: `opkg`, вызвавший `prerm`, и соседи по группе живы. Всё — в новой группе, чтобы мутация не задела
// сам прогон. Мутации: сигнал группе держателя или своей → красный.
#[test]
fn stop_signals_pids_not_group() {
    let r = Rig::new("sp-group", false);
    let mut sibling = Command::new("sleep").arg("1000").process_group(0).spawn().unwrap();
    let group = sibling.id() as i32;
    let (child, lines) = spawn_lines(
        Command::new(env!("CARGO_BIN_EXE_awgm-core"))
            .args(["serve", "--rci", &r.rci.addr, "--data-dir"])
            .arg(r.t.join("data"))
            .arg("--sys-root")
            .arg(r.t.join("root"))
            .process_group(group),
    );
    let mut core = Core { child: Some(child), lines, seen: Vec::new() };
    core.wait_line("I ядро готово");
    let got = finish(command(&r, "stop").process_group(group));
    let alive = sibling.try_wait().unwrap().is_none();
    sibling.kill().unwrap();
    sibling.wait().unwrap();
    assert_eq!((got, alive), (quiet(), true));
    let (ok, journal) = core.exit(false);
    assert!(ok, "ядро остановилось само, а не от сигнала: {journal:#?}");
}
