//! Модуль на фейке ядра: страница, записи, события.

use awgm_devkit::rig::Rig;
use awgm_devkit::{within, wired};
use awgm_proto::check::CheckEvent;
use awgm_proto::events::ModuleState;
use awgm_proto::manifest::{Capability, MenuItem, Section, ShellSection};
use awgm_proto::testkit::iface;
use serde_json::{Value, json};

use super::*;

const MAC: &str = "02:00:00:00:00:0a";

async fn rig(name: &str) -> Rig {
    Rig::new(name, NAME).await
}

fn policy(name: &str, title: &str, segments: &[&str]) -> Value {
    json!({"name": name, "title": title, "standard": true, "standalone": false, "rev": "1", "exits": [{"interface": "Wireguard2", "held": true}], "devices": [MAC], "segments": segments})
}

/// Ядро отдаёт политики, устройство и сегмент.
fn router(h: &Rig, policies: Value) {
    let connection = json!({"interface": "Wireguard2", "title": "Германия", "owner": {"kind": "tunnel", "id": "t-aaaaaa"}, "up": true});
    h.fake.rule("GET", "/policies", 200, json!({"policies": policies, "connections": [connection]}));
    h.fake.rule("GET", "/ndms/rci/show/ip/hotspot", 200, json!({"host": [{"mac": MAC, "name": "Ноутбук", "active": true}]}));
    let ifaces = [iface("Bridge1", "Bridge", "Гостевая сеть", "", ""), iface("Bridge2", "Bridge", "Не привязан", "", ""), iface("Wireguard5", "Wireguard", "Дача [awgm:awgserver/s-1]", "", "")];
    h.fake.rule("GET", "/ndms/interfaces", 200, json!(ifaces));
}

// B1: каркас подключён.
#[tokio::test]
async fn policies_is_wired() {
    wired::wired(async || rig("wired").await, run, api::STATE_PATH).await;
}

// Мутация: `router` без `same_version` → красный.
#[tokio::test]
async fn policies_refuses_a_foreign_core() {
    let h = rig("foreign").await;
    let one = "/api/m/policies/policies/Policy0";
    let writes = [
        ("POST", "/api/m/policies/policies", r#"{"description":"Дети"}"#),
        ("PUT", one, r#"{"rev":"1"}"#),
        ("DELETE", one, r#"{"rev":"1"}"#),
        ("PUT", "/api/m/policies/devices", r#"{"set":{}}"#),
    ];
    wired::foreign_core(&h, h.started(run).await, api::STATE_PATH, &writes).await;
}

// Мутации: имя политики раньше видимого имени; метка в имени сегмента; непривязанный сегмент; потерян `held` → красный.
#[tokio::test]
async fn state_is_the_core_answer_with_names() {
    let h = rig("state").await;
    let policies = json!([policy("Policy0", "VPN", &["Bridge1", "Wireguard5"]), policy("Policy1", "Policy2", &[]), policy("Policy2", "Дети", &[])]);
    router(&h, policies.clone());
    h.fake.rule("GET", "/shared/firc.policies", 200, json!({"policies": ["Policy0", "Policy2", "нет такой"]}));
    let m = h.started(run).await;
    let (status, v) = h.call("GET", api::STATE_PATH, "").await;
    let want = json!({
        "policies": policies,
        "connections": [{"interface": "Wireguard2", "title": "Германия", "owner": {"kind": "tunnel", "id": "t-aaaaaa"}, "up": true}],
        "devices": [{"mac": MAC, "name": "Ноутбук", "address": "", "online": true, "registered": true, "policy": "Policy2"}],
        "segments": {"Bridge1": "Гостевая сеть", "Wireguard5": "Дача"},
        "inRules": {"Policy0": ["firc"], "Policy1": ["firc"]},
    });
    assert_eq!((status, v), (200, want));
    m.stop().await;
}

// Движка нет — страница есть; ядро отказало — его отказ. Мутации: отказ `firc.policies` закрывает страницу; отказ ядра
// — пустой список → красный.
#[tokio::test]
async fn state_without_engine_and_without_core() {
    let h = rig("noengine").await;
    router(&h, json!([policy("Policy0", "VPN", &[])]));
    h.fake.rule("GET", "/shared/firc.policies", 503, json!({"code": "module_unavailable", "message": "нет"}));
    let m = h.started(run).await;
    let (status, v) = h.call("GET", api::STATE_PATH, "").await;
    assert_eq!((status, &v["inRules"], &v["segments"]), (200, &json!({}), &json!({})));
    assert_eq!(h.count("GET /ndms/interfaces"), 0, "имена сегментов без сегментов не нужны");
    let refusal = json!({"code": "ndms_timeout", "message": "роутер молчит"});
    h.fake.rule("GET", "/policies", 504, refusal.clone());
    assert_eq!(h.call("GET", api::STATE_PATH, "").await, (504, refusal));
    m.stop().await;
}

// Список устройств не прочитан — политики на месте, причина названа, назначенное устройство можно вернуть. Мутации:
// отказ внутри ответа 200 — «устройств нет»; отказ закрывает страницу; причина потеряна → красный.
#[tokio::test]
async fn state_says_why_devices_are_not_read() {
    let h = rig("nodevices").await;
    router(&h, json!([policy("Policy0", "VPN", &[])]));
    let m = h.started(run).await;
    let refusal = json!({"code": "ndms_timeout", "message": "роутер молчит"});
    let unread = json!({"code": "unavailable", "message": "роутер отказал: unable to resolve interface names."});
    for (status, answer, reason) in [(200, awgm_devkit::unread(), unread), (504, refusal.clone(), refusal)] {
        h.fake.rule("GET", "/ndms/rci/show/ip/hotspot", status, answer);
        let (status, v) = h.call("GET", api::STATE_PATH, "").await;
        assert_eq!((status, &v["devicesReason"]), (200, &reason));
        assert_eq!(v["devices"], json!([{"mac": MAC, "name": "", "address": "", "online": false, "registered": true, "policy": "Policy0"}]));
    }
    m.stop().await;
}

// Тело уходит ядру как пришло, ответ и отказ — как ответило оно; страницу зовут перечитать и тогда, когда часть могла
// примениться, но не когда ядро отказало до команд. Мутации: событие на 409; без события на 502; `details` потеряны;
// статус создания 200 → красный.
#[tokio::test]
async fn writes_pass_the_core_answer_on_and_publish() {
    let h = rig("writes").await;
    let m = h.started(run).await;
    let (list, one, devices) = ("/api/m/policies/policies", "/api/m/policies/policies/Policy0", "/api/m/policies/devices");
    let fresh = policy("Policy0", "VPN", &[]);
    let refused = |code: &str| json!({"code": code, "message": "нет", "details": {"policy": fresh}});
    let edit = json!({"rev": "1", "exits": ["Wireguard2"]});
    let set = json!({"set": {MAC: "Policy0", "02:00:00:00:00:0b": null}});
    let cases = [
        ("POST", list, "/policies", json!({"description": "Дети"}), 201, json!({"name": "Policy3"}), true),
        ("PUT", one, "/policies/Policy0", edit.clone(), 200, fresh.clone(), true),
        ("PUT", one, "/policies/Policy0", edit.clone(), 409, refused("conflict"), false),
        ("PUT", one, "/policies/Policy0", edit, 502, refused("ndms_rejected"), true),
        ("DELETE", one, "/policies/Policy0", json!({"rev": "1"}), 204, Value::Null, true),
        ("PUT", devices, "/policies/devices", set, 200, json!({"failed": [{"mac": MAC, "message": "нет"}]}), true),
    ];
    for (method, path, core, body, status, answer, told) in cases {
        h.fake.rule(method, core, status, answer.clone());
        let before = h.events().len();
        assert_eq!(h.call(method, path, &body.to_string()).await, (status, answer), "{method} {path}");
        let sent = h.fake.requests().into_iter().rfind(|r| r.method == method && r.path == core).unwrap();
        assert_eq!(sent.body, body);
        assert_eq!(h.events()[before..].to_vec(), if told { vec![json!({"resource": STATE, "reason": "saved"})] } else { vec![] }, "{method} {status}");
    }
    let (status, v) = h.call("PUT", one, r#"{"exits":[]}"#).await;
    assert_eq!((status, v["code"].as_str()), (400, Some("invalid_body")), "без rev править нечего: {v}");
    m.stop().await;
}

// Мутации: хук адреса — повод; снос интерфейса — нет; запуск движка — нет → красный.
#[tokio::test]
async fn events_that_change_the_page() {
    let h = rig("events").await;
    let m = h.started(run).await;
    let mut told = h.hits("POST", "/events");
    let iface = |hook| CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook };
    let quiet = [
        iface(HookName::IfIpChanged),
        iface(HookName::IfLayerChanged),
        CoreEvent::Viewers { present: true },
        CoreEvent::TunnelCheck { id: "t-aaaaaa".parse().unwrap(), state: CheckEvent::Slow, cause: None, at: None },
    ];
    let loud = [
        (iface(HookName::IfCreated), "iface"),
        (iface(HookName::IfDestroyed), "iface"),
        (CoreEvent::TunnelChanged { id: "t-aaaaaa".parse().unwrap() }, "tunnel"),
        (CoreEvent::ModuleChanged { name: "firc".parse().unwrap(), state: ModuleState::Running }, "module"),
    ];
    quiet.into_iter().for_each(|e| h.fake.emit(e));
    for (event, reason) in loud {
        h.fake.emit(event);
        let got = within("событие", told.recv()).await.unwrap();
        assert_eq!(got.body, json!({"resource": STATE, "reason": reason}));
    }
    m.stop().await;
}

// Мутации: `ndms.write` в правах; другой раздел или адрес → красный.
#[test]
fn policies_manifest() {
    let m = wired::manifest(include_bytes!("../manifest.json"), NAME, env!("CARGO_PKG_NAME"));
    assert_eq!(m.capabilities, [Capability::Policies, Capability::NdmsRead]);
    assert_eq!((&m.resources[..], &m.reads[..], m.schema), (&[STATE.to_owned()][..], &["firc.policies".to_owned()][..], 1));
    let [MenuItem { section, id, href, order, .. }] = &m.menu[..] else { panic!("{:?}", m.menu) };
    assert_eq!((section, id.as_str(), href.as_str(), *order), (&Section::Shell(ShellSection::Rules), "policies", "/policies", 300));
    assert_eq!(m.ui.routes, ["/policies"]);
}
