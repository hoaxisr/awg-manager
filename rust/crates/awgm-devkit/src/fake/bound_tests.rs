//! Тесты привязок фейка: ожидания — со стенда (`docs/rust/probes/2027-01-02-bound-routes-forms.txt`).

use super::*;
use crate::tests::{call, post};

// Мутации: новая — не в конец; `index` от места; чужой index принят; снос интерфейса трогает остальные; запись того же
// ключа — второй; `comment` не добавлен → красный.
#[tokio::test]
async fn bound_lists_behave_like_router() {
    let f = FakeNdms::start(KN1810).await;
    let read = async || serde_json::from_str::<Vec<Value>>(&call(f.addr(), "GET", "/rci/show/rc/dns-proxy/route", "").await.1).unwrap();
    let names = |v: &[Value]| v.iter().map(|e| format!("{}@{}", e["group"].as_str().unwrap(), e["interface"].as_str().unwrap())).collect::<Vec<_>>();
    let add = |g: &str, i: &str| json!({"dns-proxy": {"route": [{"group": g, "interface": i, "auto": true}]}});
    for (g, i) in [("a", "OpkgTun9"), ("b", "OpkgTun9"), ("a", "Wireguard9"), ("a", "OpkgTun9")] {
        post(&f, add(g, i)).await;
    }
    let all = read().await;
    assert_eq!((names(&all), &all[0]["comment"]), (vec!["a@OpkgTun9".into(), "b@OpkgTun9".into(), "a@Wireguard9".into()], &json!("")));
    let rule = |i: &Value, to: &str| json!({"dns-proxy": {"route": {"rule": {"index": i, "new-index": to}}}});
    post(&f, rule(&all[2]["index"], "0")).await;
    let moved = read().await;
    assert_eq!((names(&moved)[0].as_str(), &moved[0]["index"]), ("a@Wireguard9", &all[2]["index"]));
    for (i, to) in [(&json!("zz"), "0"), (&all[0]["index"], "3")] {
        assert!(post(&f, rule(i, to)).await.to_string().contains("error"), "{i} {to}");
    }
    post(&f, json!({"ip": {"name-server": {"address": "10.9.9.9", "interface": "OpkgTun9"}}})).await;
    assert_eq!(f.bound(|b| b[3].clone()), [json!({"address": "10.9.9.9", "domain": "", "interface": "OpkgTun9"})]);
    post(&f, json!({"interface": {"OpkgTun9": {"no": true}}})).await;
    assert_eq!((names(&read().await), f.bound(|b| b[3].len())), (vec!["a@Wireguard9".into()], 0));
}
