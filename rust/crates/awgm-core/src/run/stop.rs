//! `awgm-core stop` (B12, B13): код 0 — замки надзора и ядра свободны, в том числе когда ничего не
//! работало. Сигналы — только держателям замков по pid, не группам: вызвавший `opkg` остаётся жить.

use std::io::ErrorKind;
use std::path::{Path, PathBuf};
use std::time::Duration;

use awgm_proto::{RUN_DIR, SPOOL_DIR};
use tokio::time::{Instant, timeout_at};

use super::supervise::KILL_BOUND;
use super::{CORE_LOCK, SUPERVISOR_LOCK};
use crate::args::{parse_root, under};
use crate::cli::USAGE;
use crate::halt::HTTP_DRAIN_BOUND;
use crate::log;
use crate::ndms::facade::SHUTDOWN_FLUSH_BOUND;
use crate::sys::{flock, process};
use crate::tunnel::supervisor::TUNNELS_STOP_BOUND;

/// Сколько ждать конца после SIGTERM; дальше SIGKILL.
pub const STOP_WAIT: Duration = Duration::from_secs(90);
// Ядро успевает остановиться само: сумма границ его остановки (`halt.rs`) меньше срока.
const _: () = assert!(HTTP_DRAIN_BOUND.as_secs() + TUNNELS_STOP_BOUND.as_secs() + SHUTDOWN_FLUSH_BOUND.as_secs() < STOP_WAIT.as_secs());

pub fn run(args: &[&str]) -> Result<(), String> {
    let root = parse_root(args).ok_or_else(|| USAGE.to_owned())?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    if rt.block_on(stop(&root, STOP_WAIT, process::kill))? {
        log::warn(format_args!("AWG Manager не остановился за {} с и снят принудительно", STOP_WAIT.as_secs()));
    }
    Ok(())
}

/// `true` — пришлось слать SIGKILL.
async fn stop(root: &Path, wait: Duration, mut kill: impl FnMut(i32, libc::c_int)) -> Result<bool, String> {
    let run = under(root, RUN_DIR);
    let mut sig = libc::SIGTERM;
    let mut deadline = Instant::now() + wait;
    let mut last = (0, Vec::new());
    loop {
        // Замки читаются заново после каждого конца: надзор мог кончиться, не остановив ядро.
        // Ядро первым: после SIGKILL надзор, не получивший SIGTERM, запустил бы его снова.
        let mut held: Vec<(PathBuf, i32)> = Vec::new();
        for lock in [CORE_LOCK, SUPERVISOR_LOCK] {
            let path = run.join(lock);
            if let Some(pid) = victim(&path)? {
                held.push((path, pid));
            }
        }
        if held.is_empty() {
            break;
        }
        // Пока надзор жив, SIGTERM — только ему: ядро он остановит сам, какое бы ни было к этому
        // времени, и нового не запустит.
        if sig == libc::SIGTERM && held.len() > 1 {
            held.remove(0);
        }
        // Ожидание кончилось, а держатель и сигнал те же: ОС отказала в ожидании (`released`), и круг был бы вечным.
        if last == (sig, held.clone()) {
            return Err(format!("{}: дождаться конца процесса {} не удалось", held[0].0.display(), held[0].1));
        }
        last = (sig, held.clone());
        // Ожидание — до сигнала: после него замок по этому пути мог бы держать уже другой.
        let mut gone = Vec::new();
        for (path, _) in &held {
            gone.push(flock::released(path).map_err(|e| format!("{}: {e}", path.display()))?);
        }
        for (_, pid) in &held {
            kill(*pid, sig);
        }
        let all = async {
            for g in gone {
                let _ = g.await;
            }
        };
        if timeout_at(deadline, all).await.is_err() {
            if sig == libc::SIGKILL {
                return Err("AWG Manager не кончился и после SIGKILL".to_owned());
            }
            sig = libc::SIGKILL;
            deadline = Instant::now() + KILL_BOUND;
        }
    }
    let killed = sig == libc::SIGKILL;
    if killed {
        // B13: только spool хуков. Замки модулей и `auth.json` остаются.
        let spool = under(root, SPOOL_DIR);
        match std::fs::remove_dir_all(&spool) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(format!("{}: {e}", spool.display())),
            _ => {}
        }
    }
    Ok(killed)
}

/// Pid держателя замка, которому можно слать сигнал: `kill` с 0 и -1 — это «всем», 1 — init.
fn victim(path: &Path) -> Result<Option<i32>, String> {
    match flock::holder(path) {
        Ok(None) => Ok(None),
        Ok(Some(pid)) if pid >= 2 => Ok(Some(pid)),
        Ok(Some(pid)) => Err(format!("{}: замок держит неизвестный процесс (pid {pid}), сигнал ему не послать", path.display())),
        Err(e) => Err(format!("{}: {e}", path.display())),
    }
}

#[cfg(test)]
#[path = "stop_tests.rs"]
mod tests;
