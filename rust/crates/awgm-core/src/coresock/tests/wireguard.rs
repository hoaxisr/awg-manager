//! `GET /ndms/wireguard`.

use super::*;

// R150: все записи настроек — с портом числом или строкой и без него; своя по метке настроек и по записи туннеля;
// ключей, PSK и адресов в ответе нет; настройки не прочитались — отказ. Мутации: порт не читается; `server`, `own` и
// `builtin` всегда одно; в ответ уходит ключ; отказ чтения — пустой список: красный.
#[tokio::test]
async fn coresock_wireguard_lists_every_record() {
    let f = FakeNdms::start(KN1810).await;
    let peer = |address: &str| json!({"key": KEY, "preshared-key": PRIV, "endpoint": {"address": address}});
    let rc = json!({
        "Wireguard0": {"description": "Wireguard VPN Server", "wireguard": {"private-key": PRIV, "listen-port": {"port": "51820"}, "peer": [peer(""), {"key": KEY}]}},
        "Wireguard2": {"description": "x [awgm:hello/srv-1]", "wireguard": {"listen-port": {"port": 42104}, "asc": {"jc": "4"}, "peer": [peer("192.0.2.1:51820")]}},
        "Wireguard9": {"wireguard": {}},
        "Bridge0": {"description": "Home"},
    });
    f.get_rule("/rci/show/rc/interface/", Reply::Raw(rc.to_string().leak()));
    let c = cx_on(f, None, mods()).await;
    let (status, body) = c.raw("GET", "/ndms/wireguard", Some("hello"), "").await;
    let want = json!([
        {"id": "Wireguard0", "description": "Wireguard VPN Server", "port": 51820, "peers": 2, "awg": false, "server": true, "own": false, "builtin": true},
        {"id": "Wireguard2", "description": "x [awgm:hello/srv-1]", "port": 42104, "peers": 1, "awg": true, "server": false, "own": true, "builtin": false},
        {"id": "Wireguard9", "description": "", "peers": 0, "awg": false, "server": true, "own": false, "builtin": false},
    ]);
    assert_eq!((status, serde_json::from_str::<Value>(&body).unwrap()), (200, want));
    for secret in [PRIV, KEY, "192.0.2.1"] {
        assert!(!body.contains(secret), "{body}");
    }
    assert_eq!(c.core("hello").ndms_wireguard().await.unwrap().len(), 3);
    c.f.clear_rules();
    c.f.get_rule("/rci/show/rc/interface/", Reply::Http { status: 500, detail: "" });
    assert!(c.core("hello").ndms_wireguard().await.is_err());
}
