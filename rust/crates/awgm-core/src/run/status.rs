//! `awgm-core status`: работает ли ядро и по каким адресам открыта панель; не работает — последняя
//! авария. Ничего не меняет, HTTP и ключ API не нужны. Код 0 — работает, 1 — нет.

use std::io::{ErrorKind, Write};
use std::net::{Ipv4Addr, SocketAddrV4};
use std::path::Path;
use std::process::ExitCode;

use awgm_proto::RUN_DIR;
use tokio::time::timeout;

use super::crash::{self, Crash};
use super::supervise::START_BOUND;
use super::{CORE_LOCK, LISTEN_FILE, STARTING_LOCK};
use crate::args::{parse_root, under};
use crate::cli::USAGE;
use crate::sys::clock::{boot_secs, unix_now};
use crate::sys::flock;

pub fn run(args: &[&str]) -> Result<ExitCode, String> {
    let root = parse_root(args).ok_or_else(|| USAGE.to_owned())?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    let (running, text) = rt.block_on(report(&root))?;
    // Вывод могли закрыть: код выхода всё равно верен.
    let _ = writeln!(std::io::stdout(), "{text}");
    Ok(if running { ExitCode::SUCCESS } else { ExitCode::FAILURE })
}

/// Работает ли и что сказать.
async fn report(root: &Path) -> Result<(bool, String), String> {
    let run = under(root, RUN_DIR);
    let at = |f: &str, e: std::io::Error| format!("{}: {e}", run.join(f).display());
    // Ядро ещё стартует — дождаться готовности: до неё адресов домашней сети нет. Смерть ядра
    // замок отпускает сама.
    let starting = match flock::released(&run.join(STARTING_LOCK)) {
        Ok(ready) => timeout(START_BOUND, ready).await.is_err(),
        // Ядро после загрузки роутера не запускалось.
        Err(e) if e.kind() == ErrorKind::NotFound => false,
        Err(e) => return Err(at(STARTING_LOCK, e)),
    };
    // Замок ядра — после ожидания: за него ядро могло кончиться.
    Ok(match flock::holder(&run.join(CORE_LOCK)).map_err(|e| at(CORE_LOCK, e))? {
        Some(pid) => (true, up(&run, pid, starting)),
        None => (false, down(&run)),
    })
}

fn up(run: &Path, pid: i32, starting: bool) -> String {
    let mut out = format!("AWG Manager работает, pid {pid}");
    let addrs = std::fs::read(run.join(LISTEN_FILE))
        .and_then(|b| serde_json::from_slice::<Vec<SocketAddrV4>>(&b).map_err(Into::into));
    let addrs = match addrs {
        Ok(a) => a,
        Err(e) => return format!("{out}\nАдреса неизвестны: {}: {e}", run.join(LISTEN_FILE).display()),
    };
    for a in &addrs {
        out.push_str(&format!("\n  http://{a}"));
    }
    if starting {
        out.push_str("\nЯдро ещё запускается: адреса в домашней сети появятся, когда оно будет готово");
    } else if addrs.iter().all(|a| *a.ip() == Ipv4Addr::LOCALHOST) {
        out.push_str("\nАдресов в домашней сети нет: панель открывается только с самого роутера");
    }
    out
}

fn down(run: &Path) -> String {
    let mut out = "AWG Manager не работает".to_owned();
    if let Some(c) = crash::read(run) {
        out.push_str(&format!("\n{}", last_crash(&c, unix_now(), boot_secs())));
    }
    out
}

/// `up` — секунды с загрузки: запись её не переживает, и авария старше загрузки значит, что часы с тех пор
/// перевели (до первой сверки роутер живёт в 1970 году).
fn last_crash(c: &Crash, now: u64, up: u64) -> String {
    let ago = match now.checked_sub(c.at).filter(|s| *s <= up) {
        None => String::new(),
        Some(0..60) => " только что".to_owned(),
        Some(s @ 60..3600) => format!(" {} мин назад", s / 60),
        Some(s) => format!(" {} ч назад", s / 3600),
    };
    let why = match (c.signal, c.code) {
        (Some(libc::SIGABRT), _) => format!("паника ядра (сигнал {})", libc::SIGABRT),
        (Some(s), _) => format!("ядро убито сигналом {s}"),
        (None, Some(code)) => format!("ядро вышло с кодом {code}"),
        (None, None) => "причина неизвестна".to_owned(),
    };
    let after = if c.restarted { "перезапускалось автоматически" } else { "автоматически не перезапускалось" };
    format!("Последняя авария{ago}: {why}, ядро {after}; подробности — в журнале роутера")
}

#[cfg(test)]
#[path = "status_tests.rs"]
mod tests;
