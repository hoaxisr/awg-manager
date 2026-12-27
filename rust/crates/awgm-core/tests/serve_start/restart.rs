//! `POST /api/system/restart` настоящим бинарём (R079): под надзором — новое ядро без записи об аварии; без
//! надзора — отказ; без входа и с чужой страницы — отказ допуска.

use super::login::{login, page, page_from};
use super::start::{Rig, supervised};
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

// Мутация: проверка надзора убрана → 202 и ядро вышло, красный.
#[test]
fn http_restart_unsupervised_409() {
    let (t, rci) = (tmp("norestart"), Rci::start(false));
    let (core, addr) = ready(&t, &rci);
    let cookie = login(&addr);
    let (s, _, v) = page(&addr, "POST", RESTART, &cookie, "");
    assert_eq!((s, v["code"].as_str(), v["details"]["reason"].as_str()), (409, Some("conflict"), Some("unsupervised")), "{v}");
    assert_eq!(page(&addr, "GET", "/api/tunnels", &cookie, "").0, 200);
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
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
