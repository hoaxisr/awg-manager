//! Проверки роутера: интернет, часы, NDMS, сохранение настроек, модуль ядра, чужие маршруты.

use std::time::Duration;

use awgm_proto::check::CheckSettings;
use serde_json::json;
use tokio::time::Instant;

use super::{Check, Level};
use crate::http::App;
use crate::ndms::save::SaveStatus;
use crate::sys::clock::unix_now;
use crate::sys::exec::{Cmd, IP};
use crate::tunnel::observe::State;
use crate::tunnel::probe::{Outcome, ProbeSpec};
use crate::tunnel::record::Backend;
use crate::tunnel::supervisor::TunnelView;
use crate::tunnel::world::World;

/// Расхождение часов, секунды: дальше первого рукопожатие ещё проходит, дальше второго — может не пройти.
const SKEW_WARN: u64 = 60;
const SKEW_FAIL: u64 = 300;

pub(super) async fn checks(a: &App, views: &[TunnelView]) -> Vec<Check> {
    let w = a.tunnels.world();
    let (internet, ndms, routes) = tokio::join!(internet(a, w), ndms(w), routes(w, views));
    let (wan, clock) = internet;
    let mut out = vec![wan, clock, ndms, save(a)];
    out.extend(kmod(a, views));
    out.push(routes);
    out
}

/// Выход в интернет и часы — одним запросом: время сервера приходит в ответе.
async fn internet(a: &App, w: &World) -> (Check, Check) {
    let no_clock = Check::new("clock", Level::Skipped, "noAnswer");
    let Some(id) = a.tunnels.wans().borrow().now.clone() else {
        return (Check::new("wan", Level::Fail, "none"), no_clock);
    };
    let map = w.ndms.ifaces().snapshot(Duration::MAX).await.ok();
    let iface = map.as_ref().and_then(|m| m.get(&id));
    // Название — как у подключения на роутере; пустое — id.
    let name = iface.map(|i| i.description.clone()).filter(|d| !d.is_empty()).unwrap_or(id);
    let Some(iface) = iface.and_then(|i| w.ndms.ifaces().kernel_name(i)) else {
        return (Check::new("wan", Level::Skipped, "noDevice").with(json!({ "wan": name })), no_clock);
    };
    let o = w.probe.run(ProbeSpec::direct(iface, &CheckSettings::default(), &w.store.get().settings.checks.url)).await;
    let wan = match &o {
        Outcome { ok: true, latency_ms, .. } => Check::new("wan", Level::Ok, "answers").with(json!({ "wan": name, "ms": latency_ms })),
        o => Check::new("wan", Level::Fail, "noAnswer").with(json!({ "wan": name, "error": o.error })),
    };
    (wan, o.date.map_or(no_clock, |d| clock(d, unix_now())))
}

fn clock(server: u64, ours: u64) -> Check {
    let sec = server.abs_diff(ours);
    let (state, code) = if sec <= SKEW_WARN {
        (Level::Ok, "exact")
    } else {
        (if sec <= SKEW_FAIL { Level::Warn } else { Level::Fail }, "skewed")
    };
    Check::new("clock", state, code).with(json!({ "sec": sec }))
}

async fn ndms(w: &World) -> Check {
    let start = Instant::now();
    match w.ndms.ifaces().confirm_all().await {
        Ok(_) => Check::new("ndms", Level::Ok, "answers").with(json!({ "ms": start.elapsed().as_millis() as u64 })),
        Err(e) => Check::new("ndms", Level::Fail, "noAnswer").with(json!({ "error": e.to_string() })),
    }
}

fn save(a: &App) -> Check {
    match &*a.saver.status().borrow() {
        SaveStatus::Idle => Check::new("save", Level::Ok, "saved"),
        SaveStatus::Pending | SaveStatus::Saving => Check::new("save", Level::Ok, "saving"),
        SaveStatus::Failed(e) => Check::new("save", Level::Fail, "failed").with(json!({ "error": e })),
    }
}

/// Модуль ядра нужен только туннелям kernel: без них о нём не спрашивают.
fn kmod(a: &App, views: &[TunnelView]) -> Option<Check> {
    let wanted = views.iter().any(|v| v.tunnel.enabled() && v.tunnel.backend() == Backend::Kernel);
    let k = a.tunnels.kmod();
    let loaded = Check::new("kmod", Level::Ok, "loaded").with(json!({ "version": k.loaded_version }));
    match (k.loaded, wanted) {
        (true, _) if k.restart_needed => {
            Some(Check::new("kmod", Level::Warn, "old").with(json!({ "loaded": k.loaded_version, "disk": k.disk_version })))
        }
        (true, _) => Some(loaded),
        (false, true) => Some(Check::new("kmod", Level::Fail, "missing")),
        (false, false) => None,
    }
}

/// Маршруты через наш туннель, которых там быть не должно: весь трафик — у туннеля без «маршрута по
/// умолчанию», любой — у неработающего.
async fn routes(w: &World, views: &[TunnelView]) -> Check {
    let cmd = Cmd { program: IP, args: ["-4", "route", "show"].map(str::to_owned).into(), stdin: None };
    let text = match w.run.run(&cmd).await {
        Ok(o) => o.stdout,
        Err(e) => return Check::new("routes", Level::Skipped, "unread").with(json!({ "error": e.to_string() })),
    };
    for l in text.lines() {
        let Some(v) = dev(l).and_then(|d| views.iter().find(|v| v.tunnel.link().is_some_and(|l| l.kernel() == d))) else { continue };
        let code = if matches!(v.observed.state, State::Stopped) {
            "stray"
        } else if l.starts_with("default ") && !v.tunnel.default_route() {
            "leak"
        } else {
            continue;
        };
        return Check::new("routes", Level::Fail, code).with(json!({ "tunnel": v.tunnel.name(), "route": l.trim() }));
    }
    Check::new("routes", Level::Ok, "clean")
}

/// Устройство в строке `ip route`.
pub(super) fn dev(line: &str) -> Option<&str> {
    let mut words = line.split_ascii_whitespace();
    words.find(|w| *w == "dev")?;
    words.next()
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутации: порог сдвинут на секунду; разница со знаком.
    #[test]
    fn clock_levels() {
        let level = |server, ours| (clock(server, ours).state, clock(server, ours).code);
        assert_eq!(level(1000, 1060), (Level::Ok, "exact"));
        assert_eq!(level(1061, 1000), (Level::Warn, "skewed"));
        assert_eq!(level(1000, 1300), (Level::Warn, "skewed"));
        assert_eq!(level(1301, 1000), (Level::Fail, "skewed"));
    }
}
