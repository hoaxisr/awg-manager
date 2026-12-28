//! Проверки одного туннеля. У выключенного — только состояние, у неработающего — ещё сервер и путь до него.

use std::path::Path;

use serde_json::json;

use super::{Check, Level};
use super::router::dev;
use crate::sys::clock::unix_now;
use crate::sys::exec::{Cmd, IP};
use crate::tunnel::observe::{HANDSHAKE_FRESH, State};
use crate::tunnel::route::resolve_endpoint;
use crate::tunnel::supervisor::{TunnelView, Tunnels};
use crate::tunnel::world::World;

pub(super) async fn checks(t: &Tunnels, v: &TunnelView) -> Vec<Check> {
    let w = t.world();
    let mut out = vec![state(v)];
    if !v.tunnel.enabled() {
        return out;
    }
    let kernel = v.tunnel.link().map(|l| l.kernel().to_owned());
    out.extend(server(w, v, kernel.as_deref()).await);
    let (true, Some(kernel)) = (matches!(v.observed.state, State::Running | State::Starting), kernel) else { return out };
    // Проба сама вызывает рукопожатие, поэтому его возраст читается после неё.
    out.push(link(t, v).await);
    let hs = t.view(&v.id).await.and_then(|v| v.observed.handshake);
    out.push(handshake(hs, unix_now()));
    out.push(mtu(&w.sysfs, &kernel, v.tunnel.interface().mtu));
    out.extend(rp_filter(&w.proc, &kernel));
    out
}

fn state(v: &TunnelView) -> Check {
    let (level, code) = match &v.observed.state {
        State::Error(r) => return Check::new("state", Level::Fail, "error").with(json!({ "error": r.to_string() })),
        State::Running => (Level::Ok, "running"),
        State::Starting => (Level::Warn, "starting"),
        State::External => (Level::Warn, "external"),
        State::Stopped if v.tunnel.enabled() => (Level::Fail, "stopped"),
        State::Stopped => (Level::Skipped, "off"),
    };
    Check::new("state", level, code)
}

/// Адрес сервера и путь до него: через сам туннель он вести не может.
async fn server(w: &World, v: &TunnelView, own: Option<&str>) -> Vec<Check> {
    let addr = match resolve_endpoint(&*w.dns, &v.tunnel.peer().endpoint).await {
        Ok(a) => a,
        Err(e) => return vec![Check::new("server", Level::Fail, "unresolved").with(json!({ "error": e }))],
    };
    let ip = addr.ip().to_string();
    let found = Check::new("server", Level::Ok, "resolved").with(json!({ "address": ip }));
    let cmd = Cmd { program: IP, args: vec!["route".into(), "get".into(), ip], stdin: None };
    let route = match w.run.run(&cmd).await {
        Err(e) => Check::new("route", Level::Fail, "none").with(json!({ "error": e.to_string() })),
        Ok(o) => match o.stdout.lines().find_map(dev) {
            None => Check::new("route", Level::Skipped, "unread"),
            Some(d) if Some(d) == own => Check::new("route", Level::Fail, "loop"),
            Some(d) => Check::new("route", Level::Ok, "via").with(json!({ "device": d })),
        },
    };
    vec![found, route]
}

async fn link(t: &Tunnels, v: &TunnelView) -> Check {
    match t.connectivity(&v.id).await {
        Ok(Some(o)) if o.ok => Check::new("link", Level::Ok, "answers").with(json!({ "ms": o.latency_ms })),
        Ok(Some(o)) => Check::new("link", Level::Fail, "noAnswer").with(json!({ "error": o.error })),
        // Туннель выключили или удалили, пока шли проверки.
        Ok(None) | Err(_) => Check::new("link", Level::Skipped, "notRunning"),
    }
}

fn handshake(at: Option<u64>, now: u64) -> Check {
    let Some(at) = at else { return Check::new("handshake", Level::Fail, "none") };
    let sec = now.saturating_sub(at);
    let (level, code) = if sec < HANDSHAKE_FRESH.as_secs() { (Level::Ok, "fresh") } else { (Level::Warn, "old") };
    Check::new("handshake", level, code).with(json!({ "sec": sec }))
}

fn mtu(sysfs: &Path, dev: &str, want: u16) -> Check {
    match number(&sysfs.join(dev).join("mtu")) {
        None => Check::new("mtu", Level::Skipped, "unread"),
        Some(got) if got == u32::from(want) => Check::new("mtu", Level::Ok, "same").with(json!({ "mtu": got })),
        Some(got) => Check::new("mtu", Level::Warn, "differs").with(json!({ "mtu": got, "want": want })),
    }
}

/// Действует больший из общего и своего (ip-sysctl.txt); 1 — строгий: ответы, пришедшие не тем путём, ядро
/// роняет молча. Не читается — роутер его не ведёт, сказать нечего.
fn rp_filter(proc: &Path, dev: &str) -> Option<Check> {
    let of = |name: &str| number(&proc.join("sys/net/ipv4/conf").join(name).join("rp_filter"));
    let v = of("all").max(of(dev))?;
    let (level, code) = if v == 1 { (Level::Warn, "strict") } else { (Level::Ok, "open") };
    Some(Check::new("rpFilter", level, code))
}

fn number(p: &Path) -> Option<u32> {
    std::fs::read_to_string(p).ok()?.trim().parse().ok()
}
