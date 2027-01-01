//! Правка настроек проверки и неизменность core.json.

use super::*;

// `core.json`, записанный тестом `http_tunnels_crud_roundtrip` до переезда типов в
// awgm-proto (после PUT, до DELETE): разбирается и сериализуется теми же байтами (F11).
// Мутация: сменить `rename_all` у `WanRef` → отказ загрузки, красный.
#[tokio::test]
async fn core_json_bytes_unchanged_after_type_move() {
    const P3: &[u8] = include_bytes!("../../testdata/core-p3.json");
    let dir = TmpDir::new("t4-p3");
    let p = dir.join("core.json");
    std::fs::write(&p, P3).unwrap();
    let h = store::load::<CoreData>(p, CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
    assert_eq!(serde_json::to_vec_pretty(&*h.get()).unwrap(), P3);
}

fn set_check(d: &mut CoreData, e: &str) -> Result<(), RecordError> {
    let e: TunnelEdit = serde_json::from_str(&format!(r#"{{"check":{e}}}"#)).unwrap();
    edit(d, &id("t-aaaaaa"), e, None)
}

// pingcheck B6: блок пишется, только если отличается от умолчания, — прежний файл разбирается и
// сохраняется теми же байтами. Мутация: писать блок всегда → красный.
#[test]
fn core_json_bytes_unchanged_with_default_check() {
    const P3: &[u8] = include_bytes!("../../testdata/core-p3.json");
    let mut d: CoreData = serde_json::from_slice(P3).unwrap();
    assert_eq!(json(&d), P3);
    let i = d.tunnels.iter().next().unwrap().0.clone();
    assert_eq!(d.tunnels.get(&i).unwrap().check(), &CheckSettings::default());
    let on = |v: bool| TunnelEdit { check: Some(CheckEdit { enabled: Some(v), ..CheckEdit::default() }), ..TunnelEdit::default() };
    edit(&mut d, &i, on(false), None).unwrap();
    assert_eq!(serde_json::to_value(&d).unwrap()["tunnels"][i.to_string()]["check"]["enabled"], false);
    assert_eq!(serde_json::from_slice::<CoreData>(&json(&d)).unwrap(), d);
    edit(&mut d, &i, on(true), None).unwrap();
    assert_eq!(json(&d), P3);
}

// П11. Мутация: блок заменяется целиком → красный.
#[test]
fn check_edit_keeps_absent_fields() {
    let mut d = CoreData::default();
    let c: CheckEdit = serde_json::from_str(r#"{"method":"warp","excludeColos":["DME"]}"#).unwrap();
    create(&mut d, id("t-aaaaaa"), TunnelCreate { check: Some(c), ..new("x") }, None, 1).unwrap();
    let mut want = CheckSettings { method: CheckMethod::Warp, exclude_colos: vec!["DME".into()], ..CheckSettings::default() };
    let got = |d: &CoreData| d.tunnels.get(&id("t-aaaaaa")).unwrap().check().clone();
    assert_eq!(got(&d), want);
    set_check(&mut d, r#"{"intervalSec":30,"hold":true}"#).unwrap();
    (want.interval_sec, want.hold) = (30, true);
    assert_eq!(got(&d), want);
    set_check(&mut d, r#"{"enabled":false,"failThreshold":5,"excludeColos":[]}"#).unwrap();
    want = CheckSettings { enabled: false, fail_threshold: 5, exclude_colos: vec![], ..want };
    assert_eq!(got(&d), want);
    set_check(&mut d, r#"{"method":"http","target":" example.com/x "}"#).unwrap();
    want = CheckSettings { method: CheckMethod::Http, target: "example.com/x".into(), ..want };
    assert_eq!(got(&d), want);
    set_check(&mut d, r#"{"maxLatencyMs":150}"#).unwrap();
    want.max_latency_ms = Some(150);
    assert_eq!(got(&d), want);
    set_check(&mut d, r#"{"intervalSec":40}"#).unwrap();
    want.interval_sec = 40;
    assert_eq!(got(&d), want);
    set_check(&mut d, r#"{"maxLatencyMs":null}"#).unwrap();
    want.max_latency_ms = None;
    assert_eq!(got(&d), want);
    // Правка без блока его не трогает.
    edit(&mut d, &id("t-aaaaaa"), TunnelEdit { name: Some("y".into()), ..TunnelEdit::default() }, None).unwrap();
    assert_eq!(got(&d), want);
}

// Мутации: границы шире; `https` принят; `target` при `warp` принят → красный.
#[test]
fn check_edit_rejects_bad_values() {
    let mut d = with(&["t-aaaaaa"]);
    let before = d.clone();
    let many = format!(r#"{{"excludeColos":[{}]}}"#, vec![r#""DME""#; 65].join(","));
    let long = |n| format!(r#"{{"target":"http://a/{}"}}"#, "x".repeat(n - "http://a/".len()));
    for bad in [
        r#"{"intervalSec":9}"#,
        r#"{"intervalSec":3601}"#,
        r#"{"failThreshold":0}"#,
        r#"{"failThreshold":11}"#,
        r#"{"maxLatencyMs":49}"#,
        r#"{"maxLatencyMs":2001}"#,
        r#"{"target":"https://example.com/"}"#,
        r#"{"target":"HTTPS://example.com/"}"#,
        r#"{"target":"ftp://example.com/"}"#,
        r#"{"target":"http://"}"#,
        r#"{"target":"http://u:p@example.com/"}"#,
        r#"{"target":"http://[2001:db8::1]/"}"#,
        r#"{"target":"example.com:0/"}"#,
        r#"{"target":"example.com:65536/"}"#,
        r#"{"target":"a b"}"#,
        r#"{"method":"warp","target":"example.com"}"#,
        r#"{"excludeColos":["dme"]}"#,
        r#"{"excludeColos":[""]}"#,
        r#"{"excludeColos":["ABCDEFGH"]}"#,
        &many,
        &long(2049),
        r#"{"method":"icmp","target":"http://1.1.1.1"}"#,
        r#"{"method":"icmp","target":"example.com:80"}"#,
        r#"{"method":"icmp","target":"example.com/x"}"#,
        r#"{"method":"icmp","target":"::1"}"#,
    ] {
        let r = set_check(&mut d, bad);
        assert!(matches!(r, Err(RecordError::Invalid(_))), "{bad}: {r:?}");
    }
    assert_eq!(d, before);
    for good in [
        r#"{"intervalSec":10,"failThreshold":1}"#,
        r#"{"intervalSec":3600,"failThreshold":10,"excludeColos":["A","ABCDEF7"]}"#,
        r#"{"target":"http://Example.com:8080/x?y=1"}"#,
        r#"{"maxLatencyMs":50}"#,
        r#"{"maxLatencyMs":2000}"#,
        r#"{"target":"8.8.8.8"}"#,
        r#"{"target":"192.0.2.1:80/x"}"#,
        &long(2048),
        r#"{"target":"1.1.1.1","method":"icmp"}"#,
        r#"{"target":"example.com"}"#,
        r#"{"target":""}"#,
        r#"{"target":"","method":"warp"}"#,
    ] {
        set_check(&mut d, good).unwrap_or_else(|e| panic!("{good}: {e}"));
    }
}
