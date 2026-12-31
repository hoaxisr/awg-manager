//! Тесты политик фейка: ожидания — со стенда (`docs/rust/probes/2026-12-31-policy-permit-forms.txt`).

use super::*;
use crate::tests::{call, post};

const P: &str = "Policy5";

async fn fake() -> FakeNdms {
    let f = FakeNdms::start(KN1810).await;
    for id in ["Wireguard0", "Wireguard2"] {
        f.set_iface(id, json!({"global": true}));
    }
    f
}

async fn rc(f: &FakeNdms) -> Value {
    let (_, b) = call(f.addr(), "GET", "/rci/show/rc/ip/policy", "").await;
    serde_json::from_str(&b).unwrap()
}

/// Записи политики строкой: снятая — с `-`.
async fn permits(f: &FakeNdms) -> Vec<String> {
    let list = rc(f).await[P]["permit"].as_array().unwrap().clone();
    let of = |e: &Value| {
        let id = e["interface"].as_str().unwrap();
        assert_eq!(e["enabled"], json!(e["no"] != true), "{e}");
        if e["no"] == true { format!("-{id}") } else { id.to_owned() }
    };
    list.iter().map(of).collect()
}

async fn permit(f: &FakeNdms, policy: &str, id: &str, extra: Value) -> (String, String) {
    let mut p = json!({"global": true, "interface": id});
    p.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
    let r = post(f, json!({"ip": {"policy": {policy: {"permit": p}}}})).await;
    let s = &r["ip"]["policy"][policy]["permit"]["status"][0];
    (s["status"].as_str().unwrap().to_owned(), s["message"].as_str().unwrap().to_owned())
}

// Мутации: без `[]`; новая политика пустая; снятие удаляет запись; снятый не в конце;
// `order` не учитывать — красный.
#[tokio::test]
async fn permit_deny_and_order_as_router() {
    let f = fake().await;
    assert_eq!(rc(&f).await, json!([]));
    post(&f, json!({"ip": {"policy": {P: {"description": "awgm-probe"}}}})).await;
    assert_eq!(rc(&f).await[P]["description"], "awgm-probe");
    let start = permits(&f).await;
    assert!(start.len() >= 3 && start.iter().all(|e| e.starts_with('-')), "{start:?}");
    let allowed = |v: Vec<String>| v.into_iter().filter(|e| !e.starts_with('-')).collect::<Vec<_>>();
    for id in ["PPPoE0", "Wireguard0", "Wireguard2"] {
        assert_eq!(permit(&f, P, id, json!({})).await, ("message".into(), format!("\"{P}\": set permission to use {id}.")));
    }
    for _ in 0..2 {
        assert_eq!(permit(&f, P, "Wireguard0", json!({"no": true})).await, ("message".into(), format!("\"{P}\": set no permission to use Wireguard0.")));
        let now = permits(&f).await;
        assert_eq!(allowed(now.clone()), ["PPPoE0", "Wireguard2"]);
        assert_eq!(now.last().unwrap(), "-Wireguard0");
    }
    permit(&f, P, "Wireguard0", json!({"order": 0})).await;
    assert_eq!(allowed(permits(&f).await), ["Wireguard0", "PPPoE0", "Wireguard2"]);
    permit(&f, P, "Wireguard0", json!({"order": 1})).await;
    assert_eq!(allowed(permits(&f).await), ["PPPoE0", "Wireguard0", "Wireguard2"]);
}

// Мутации: `>` → `>=` (отказ на числе разрешённых); без проверки `order` — красный.
#[tokio::test]
async fn order_up_to_allowed_count() {
    let f = fake().await;
    permit(&f, P, "PPPoE0", json!({})).await;
    permit(&f, P, "Wireguard2", json!({})).await;
    let (status, message) = permit(&f, P, "Wireguard0", json!({"order": 3})).await;
    assert_eq!((status.as_str(), message.as_str()), ("error", "\"Policy5\": invalid order: 3."));
    assert!(permits(&f).await.contains(&"-Wireguard0".to_owned()));
    assert_eq!(permit(&f, P, "Wireguard0", json!({"order": 2})).await.0, "message");
    assert_eq!(permits(&f).await[..3], ["PPPoE0", "Wireguard2", "Wireguard0"]);
}

// Мутации: снятие по несуществующей политике не создаёт её; интерфейс не проверять;
// принять не-global — красный.
#[tokio::test]
async fn missing_policy_is_created_missing_interface_refused() {
    let f = fake().await;
    assert_eq!(permit(&f, "Policy77", "Wireguard0", json!({"no": true})).await.0, "message");
    assert!(f.policies(|p| p.contains_key("Policy77")));
    for (id, extra) in [("Wireguard88", json!({"no": true})), ("Wireguard88", json!({"order": 0})), ("Bridge0", json!({}))] {
        let (status, message) = permit(&f, "Policy77", id, extra).await;
        assert_eq!((status, message), ("error".into(), format!("\"Policy77\": no such global interface: {id}.")));
    }
}

// Потерянный ответ — команда применена. Мутация: без `policy_cmd` в `apply` → красный.
#[tokio::test]
async fn lost_reply_still_applies() {
    let f = fake().await;
    f.rule("permit", Reply::Lost);
    let body = json!({"ip": {"policy": {P: {"permit": {"global": true, "interface": "Wireguard0"}}}}}).to_string();
    let mut s = TcpStream::connect(f.addr()).await.unwrap();
    s.write_all(format!("POST /rci/ HTTP/1.1\r\ncontent-length: {}\r\n\r\n{body}", body.len()).as_bytes()).await.unwrap();
    s.read_to_end(&mut Vec::new()).await.unwrap();
    assert!(f.policies(|p| p.contains_key(P)));
}
