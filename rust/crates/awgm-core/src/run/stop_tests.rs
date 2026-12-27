//! Остановка держателей замков-заглушек: кому, что и в каком порядке шлётся.

use std::os::fd::AsRawFd;

use awgm_devkit::{TmpDir, soon};

use super::*;
use crate::run::stub::Stub;

const TERM: i32 = libc::SIGTERM;
const KILL: i32 = libc::SIGKILL;

// Пока `stop` читал замки и слал сигнал, ядро кончилось, а надзор запустил новое. SIGTERM идёт надзору, а не
// ядру; конца надзора мало — замки читаются снова. Мутации: сигнал ядру при живом надзоре; выход после первого
// конца → красный.
#[tokio::test]
async fn stop_reaches_core_restarted_before_signal() {
    let d = TmpDir::new("stop-race");
    let run = under(&d, RUN_DIR);
    let sup = Stub::new(&run, &[SUPERVISOR_LOCK], ":");
    let mut core = Stub::new(&run, &[CORE_LOCK], ":");
    let spool = d.file("var/run/awgm-core/hooks/spool", "");
    let (mut next, mut sent) = (None, Vec::new());
    let killed = soon(stop(&d, STOP_WAIT, |pid, sig| {
        if next.is_none() {
            core.kill();
            next = Some(Stub::new(&run, &[CORE_LOCK], ":"));
        }
        sent.push((pid, sig));
        process::kill(pid, sig);
    }))
    .await;
    let mut next = next.unwrap();
    assert_eq!(killed, Ok(false));
    assert_eq!(sent, [(sup.pid(), TERM), (next.pid(), TERM)]);
    assert_eq!(next.end(), Some(TERM));
    assert!(spool.exists(), "spool удаляется только после SIGKILL");
}

// B12, B13. Часы настоящие: заглушки на SIGTERM не отвечают, исход от срока не зависит. Мутации: без SIGKILL;
// SIGKILL без ожидания; первым — надзору; SIGTERM обоим; снят весь каталог; spool оставлен → красный.
#[tokio::test]
async fn stop_terms_then_waits_then_kills() {
    let d = TmpDir::new("stop-kill");
    let run = under(&d, RUN_DIR);
    let mut sup = Stub::new(&run, &[SUPERVISOR_LOCK], "trap '' TERM");
    let mut core = Stub::new(&run, &[CORE_LOCK], "trap '' TERM");
    let spool = d.file("var/run/awgm-core/hooks/spool", "");
    let keep = [d.file("var/run/awgm-core/mod-aa.lock", ""), d.file("var/run/awgm-core/auth.json", "")];
    let wait = Duration::from_millis(300);
    let (start, mut sent) = (Instant::now(), Vec::new());
    let killed = soon(stop(&d, wait, |pid, sig| {
        assert!(sig != KILL || start.elapsed() >= wait, "SIGKILL раньше срока");
        sent.push((pid, sig));
        process::kill(pid, sig);
    }))
    .await;
    assert_eq!(killed, Ok(true));
    assert_eq!(sent, [(sup.pid(), TERM), (core.pid(), KILL), (sup.pid(), KILL)]);
    assert_eq!((sup.end(), core.end()), (Some(KILL), Some(KILL)));
    assert!(!spool.parent().unwrap().exists());
    assert!(keep.iter().all(|f| f.exists()), "замки модулей и auth.json остаются");
}

// Замок без pid (OFD) `F_GETLK` называет -1, а `kill(-1)` — это «всем». Сигналы здесь не шлются: только выбор
// жертвы. Мутация: без проверки pid → красный.
#[test]
fn stop_refuses_holder_without_pid() {
    let d = TmpDir::new("stop-foreign");
    let path = d.file("core.lock", "");
    let f = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
    // SAFETY: `flock` — POD, нули — «весь файл от начала»; дескриптор открыт.
    unsafe {
        let mut l: libc::flock = std::mem::zeroed();
        l.l_type = libc::F_WRLCK as _;
        assert_eq!(libc::fcntl(f.as_raw_fd(), libc::F_OFD_SETLK, &l), 0);
    }
    let why = victim(&path).unwrap_err();
    assert!(why.contains("(pid -1)"), "{why}");
}
