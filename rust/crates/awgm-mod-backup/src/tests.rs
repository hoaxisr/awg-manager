//! Модуль на фейке ядра.

mod export;
mod restore;

use awgm_devkit::rig::Rig;
use awgm_devkit::{within, wired};
use awgm_proto::core::Core;
use awgm_proto::log;
use awgm_proto::env::CORE_SOCK;
use awgm_proto::manifest::{Capability, MenuItem, Section, ShellSection};
use awgm_proto::testkit::Recorded;
use serde_json::{Value, json};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;

/// Копия: `firc` и `shoes`, в частях — ключ с меткой.
const COPY: &str = include_str!("../testdata/copy.json");
const MARK: &str = "S3CRET";

async fn rig(name: &str) -> Rig {
    Rig::new(name, NAME).await
}

/// Ядро, у которого удаётся всё.
async fn able(name: &str) -> Rig {
    let h = rig(name).await;
    answers(&h);
    h
}

/// Установлены `firc` и `shoes`, в копии три туннеля, удалять нечего. Прежние правила фейка больше не действуют.
fn answers(h: &Rig) {
    let done = json!({"state": "restored"});
    for (method, path, status, body) in [
        ("POST", "/backup/slot", 200, json!({"modules": ["firc", "shoes"]})),
        ("DELETE", "/backup/slot", 204, Value::Null),
        ("GET", "/backup/core", 200, json!({"schema": 1})),
        ("PUT", "/backup/core", 204, Value::Null),
        ("POST", "/backup/core/check", 200, json!({"tunnels": 3, "deletes": [], "restarts": []})),
        ("GET", "/backup/modules/", 200, json!({"part": {"title": {"ru": "М", "en": "M"}}, "bytes": 7})),
        ("POST", "/backup/modules/", 200, done.clone()),
        ("PUT", "/backup/modules/", 200, done),
    ] {
        h.fake.rule(method, path, status, body);
    }
}

fn refusal(code: &str, details: Value) -> Value {
    json!({"code": code, "message": "отказ ядра", "details": details})
}

fn keeper(h: &Rig) -> Keeper {
    Keeper::new(Core::new(h.env[CORE_SOCK].clone().into(), NAME.parse().unwrap()))
}

/// Запросы к ядру о копии с номера `from`.
fn asked(h: &Rig, from: usize) -> Vec<String> {
    let all = h.fake.requests().into_iter().skip(from).filter(|r| r.path.starts_with("/backup/"));
    all.map(|r| format!("{} {}{}{}", r.method, &r.path["/backup/".len()..], if r.query.is_empty() { "" } else { "?" }, r.query)).collect()
}

async fn state(h: &Rig) -> Value {
    h.call("GET", api::STATE_PATH, "").await.1
}

/// Причины событий `backup.state`.
fn told(h: &Rig) -> Vec<String> {
    let reason = |e: Value| {
        assert_eq!(e["resource"], STATE);
        e["reason"].as_str().unwrap().to_owned()
    };
    h.events().into_iter().map(reason).collect()
}

/// Строки журнала без «готов»: оно пишется уже после `ready`.
fn logged() -> Vec<String> {
    log::take_lines().into_iter().filter(|l| l != "I готов").collect()
}

fn finished(h: &Rig) -> UnboundedReceiver<Recorded> {
    h.hits_where("POST", "/events", |r| r.body["reason"] == "finished")
}

/// Восстановить `COPY` и дождаться конца; `last` из состояния.
async fn restored(h: &Rig, query: &str) -> Value {
    let mut end = finished(h);
    assert_eq!(h.call("POST", &format!("/api/m/backup/restore{query}"), COPY).await, (202, Value::Null));
    within("конец восстановления", end.recv()).await.unwrap();
    let v = state(h).await;
    assert_eq!(v["operation"], Value::Null);
    v["last"].clone()
}

#[tokio::test]
async fn backup_is_wired() {
    wired::wired(async || rig("wired").await, run, api::STATE_PATH).await;
}

// Мутация: `router` без `same_version` → красный.
#[tokio::test]
async fn backup_refuses_a_foreign_core() {
    let h = able("foreign").await;
    let writes = [("POST", "/api/m/backup/export", ""), ("POST", "/api/m/backup/check", COPY), ("POST", "/api/m/backup/restore", COPY)];
    wired::foreign_core(&h, h.started(run).await, api::STATE_PATH, &writes).await;
}

// Второй запрос, пока слот у первого: отказ без обращения к ядру. Мутации: `busy` не проверяется; не снимается в `end`
// → красный.
#[tokio::test]
async fn one_operation_at_a_time() {
    let h = able("one").await;
    let k = keeper(&h);
    let Ok(run) = k.begin(view::Kind::Export, Vec::new()).await else { panic!("слот свободен") };
    let Err(fail) = k.begin(view::Kind::Restore, Vec::new()).await else { panic!("слот занят") };
    assert_eq!((fail.0.as_u16(), fail.1.code.as_str(), fail.1.details), (409, "conflict", None));
    assert_eq!(asked(&h, 0), ["POST slot"]);
    assert_eq!(serde_json::to_value(k.view()).unwrap(), json!({"operation": {"kind": "export", "parts": []}, "last": null}));
    run.end(None).await;
    assert_eq!(serde_json::to_value(k.view()).unwrap(), json!({"operation": null, "last": null}));
    assert!(k.begin(view::Kind::Restore, Vec::new()).await.is_ok());
    let kinds: Vec<_> = h.fake.requests().into_iter().filter(|r| r.method == "POST" && r.path == "/backup/slot").map(|r| r.body).collect();
    assert_eq!(kinds, [json!({"kind": "backup"}), json!({"kind": "restore"})]);
}

// Что бы ни ответило ядро, слот отдан — последним. Мутации: без `end` после отказа; `DELETE` только после невнятного
// ответа на просьбу о слоте → красный.
#[tokio::test]
async fn slot_released_on_every_exit() {
    let h = able("slot").await;
    let m = h.started(run).await;
    let closed = || refusal("unavailable", Value::Null);
    let odd = || json!({"odd": 1});
    let cases = [
        ("export", "GET", "/backup/core", 200, json!({"schema": 1}), 200),
        ("export", "GET", "/backup/core", 503, closed(), 503),
        ("export", "GET", "/backup/modules/shoes", 409, refusal("conflict", json!({"module": "shoes"})), 409),
        ("export", "GET", "/backup/modules/shoes", 200, odd(), 500),
        ("export", "POST", "/backup/slot", 200, odd(), 503),
        ("restore", "PUT", "/backup/core", 204, Value::Null, 202),
        ("restore", "PUT", "/backup/core", 500, refusal("internal", Value::Null), 202),
        ("restore", "PUT", "/backup/modules/firc", 503, closed(), 202),
        ("restore", "PUT", "/backup/modules/shoes", 200, odd(), 202),
        ("restore", "POST", "/backup/slot", 200, odd(), 503),
    ];
    for (what, method, path, status, body, want) in cases {
        answers(&h);
        h.fake.rule(method, path, status, body);
        let from = h.fake.requests().len();
        let mut end = finished(&h);
        let (got, v) = h.call("POST", &format!("/api/m/backup/{what}"), if what == "restore" { COPY } else { "" }).await;
        assert_eq!(got, want, "{what} {method} {path}: {v}");
        if got == 202 {
            within("конец восстановления", end.recv()).await.unwrap();
        }
        let seen = asked(&h, from);
        let count = |r: &str| seen.iter().filter(|s| *s == r).count();
        assert_eq!((count("POST slot"), count("DELETE slot"), seen.last().unwrap().as_str()), (1, 1, "DELETE slot"), "{what} {path}: {seen:?}");
        assert_eq!(state(&h).await["operation"], Value::Null);
    }
    // Ядро может считать слот нашим с прошлого раза, а чужого оно по `DELETE` не отдаст.
    answers(&h);
    h.fake.rule("POST", "/backup/slot", 409, refusal("conflict", Value::Null));
    for (what, input) in [("export", ""), ("restore", COPY)] {
        let from = h.fake.requests().len();
        assert_eq!(h.call("POST", &format!("/api/m/backup/{what}"), input).await.0, 409);
        let seen = asked(&h, from);
        assert_eq!(seen[seen.len() - 2..], ["POST slot", "DELETE slot"], "{what}");
    }
    m.stop().await;
}

// Слот остался у нас: до новой просьбы его отдают ещё раз, и она проходит сразу. Мутации: неудача забыта; помнится и
// после удачи → красный.
#[tokio::test]
async fn refused_release_is_repeated_before_next_hold() {
    let h = able("owed").await;
    let m = h.started(run).await;
    log::take_lines();
    h.fake.rule("DELETE", "/backup/slot", 500, refusal("internal", Value::Null));
    assert_eq!(h.call("POST", "/api/m/backup/export", "").await.0, 200);
    assert_eq!(logged(), ["W слот операций не отдан: ядро отказало: 500 internal: отказ ядра"]);
    answers(&h);
    for first in ["DELETE slot", "POST slot"] {
        let from = h.fake.requests().len();
        assert_eq!(h.call("POST", "/api/m/backup/export", "").await.0, 200);
        assert_eq!(asked(&h, from)[0], first);
    }
    m.stop().await;
}

// Мутации: права `ndms.read`; другой раздел или адрес → красный.
#[test]
fn backup_manifest() {
    let m = wired::manifest(include_bytes!("../manifest.json"), NAME, env!("CARGO_PKG_NAME"));
    assert_eq!(m.capabilities, [Capability::Backup]);
    assert_eq!((&m.resources[..], m.schema, m.backup), (&[STATE.to_owned()][..], 1, None));
    let [MenuItem { section, id, href, order, .. }] = &m.menu[..] else { panic!("{:?}", m.menu) };
    assert_eq!((section, id.as_str(), href.as_str(), *order), (&Section::Shell(ShellSection::System), NAME, "/backup", 105));
    assert_eq!(m.ui.routes, ["/backup"]);
}
