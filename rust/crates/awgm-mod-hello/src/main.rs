//! Модуль-образец `hello` (BEHAVIOR.md): старт по MODULES.md §4, API заметки, события ядра.

mod api;
mod data;
mod tunnels;

use std::convert::Infallible;
use std::future::Future;

use awgm_proto::core::Core;
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::log;
use awgm_proto::module;
use awgm_proto::start;

const NAME: &str = "hello";

fn main() {
    start::main(tunnels::uninstall(|k| std::env::var(k).ok()), run)
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4).
/// Сокет слушается с самого начала: до `ready` ядро к модулю запросов не проксирует (§4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let load = |env: &Env| awgm_store::load(env.data_file.clone(), data::HELLO_SCHEMA, |w| log::warn(w));
    // B7: по `stop` новых соединений нет, запросы в полёте дорабатывают.
    let parts = |core, store| {
        let st = api::St::new(core, store);
        (api::router(st.clone()), lifecycle(st))
    };
    module::run(NAME, get, stop, load, parts).await
}

/// Шаги §4 после сокета (B1, B10, B16) и разбор событий (B5, B6); кончается только отказом, с кодом выхода.
async fn lifecycle(st: api::St) -> Result<Infallible, u8> {
    let core = &st.core;
    let mut events = start::connected(core).await?;
    let mut last = None;
    recount(core, &mut last).await;
    tunnels::restore(&st).await;
    start::ready(core).await?;
    loop {
        if let CoreEvent::Connected { .. } | CoreEvent::TunnelChanged { .. } | CoreEvent::TunnelDeleted { .. } = start::next(&mut events).await? {
            recount(core, &mut last).await;
        }
    }
}

/// B5: число `running` перечитывается; отличается от прошлого прочитанного — инвалидация.
/// Первое чтение сравнивать не с чем; отказ — `W`, прошлое значение остаётся.
async fn recount(core: &Core, last: &mut Option<usize>) {
    match api::running(core).await {
        Ok(n) => {
            if last.is_some_and(|prev| prev != n) {
                api::card::publish(core, "tunnels").await;
            }
            *last = Some(n);
        }
        Err(e) => log::warn(format_args!("туннели не прочитаны: {e}")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::rig::{Rig, mtime};
    use awgm_devkit::wired::{foreign_core, manifest, refuses_bad_data, wired};
    use awgm_proto::exit;
    use awgm_proto::events::{CoreEvent, HookName};
    use awgm_proto::manifest::Capability;
    use serde_json::{Value, json};
    use std::os::unix::fs::PermissionsExt;
    use tokio::sync::mpsc;

    async fn rig(name: &str) -> Rig {
        Rig::new(name, NAME).await
    }

    async fn get(h: &Rig) -> (u16, Value) {
        h.call("GET", api::NOTE_PATH, "").await
    }

    async fn put(h: &Rig, body: &str) -> (u16, Value) {
        h.call("PUT", api::NOTE_PATH, body).await
    }

    /// Ответ `GET /tunnels`: пример MODULES.md §1 (фикстура `awgm-proto`) в данных состояниях.
    fn tunnels(states: &[&str]) -> Value {
        let base: Value = serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
        let all = states.iter().enumerate().map(|(i, s)| {
            let mut t = base.clone();
            t["id"] = json!(format!("t-aaaaa{}", char::from(b'a' + i as u8)));
            t["state"] = json!(s);
            t
        });
        Value::Array(all.collect())
    }

    fn tunnel_id() -> awgm_proto::tunnel::TunnelId {
        "t-aaaaaa".parse().unwrap()
    }

    // B1, B6, B7, B10, B11: каркас подключён. Мутация: `lifecycle` без `start::ready` → красный.
    #[tokio::test]
    async fn hello_is_wired() {
        wired(async || rig("wired").await, run, api::NOTE_PATH).await;
    }

    // B9. Мутация: `api::router` без `routes::same_version` → красный.
    #[tokio::test]
    async fn hello_b9_refuses_a_foreign_core() {
        let h = rig("b9").await;
        foreign_core(&h, h.started(run).await, api::NOTE_PATH, &[
            ("GET", "/api/m/hello/card", ""),
            ("PUT", api::NOTE_PATH, r#"{"note":"x"}"#),
            ("GET", "/tunnels", ""),
            ("POST", "/tunnels/demo/enabled", r#"{"enabled":true}"#),
        ]).await;
    }

    // B1. Мутация: `ready` до чтения туннелей → красный.
    #[tokio::test]
    async fn hello_b1_reads_tunnels_before_ready() {
        let h = rig("b1").await;
        let m = h.started(run).await;
        assert_eq!(h.requests(), ["GET /events", "GET /tunnels", "POST /ready"]);
        assert_eq!(m.stop().await, exit::OK);
    }

    // B2. Мутации: считать и `starting` → 2; отдавать число, прочитанное на старте, → после
    // смены фикстуры прежнее, красный.
    #[tokio::test]
    async fn hello_b2_get_note_counts_running() {
        let h = rig("b2").await;
        h.fake.rule("GET", "/tunnels", 200, tunnels(&["running", "starting", "stopped", "error"]));
        let m = h.started(run).await;
        assert_eq!(get(&h).await, (200, json!({"note": "", "tunnelsRunning": 1})));
        // Читается в момент запроса, без события.
        h.fake.rule("GET", "/tunnels", 200, tunnels(&["running", "running"]));
        let before = h.count("GET /tunnels");
        assert_eq!(get(&h).await, (200, json!({"note": "", "tunnelsRunning": 2})));
        assert_eq!(h.count("GET /tunnels"), before + 1);
        // Ядро отказало — 503 `unavailable`.
        h.fake.rule("GET", "/tunnels", 503, json!({"code": "unavailable", "message": "m"}));
        let (s, v) = get(&h).await;
        assert_eq!((s, v["code"].as_str()), (503, Some("unavailable")), "{v}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // B3. Мутации: снять `deny_unknown_fields` у тела → 204; `>=` вместо `>` → 200 байт
    // отвергнуты; длина в символах → 201 байт (101 символ) приняты;
    // экстрактор `Bytes` без `raw` → 413 текстом — красный.
    #[tokio::test]
    async fn hello_b3_put_rejects_and_keeps_file() {
        let h = rig("b3").await;
        let m = h.started(run).await;
        let (s, v) = put(&h, r#"{"note":"x","colour":1}"#).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{v}");
        assert!(v["message"].as_str().unwrap().contains("colour"), "{v}");
        let long = format!("{}a", "я".repeat(100));
        assert_eq!(long.len(), 201);
        let (s, v) = put(&h, &json!({ "note": long }).to_string()).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("hello.note_too_long")), "{v}");
        assert_eq!(v["details"], json!({"max": 200}));
        let (s, v) = put(&h, &" ".repeat(2 * 1024 * 1024 + 1)).await;
        assert_eq!((s, v["code"].as_str()), (413, Some("body_too_large")), "{v}");
        assert!(!h.data().exists());
        assert_eq!(h.count("POST /events"), 0);
        // Предел — включительно и в байтах.
        assert_eq!(put(&h, &json!({"note": "я".repeat(100)}).to_string()).await.0, 204);
        assert_eq!(m.stop().await, exit::OK);
    }

    // B4. Мутации: публиковать до `update` → при приёме события файла ещё нет; публиковать при
    // `Unchanged` → второе событие — красный.
    #[tokio::test]
    async fn hello_b4_put_writes_then_publishes_once() {
        let h = rig("b4").await;
        let m = h.started(run).await;
        let (tx, mut at_publish) = mpsc::unbounded_channel();
        let data = h.data();
        h.fake.on("POST", "/events", move |r| {
            let _ = tx.send((r.body.clone(), std::fs::read(&data).ok()));
        });
        assert_eq!(put(&h, r#"{"note":"привет"}"#).await, (204, Value::Null));
        let want = json!({"schema": 1, "note": "привет", "demo": null});
        let file = std::fs::read(h.data()).unwrap();
        assert_eq!(serde_json::from_slice::<Value>(&file).unwrap(), want);
        assert_eq!(std::fs::metadata(h.data()).unwrap().permissions().mode() & 0o777, 0o600);
        let (body, seen) = at_publish.recv().await.unwrap();
        assert_eq!(body, json!({"resource": "hello.note", "reason": "saved"}));
        assert_eq!(seen.map(|b| serde_json::from_slice::<Value>(&b).unwrap()), Some(want));
        // То же значение: 204, файл не тронут, события нет.
        let before = mtime(&h.data());
        assert_eq!(put(&h, r#"{"note":"привет"}"#).await, (204, Value::Null));
        assert_eq!(h.count("POST /events"), 2); // `hello.note` и `hello.card`
        assert_eq!(mtime(&h.data()), before);
        assert_eq!(m.stop().await, exit::OK);
    }

    // B5. Барьер — обрыв потока: события до обрыва разбираются раньше переподключения, при
    // переподключении фикстура меняется (хук `GET /events`), `connected` даёт чтение и событие.
    // Мутации: не перечитывать на `tunnel.changed` или `tunnel.deleted` → нет `GET`; читать на
    // `iface.changed` → лишний `GET`; публиковать без сравнения → лишнее событие — красный.
    #[tokio::test]
    async fn hello_b5_rereads_on_tunnel_events() {
        let h = rig("b5").await;
        h.fake.rule("GET", "/tunnels", 200, tunnels(&["running"]));
        let m = h.started(run).await;
        let start = h.fake.requests().len();
        let f = h.fake.clone();
        h.fake.on("GET", "/events", move |_| f.rule("GET", "/tunnels", 200, tunnels(&["running"; 3])));
        // При каждом событии модуля — сколько `GET /events` к этому моменту принято.
        let (tx, mut published) = mpsc::unbounded_channel();
        let f = h.fake.clone();
        h.fake.on("POST", "/events", move |_| {
            let _ = tx.send(f.requests().iter().filter(|r| r.method == "GET" && r.path == "/events").count());
        });
        h.fake.rule("GET", "/tunnels", 200, tunnels(&["running", "running"]));
        h.fake.emit(CoreEvent::TunnelChanged { id: tunnel_id() });
        h.fake.emit(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated });
        h.fake.emit(CoreEvent::TunnelChanged { id: tunnel_id() });
        h.fake.emit(CoreEvent::TunnelDeleted { id: tunnel_id() });
        h.fake.drop_events();
        // Ждать событие от `connected` после переподключения: всё до обрыва уже разобрано.
        while published.recv().await.unwrap() < 2 {}
        let got: Vec<(String, String, Value)> = h.fake.requests()[start..].iter().filter(|r| r.body["resource"] != api::card::RESOURCE).map(|r| (r.method.clone(), r.path.clone(), r.body.clone())).collect();
        let tunnels_ev = json!({"resource": "hello.note", "reason": "tunnels"});
        let want = [
            ("GET", "/tunnels", Value::Null),
            ("POST", "/events", tunnels_ev.clone()),
            ("GET", "/tunnels", Value::Null),
            ("GET", "/tunnels", Value::Null),
            ("GET", "/events", Value::Null),
            ("GET", "/tunnels", Value::Null),
            ("POST", "/events", tunnels_ev),
        ];
        assert_eq!(got, want.map(|(m, p, b)| (m.to_owned(), p.to_owned(), b)));
        assert_eq!(m.stop().await, exit::OK);
    }

    // B8. Мутация: продолжать старт при отказе загрузки → красный.
    #[tokio::test]
    async fn hello_b8_corrupt_or_newer_file_exits_78_untouched() {
        let cases = [(r#"{"schema":1,"note":"#, "строка 1"), (r#"{"schema":2,"note":""}"#, "schema 2")];
        refuses_bad_data(&rig("b8").await, run, &cases).await;
    }

    // Мутации: другой ключ в `RESOURCE` или в манифесте; лишнее право — красный.
    #[test]
    fn hello_manifest_is_valid_and_matches_code() {
        let src = include_bytes!("../manifest.json");
        let m = manifest(src, NAME, env!("CARGO_PKG_NAME"));
        assert_eq!(m.resources, [api::RESOURCE, api::card::RESOURCE, tunnels::RESOURCE]);
        assert_eq!(m.capabilities, [Capability::TunnelsRead, Capability::NdmsWrite]);
        assert!(m.tunnels);
        assert_eq!(m.schema, data::HELLO_SCHEMA);
    }
}
