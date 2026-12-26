//! Офлайн-тесты ProtonVPN (пункты 13–17 разбора #1486, #1480/#1482, ревью #1492):
//! реальный асинхронный рабочий путь `run_with` + `FakeCore` + Unix-сокет +
//! фейковый `awgm-fetch` через POSIX FIFO, без сети и без `sleep`.

mod common;

use std::collections::BTreeSet;
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_mod_freevpn::data::ModuleData;
use awgm_mod_freevpn::fetch::FetchRoute;
use awgm_mod_freevpn::module::NAME;
use awgm_mod_freevpn::proton::{
    PROTON_CERT_DURATION, PROTON_CODE_KEY_CONFLICT, ProtonAccount, ProtonImportRequest,
    ProtonSecrets, ProtonServer, ProtonSource, apply_cert_times,
    ed25519_public_key_from_wg_private, generate_proton_keys, parse_proton_conf,
    proton_cert_public_pem, proton_used_servers, stream_parse_free_servers,
};
use awgm_mod_freevpn::proton_http::{
    PROTON_ERR_CLOCK_SKEW, PROTON_ERR_NEED_KEY, PROTON_ERR_RENEW_FAILED,
    PROTON_ERR_SERVERS_REFRESH_FAILED, PROTON_LOGICALS_MAX_BYTES, PROTON_REFRESH_STOP_GRACE,
};
use awgm_mod_freevpn::runtime::SnapshotDir;
use awgm_mod_freevpn::warp::{
    TargetMode, TokenOrigin, WARP_PEER_PUBLIC_KEY, WarpAccount, keypair_from_secret_bytes,
    public_key_of,
};
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::exit;
use awgm_proto::tunnel::TunnelId;
use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use common::{
    FetchServer, Gate, H, SilentCore, b64_key, recv_timeout, sample_free_proton, wait_event_reason,
};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::sync::mpsc;

fn hex_to_bytes32(hex: &str) -> [u8; 32] {
    assert_eq!(hex.len(), 64);
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
    }
    out
}

fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

fn proton_tunnel_json(
    id: &str,
    name: &str,
    local_pub: &str,
    peer_pub: &str,
    endpoint: &str,
    owned: bool,
    qlen: u32,
) -> Value {
    let mut v = json!({
        "id": id,
        "name": name,
        "enabled": true,
        "backend": "kernel",
        "defaultRoute": false,
        "wan": "auto",
        "publicKey": local_pub,
        "interface": {
            "addresses": ["10.2.0.2/32"],
            "mtu": 1280,
            "dns": ["1.1.1.1", "1.0.0.1"],
            "awg": {
                "qlen": qlen,
                "jc": 4,
                "jmin": 40,
                "jmax": 70,
                "s1": 0,
                "s2": 0,
                "s3": 0,
                "s4": 0,
                "h1": "1",
                "h2": "2",
                "h3": "3",
                "h4": "4"
            }
        },
        "peer": {
            "publicKey": peer_pub,
            "endpoint": endpoint,
            "allowedIps": ["0.0.0.0/0"],
            "persistentKeepalive": "25"
        },
        "link": {"ndms": "OpkgTun5", "kernel": "opkgtun5"},
        "state": "running",
        "rx": 0,
        "tx": 0,
        "stale": false,
        "check": {
            "settings": {"enabled": true, "method": "http", "target": "", "intervalSec": 45, "failThreshold": 3, "excludeColos": []},
            "state": "ok",
            "fails": 0,
            "target": "http://cp.cloudflare.com/generate_204",
        }
    });
    if owned {
        v["createdBy"] = json!(NAME);
    }
    v
}

type SampleLogicalRow<'a> = (&'a str, &'a str, &'a str, u32, i32, i32, &'a str, &'a str, i32);

fn sample_logicals_json(servers: &[SampleLogicalRow<'_>]) -> String {
    let list: Vec<Value> = servers
        .iter()
        .map(
            |(name, country, city, load, tier, lstat, ip, pub_k, estat)| {
                json!({
                    "Name": name,
                    "ExitCountry": country,
                    "City": city,
                    "Load": load,
                    "Tier": tier,
                    "Status": lstat,
                    "Servers": [{
                        "EntryIP": ip,
                        "X25519PublicKey": pub_k,
                        "Status": estat,
                        "EntryPerProtocol": {
                            "WireGuardUDP": { "IPv4": ip }
                        }
                    }]
                })
            },
        )
        .collect();
    json!({"Code": 1000, "LogicalServers": list}).to_string()
}

fn mock_pppoe0_wan(h: &H) {
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([
            {
                "id": "PPPoE0",
                "type": "Ppp",
                "description": "ISP PPPoE",
                "kernel": "ppp0",
                "state": "up",
                "conf": "running",
                "linkUp": true,
                "address": "198.51.100.1"
            },
            {
                "id": "Bridge0",
                "type": "Bridge",
                "description": "Home LAN",
                "kernel": "br0",
                "state": "up",
                "conf": "running",
                "linkUp": true,
                "address": "192.168.1.1"
            },
            {
                "id": "WifiMaster0/AccessPoint0",
                "type": "AccessPoint",
                "description": "WiFi AP",
                "kernel": "ra0",
                "state": "up",
                "conf": "running",
                "linkUp": true,
                "address": ""
            }
        ]),
    );
    h.fake.rule(
        "GET",
        "/ndms/rci/show/ip/route",
        200,
        json!([{"destination": "0.0.0.0/0", "interface": "PPPoE0"}]),
    );
}

fn other_running_tunnel_json(id: &str) -> Value {
    let (_, other_pub) = keypair_from_secret_bytes([221u8; 32]);
    proton_tunnel_json(
        id,
        "ForeignOther",
        &other_pub,
        &b64_key(222),
        "198.51.100.222:51820",
        false,
        0,
    )
}

// B71, B73, B79, п. 9: совместимость вывода Ed25519 SPKI PEM из закрытого ключа WireGuard
// (все 5 векторов RFC 8032 §7.1 без SHA-512 и поля `seed`), разбор `.conf`, строгая проверка
// `Status == 1` в `/vpn/v1/logicals` и скрытие секретов в Debug.
#[test]
fn b53_ed25519_spki_rfc8032_wg_key_compat_conf_and_logicals_status() {
    // 5 официальных векторов RFC 8032 §7.1: `clamp(SHA-512(seed)[..32])` -> Ed25519 pubkey + SPKI PEM.
    let vectors = [
        (
            "307c83864f2833cb427a2ef1c00a013cfdff2768d980c0a3a520f006904de94f",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            Some("-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=\n-----END PUBLIC KEY-----\n"),
        ),
        (
            "68bd9ed75882d52815a97585caf4790a7f6c6b3b7f821c5e259a24b02e502e51",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            Some("-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAPUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw=\n-----END PUBLIC KEY-----\n"),
        ),
        (
            "909a8b755ed902849023a55b15c23d11ba4d7f4ec5c2f51b1325a181991ea95c",
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            Some("-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA/FHNjmIYoaONpH7QAjDwWAgW7RO6MwOsXeuRFUiQgCU=\n-----END PUBLIC KEY-----\n"),
        ),
        (
            "609c888d0ef886d34b6edef27fb244aa04b3a49c82260e6ab86e784ff488cc48",
            "278117fc144c72340f67d0f2316e8386ceffbf2b2428c9c51fef7c597f1d426e",
            None,
        ),
        (
            "30ddce4f59e04bec0b5713f19b07a09272d8dbd65da8a5f41a8f52c77241b645",
            "ec172b93ad5e563bf4932c70e1245034c35467ef2efd4d64ebf819683467e2bf",
            None,
        ),
    ];
    for (wg_priv_hex, want_pub_hex, want_pem) in vectors {
        let raw_priv = hex_to_bytes32(wg_priv_hex);
        let got_pub = ed25519_public_key_from_wg_private(&raw_priv);
        assert_eq!(bytes_to_hex(&got_pub), want_pub_hex);
        let wg_priv_b64 = B64_STD.encode(raw_priv);
        let got_pem = proton_cert_public_pem(&wg_priv_b64).expect("SPKI PEM");
        if let Some(expected_pem) = want_pem {
            assert_eq!(got_pem, expected_pem);
        }
        let generated = generate_proton_keys(raw_priv);
        assert_eq!(generated.wg_private_key, wg_priv_b64);
        assert_eq!(
            public_key_of(&generated.wg_private_key).unwrap(),
            generated.wg_public_key
        );
        assert_eq!(generated.cert_public_pem, got_pem);
        let dbg = format!("{generated:?}");
        assert!(!dbg.contains(&generated.wg_private_key));
    }

    // Произвольный секрет: `proton_cert_public_pem(wg_private_key)` совпадает с `generate_proton_keys`.
    let arbitrary = generate_proton_keys([0xA5; 32]);
    assert_eq!(
        proton_cert_public_pem(&arbitrary.wg_private_key).unwrap(),
        arbitrary.cert_public_pem
    );
    assert_eq!(
        public_key_of(&arbitrary.wg_private_key).unwrap(),
        arbitrary.wg_public_key
    );

    // Разбор `.conf` ProtonVPN.
    let (priv_k, _) = keypair_from_secret_bytes([9u8; 32]);
    let peer_k = b64_key(42);
    let conf = format!(
        "[Interface]\nPrivateKey = {priv_k}\nAddress = 10.2.0.2/32\n\n[Peer]\n# NL-FREE#149\nPublicKey = {peer_k}\nEndpoint = 203.0.113.55:51820\n"
    );
    let (got_priv, srv) = parse_proton_conf(&conf).unwrap();
    assert_eq!(got_priv, priv_k);
    assert_eq!(srv.name, "NL-FREE#149");
    assert_eq!(srv.country, "NL");
    assert_eq!(srv.endpoint, "203.0.113.55:51820");
    assert_eq!(srv.public_key, peer_k);

    let bad_v6 = format!(
        "[Interface]\nPrivateKey = {priv_k}\n[Peer]\nPublicKey = {peer_k}\nEndpoint = [2001:db8::1]:51820\n"
    );
    assert!(parse_proton_conf(&bad_v6).is_err());

    // П. 9: в `/vpn/v1/logicals` рабочей считается строго `Status == 1` (отсутствующий `Status`,
    // `Status == 0` и `Status == 2` отвергаются; наблюдаемый адрес без `Status == 1` помечается down).
    let k1 = b64_key(1);
    let k2 = b64_key(2);
    let k3 = b64_key(3);
    let k4 = b64_key(4);
    let body = json!({
        "Code": 1000,
        "LogicalServers": [
            {
                "Name": "NL-FREE#1", "ExitCountry": "nl", "City": "Amsterdam",
                "Load": 50, "Tier": 0, "Status": 1,
                "Servers": [{"EntryIP": "203.0.113.10", "X25519PublicKey": k1, "Status": 1}]
            },
            {
                "Name": "JP-FREE#2", "ExitCountry": "JP", "City": "Tokyo",
                "Load": 15, "Tier": 0, "Status": 1,
                "Servers": [{"EntryIP": "203.0.113.20", "X25519PublicKey": k2, "Status": 1}]
            },
            {
                "Name": "NO-LOGICAL-STATUS", "ExitCountry": "DE", "City": "Berlin",
                "Load": 5, "Tier": 0,
                "Servers": [{"EntryIP": "203.0.113.41", "X25519PublicKey": k3, "Status": 1}]
            },
            {
                "Name": "NO-ENTRY-STATUS", "ExitCountry": "FR", "City": "Paris",
                "Load": 5, "Tier": 0, "Status": 1,
                "Servers": [{"EntryIP": "203.0.113.42", "X25519PublicKey": k3}]
            },
            {
                "Name": "STATUS-2", "ExitCountry": "SE", "City": "Stockholm",
                "Load": 5, "Tier": 0, "Status": 2,
                "Servers": [{"EntryIP": "203.0.113.43", "X25519PublicKey": k3, "Status": 2}]
            },
            {
                "Name": "PAID#9", "ExitCountry": "CH", "City": "Zurich",
                "Load": 5, "Tier": 2, "Status": 1,
                "Servers": [{"EntryIP": "203.0.113.30", "X25519PublicKey": k3, "Status": 1}]
            },
            {
                "Name": "PRIV#1", "ExitCountry": "FR", "City": "",
                "Load": 1, "Tier": 0, "Status": 1,
                "Servers": [{"EntryIP": "10.0.0.1", "X25519PublicKey": k4, "Status": 1}]
            },
            {
                "Name": "DOWN#1", "ExitCountry": "DE", "City": "",
                "Load": 1, "Tier": 0, "Status": 0,
                "Servers": [{"EntryIP": "203.0.113.99", "X25519PublicKey": k4, "Status": 0}]
            }
        ]
    })
    .to_string();
    let watched = BTreeSet::from([
        "203.0.113.99:51820".to_owned(),
        "203.0.113.41:51820".to_owned(),
        "203.0.113.42:51820".to_owned(),
        "203.0.113.10:51820".to_owned(),
    ]);
    let parsed = stream_parse_free_servers(200, &body, &watched).unwrap();
    assert_eq!(parsed.servers.len(), 2);
    assert_eq!(parsed.servers[0].name, "JP-FREE#2");
    assert_eq!(parsed.servers[1].name, "NL-FREE#1");
    assert!(parsed.down_endpoints.contains("203.0.113.99:51820"));
    assert!(parsed.down_endpoints.contains("203.0.113.41:51820"));
    assert!(parsed.down_endpoints.contains("203.0.113.42:51820"));
    assert!(!parsed.down_endpoints.contains("203.0.113.10:51820"));

    // Фильтр WAN/маршрутов `SnapshotDir` (п. 4, F3/F4): LAN-VLAN без IP отсеиваются, WAN-VLAN
    // с IP и явный `warpApiRoute` (NDMS -> kernel) определяются точно.
    let ndms_ifaces: Vec<awgm_proto::ndms::IfaceOut> = serde_json::from_value(json!([
        {
            "id": "GigabitEthernet0/Vlan1",
            "type": "Vlan",
            "description": "Home LAN",
            "kernel": "eth2",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": ""
        },
        {
            "id": "GigabitEthernet0/Vlan2",
            "type": "Vlan",
            "description": "ISP VLAN",
            "kernel": "eth3",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": "198.51.100.2"
        },
        {
            "id": "PPPoE0",
            "type": "PPPoE",
            "description": "PPPoE",
            "kernel": "ppp0",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": "198.51.100.10"
        },
        {
            "id": "Bridge0",
            "type": "Bridge",
            "description": "Home",
            "kernel": "br0",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": "192.168.1.1"
        },
        {
            "id": "WifiMaster0/AccessPoint0",
            "type": "AccessPoint",
            "description": "Wi-Fi",
            "kernel": "ra0",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": ""
        },
        {
            "id": "Wireguard2",
            "type": "Wireguard",
            "description": "WG",
            "kernel": "nwg0",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": "10.0.0.2"
        }
    ]))
    .unwrap();
    let snap_ndms =
        SnapshotDir::from_core_with_ndms(Vec::new(), &ModuleData::default(), &ndms_ifaces, None);
    assert!(snap_ndms.is_wan_iface("PPPoE0"));
    assert!(snap_ndms.is_wan_iface("GigabitEthernet0/Vlan2"));
    assert!(snap_ndms.matches_route_iface("GigabitEthernet0/Vlan2", "eth3"));
    assert!(snap_ndms.matches_route_iface("PPPoE0", "ppp0"));
    assert!(!snap_ndms.is_wan_iface("GigabitEthernet0/Vlan1"));
    assert!(!snap_ndms.is_wan_iface("Bridge0"));
    assert!(!snap_ndms.is_wan_iface("WifiMaster0/AccessPoint0"));
    assert!(!snap_ndms.is_wan_iface("Wireguard2"));
    // Без списка NDMS имена интерфейсов не угадываются (префиксного fallback нет).
    let snap_empty = SnapshotDir::from_core(Vec::new(), &ModuleData::default());
    assert!(!snap_empty.is_wan_iface("PPPoE0"));
    assert!(!snap_empty.is_wan_iface("ISP"));
    assert!(!snap_empty.is_wan_iface("WifiMaster0/WifiStation0"));
    assert!(!snap_empty.is_wan_iface("GigabitEthernet0/Vlan1"));
    assert!(!snap_empty.is_wan_iface("Bridge0"));
    assert!(!snap_empty.is_wan_iface("WifiMaster0/AccessPoint0"));
    assert!(!snap_empty.is_wan_iface("Wireguard2"));
    assert!(!snap_empty.is_wan_iface("OpkgTun5"));
    assert!(!snap_empty.is_wan_iface("GigabitEthernet0/0"));

    // B79: секреты скрыты в Debug.
    let acct = sample_free_proton(7, 2000, 1500, 1000);
    let acct_dbg = format!("{acct:?}");
    for sec in [&acct.secrets.private_key, "uid-seed", "at-seed", "rt-seed"] {
        assert!(!acct_dbg.contains(sec), "утечка секрета в Debug: {acct_dbg}");
    }
    let imp_dbg = format!("{:?}", ProtonImportRequest { confs: vec![conf] });
    assert!(!imp_dbg.contains(&priv_k));
}

// П. 2: `timerfd` по `CLOCK_REALTIME` с `TFD_TIMER_ABSTIME` — прошедший дедлайн срабатывает
// сразу, ближайший — по стенным часам, далёкий не срабатывает раньше и чисто снимается при отмене.
#[cfg(target_os = "linux")]
#[tokio::test]
async fn proton_item2_realtime_timerfd_deadline() {
    use std::time::{SystemTime, UNIX_EPOCH};

    use awgm_mod_freevpn::proton_http::wait_realtime_timespec;

    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap();
    let now_sec = now.as_secs() as i64;

    // 1. Прошедшая метка срабатывает немедленно.
    tokio::time::timeout(Duration::from_secs(2), wait_realtime_timespec(now_sec - 1, 0))
        .await
        .expect("прошедший timerfd должен сработать сразу")
        .unwrap();

    // 2. Ближайшая абсолютная метка (+40 мс) срабатывает вовремя.
    let near = now + Duration::from_millis(40);
    tokio::time::timeout(
        Duration::from_secs(2),
        wait_realtime_timespec(near.as_secs() as i64, near.subsec_nanos() as i64),
    )
    .await
    .expect("ближайший timerfd должен сработать")
    .unwrap();

    // 3. Далёкая метка (+3600 с) не срабатывает преждевременно и освобождает fd при отмене.
    let fired = tokio::select! {
        _ = wait_realtime_timespec(now_sec + 3600, 0) => true,
        _ = tokio::time::sleep(Duration::from_millis(20)) => false,
    };
    assert!(!fired, "далёкий timerfd не должен срабатывать раньше срока");
}

// B71, B72, B74, B79, пп. 10, 11, 14: официальный гостевой поток, `Mode:"persistent"` + `Duration`
// + `Renew:true`, лимит `/logicals` = 8 МиБ, валидация `(interface, dns)`, `401` только по HTTP-статусу
// (а не по `Code: 401`/`10013` при HTTP 400) и отсутствие секретов в API.
#[tokio::test]
async fn proton_b53_b54_item14_official_guest_flow_persistent_cert_and_renew_flag() {
    let mut h = H::with_clock("fv-p-guest", 1_700_000_000).await;
    let cert_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let cert_bodies_in = cert_bodies.clone();
    let cert_mode = Arc::new(AtomicUsize::new(0)); // 0=ok, 1=401, 2=400+Code:10013
    let cert_mode_in = cert_mode.clone();
    let k1 = b64_key(11);
    let k2 = b64_key(12);

    let fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        assert!(
            url.starts_with("https://vpn-api.proton.me/"),
            "только официальный API Proton: {url}"
        );
        if url.ends_with("/auth/v4/sessions") {
            (
                200,
                json!({"Code": 1000, "UID": "init-uid", "AccessToken": "init-at", "RefreshToken": "init-rt"})
                    .to_string(),
            )
        } else if url.ends_with("/auth/v4/credentialless") {
            assert_eq!(req["headers"]["x-pm-uid"], "init-uid");
            assert_eq!(req["headers"]["authorization"], "Bearer init-at");
            (
                200,
                json!({"Code": 1000, "UID": "guest-uid-1", "AccessToken": "guest-at-1", "RefreshToken": "guest-rt-1"})
                    .to_string(),
            )
        } else if url.ends_with("/vpn/v1/certificate") {
            let mode = cert_mode_in.swap(0, Ordering::SeqCst);
            if mode == 1 {
                return (
                    401,
                    json!({"Code": 401, "Error": "Invalid access token"}).to_string(),
                );
            }
            if mode == 2 {
                // П. 11: HTTP 400 с Code 10013 — НЕ 401: не должен вызывать /auth/v4/refresh и менять ключ.
                return (
                    400,
                    json!({"Code": 10013, "Error": "bad request"}).to_string(),
                );
            }
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            cert_bodies_in.lock().unwrap().push(body);
            (
                200,
                json!({
                    "Code": 1000,
                    "ExpirationTime": 1_700_604_800i64,
                    "RefreshTime": 1_700_518_400i64
                })
                .to_string(),
            )
        } else if url.contains("/vpn/v1/logicals") {
            // Только v1 отдаёт `Status` и `Load` логического сервера; без `Tier=0` ответ впятеро больше.
            assert!(url.ends_with("/vpn/v1/logicals?Tier=0&WithEntriesForProtocols=WireGuardUDP"), "{url}");
            assert_eq!(req["timeoutSec"], 60);
            assert_eq!(req["max"], PROTON_LOGICALS_MAX_BYTES);
            assert_eq!(PROTON_LOGICALS_MAX_BYTES, 8 << 20);
            (
                200,
                sample_logicals_json(&[
                    ("NL-FREE#1", "NL", "Amsterdam", 40, 0, 1, "203.0.113.10", &k1, 1),
                    ("JP-FREE#2", "JP", "Tokyo", 10, 0, 1, "203.0.113.20", &k2, 1),
                ]),
            )
        } else if url.ends_with("/auth/v4/refresh") {
            assert_eq!(req["headers"]["x-pm-uid"], "guest-uid-1");
            assert!(
                req["headers"].get("authorization").is_none(),
                "/auth/v4/refresh не должен слать Authorization"
            );
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            assert_eq!(body["UID"], "guest-uid-1");
            assert_eq!(body["RefreshToken"], "guest-rt-1");
            assert_eq!(body["ResponseType"], "token");
            assert_eq!(body["GrantType"], "refresh_token");
            assert_eq!(body["RedirectURI"], "https://protonmail.ch");
            (
                200,
                json!({"Code": 1000, "AccessToken": "guest-at-2", "RefreshToken": "guest-rt-2"})
                    .to_string(),
            )
        } else {
            panic!("неожиданный запрос Proton: {req}");
        }
    });

    let m = h.started().await;

    // B72: неполная пара (interface без dns) отклоняется 400 до сети.
    let (st_bad, v_bad) = h
        .post("/api/m/freevpn/proton/connect", &json!({"ifname": "opkgtun0"}))
        .await;
    assert_eq!(
        (st_bad, v_bad["code"].as_str()),
        (400, Some("freevpn.invalid_input"))
    );
    assert!(fs.calls().is_empty());

    // B71 + п. 14: подключение через явный маршрут (ifname + dns).
    let (st_conn, v_conn) = h
        .post(
            "/api/m/freevpn/proton/connect",
            &json!({"ifname": "opkgtun0", "dns": ["1.1.1.1"]}),
        )
        .await;
    assert_eq!(st_conn, 200, "connect failed: {v_conn}");
    assert_eq!(v_conn["source"], "free");
    assert_eq!(v_conn["hasSession"], true);
    assert_eq!(v_conn["expired"], false);
    assert_eq!(v_conn["certExpiresUnix"], 1_700_604_800i64);
    assert_eq!(v_conn["certRefreshUnix"], 1_700_518_400i64);
    assert_eq!(v_conn["servers"][0]["name"], "JP-FREE#2");

    // B79: ни один секрет не попадает в ответ connect и GET /state.
    let (_, st_json) = h.get("/api/m/freevpn/state").await;
    let combined = format!("{v_conn} {st_json}");
    for secret in [
        "privateKey",
        "accessToken",
        "refreshToken",
        "guest-uid-1",
        "guest-at-1",
        "guest-rt-1",
    ] {
        assert!(!combined.contains(secret), "утечка секрета {secret}: {combined}");
    }

    // Проверка п. 14 для первого сертификата: persistent + Duration, без Renew и без session.
    {
        let cbs = cert_bodies.lock().unwrap();
        assert_eq!(cbs.len(), 1);
        assert_eq!(cbs[0]["Mode"], "persistent");
        assert_eq!(cbs[0]["Duration"], PROTON_CERT_DURATION);
        assert_eq!(cbs[0]["DeviceName"], "AWG Manager");
        assert!(cbs[0].get("Renew").is_none());
        assert!(cbs[0].get("ClientPublicKeyMode").is_none());
    }

    // П. 11: HTTP 400 + Code 10013 не вызывает `/auth/v4/refresh` и не меняет ключ.
    let calls_before_10013 = fs.calls().len();
    cert_mode.store(2, Ordering::SeqCst);
    let (st_c10013, _) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(st_c10013, 502);
    assert_eq!(
        fs.calls().len(),
        calls_before_10013 + 1,
        "HTTP 400 + Code 10013 не должен вызывать /auth/v4/refresh"
    );

    // Явное продление с HTTP 401 -> однократный /auth/v4/refresh -> повтор с Renew: true.
    cert_mode.store(1, Ordering::SeqCst);
    let (st_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(st_ref, 200, "refresh failed: {v_ref}");
    assert_eq!(v_ref["publicKey"], v_conn["publicKey"]);
    {
        let cbs = cert_bodies.lock().unwrap();
        assert_eq!(cbs.len(), 2);
        assert_eq!(cbs[1]["Mode"], "persistent");
        assert_eq!(cbs[1]["Duration"], PROTON_CERT_DURATION);
        assert_eq!(cbs[1]["Renew"], true);
    }

    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let p = disk.proton.unwrap();
    assert_eq!(p.secrets.access_token, "guest-at-2");
    assert_eq!(p.secrets.refresh_token, "guest-rt-2");
    assert_eq!(m.stop().await, exit::OK);
}

// П. 1 (`TestProtonConnect_CustomServerNotAdded` и `TestProtonRefresh_ForeignServerNotAdded`):
// переход со своих конфигов (`custom`) на Free не переносит сервер конфига в список Free и
// переводит туннель на бесплатный сервер; refresh не добавляет сервер туннеля на чужом ключе.
#[tokio::test]
async fn proton_item1_custom_to_free_and_foreign_server_not_added() {
    // Часть 1: Custom -> Free (`TestProtonConnect_CustomServerNotAdded`).
    {
        let mut h = H::with_clock("fv-p-item1a", 1_700_000_000).await;
        let (custom_priv, custom_pub) = keypair_from_secret_bytes([81u8; 32]);
        let custom_peer = b64_key(82);
        let custom_ep = "198.51.100.7:51820";
        let custom_conf = format!(
            "[Interface]\nPrivateKey = {custom_priv}\n[Peer]\n# NL#7\nPublicKey = {custom_peer}\nEndpoint = {custom_ep}\n"
        );

        let k_free = b64_key(83);
        let k_free_in = k_free.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (
                    200,
                    json!({"Code": 1000, "UID": "u-c2f", "AccessToken": "a-c2f", "RefreshToken": "r-c2f"})
                        .to_string(),
                )
            } else if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_700_600_000i64, "RefreshTime": 1_700_510_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[(
                        "NL-FREE#1",
                        "NL",
                        "Amsterdam",
                        15,
                        0,
                        1,
                        "203.0.113.10",
                        &k_free_in,
                        1,
                    )]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-custaa"}));
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        let m = h.started().await;

        let (st_imp, _) = h
            .post("/api/m/freevpn/proton/import", &json!({"confs": [custom_conf]}))
            .await;
        assert_eq!(st_imp, 200);
        let (st_cr, _) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": custom_ep,
                    "name": "CustomProton"
                }),
            )
            .await;
        assert_eq!(st_cr, 200);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-custaa",
                "CustomProton",
                &custom_pub,
                &custom_peer,
                custom_ep,
                true,
                1000
            )]),
        );

        let (st_conn, v_conn) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st_conn, 200, "custom->free connect failed: {v_conn}");
        let eps: Vec<&str> = v_conn["servers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["endpoint"].as_str())
            .collect();
        assert!(
            !eps.contains(&custom_ep),
            "сервер своего конфига не должен попадать в список Free: {eps:?}"
        );
        assert_eq!(eps, vec!["203.0.113.10:51820"]);

        let put_req = h
            .fake
            .requests()
            .into_iter()
            .find(|r| r.method == "PUT" && r.path == "/tunnels/t-custaa")
            .expect("PUT /tunnels/t-custaa");
        assert_eq!(
            put_req.body["peer"]["endpoint"], "203.0.113.10:51820",
            "туннель должен уйти на бесплатный сервер, а не остаться на сервере custom"
        );
        assert_eq!(put_req.body["peer"]["publicKey"], k_free);
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2: туннель на старом/чужом ключе при refresh (`TestProtonRefresh_ForeignServerNotAdded`).
    {
        let mut h = H::with_clock("fv-p-item1b", 1_700_000_000).await;
        let mut acct = sample_free_proton(84, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, foreign_key) = keypair_from_secret_bytes([85u8; 32]);
        acct.old_keys = vec![foreign_key.clone()];
        let foreign_ep = "198.51.100.7:51820";
        // Доменная проверка: туннель на `old_keys` распознаётся как `is_proton`, но его сервер
        // с чужого/старого ключа не попадает в `proton_used_servers`.
        let snap_check = SnapshotDir::from_core(
            serde_json::from_value(json!([proton_tunnel_json(
                "t-oldkaa",
                "OldKeyTun",
                &foreign_key,
                &b64_key(86),
                foreign_ep,
                true,
                1000
            )]))
            .unwrap(),
            &ModuleData {
                owned: vec!["t-oldkaa".to_owned()],
                proton: Some(acct.clone()),
                ..ModuleData::default()
            },
        );
        assert!(snap_check.tunnels()[0].is_proton);
        assert!(
            proton_used_servers(snap_check.tunnels(), Some(&acct), &[], &BTreeSet::new()).is_empty(),
            "сервер туннеля на старом ключе не должен переноситься в список Free"
        );
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-oldkaa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-oldkaa",
                "OldKeyTun",
                &foreign_key,
                &b64_key(86),
                foreign_ep,
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        let _ = h.wait_worker_pass(1).await;
        let (st_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_ref, 200, "refresh failed: {v_ref}");
        let eps: Vec<&str> = v_ref["servers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["endpoint"].as_str())
            .collect();
        assert!(
            !eps.contains(&foreign_ep),
            "сервер туннеля на старом/чужом ключе не должен попадать в список Free: {eps:?}"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

// П. 13 (B75), п. 3 (`isProton` без `protonTunnels`, запрет второго туннеля на том же ключе):
// сохранение сервера своего туннеля при выпадении из свежего `/vpn/v1/logicals`, распознавание
// `isProton` по `publicKey`/`oldKeys` даже без `protonTunnels` и `409 key_in_use` на второй туннель.
#[tokio::test]
async fn proton_item13_tunnel_ownership_server_retention_second_tunnel_and_is_proton_without_bindings() {
    // Часть 1: `isProton` без `protonTunnels` (по `publicKey` и `oldKeys` из `GET /tunnels`).
    {
        let h = H::with_clock("fv-p-nobind", 1_700_000_000).await;
        let mut acct = sample_free_proton(20, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([22u8; 32]);
        let cur_pub = acct.public_key.clone();
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([
                proton_tunnel_json(
                    "t-prnbaa",
                    "ForeignCur",
                    &cur_pub,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    false,
                    1000
                ),
                proton_tunnel_json(
                    "t-prnb22",
                    "ForeignOld",
                    &old_pub,
                    &b64_key(2),
                    "203.0.113.20:51820",
                    false,
                    1000
                )
            ]),
        );

        let m = h.started().await;
        let (st, targets) = h.get("/api/m/freevpn/targets").await;
        assert_eq!(st, 200);
        let list = targets["targets"].as_array().unwrap();
        assert_eq!(list.len(), 2);
        for item in list {
            assert_eq!(
                item["isProton"], true,
                "туннель на ключе Proton обязан иметь isProton=true даже без protonTunnels: {item}"
            );
            assert_eq!(item["protected"], true);
        }
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2: сохранение выпавшего сервера + запрет второго туннеля на том же ключе + down removal.
    {
        let mut h = H::with_clock("fv-p-item13", 1_700_000_000).await;
        let initial = sample_free_proton(21, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let pub_key = initial.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(initial),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let refresh_round = Arc::new(AtomicUsize::new(0));
        let round_in = refresh_round.clone();
        let k3 = b64_key(33);
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                let n = round_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (
                        200,
                        sample_logicals_json(&[(
                            "US-FREE#3",
                            "US",
                            "NY",
                            15,
                            0,
                            1,
                            "203.0.113.30",
                            &k3,
                            1,
                        )]),
                    )
                } else {
                    (
                        200,
                        sample_logicals_json(&[
                            ("US-FREE#3", "US", "NY", 15, 0, 1, "203.0.113.30", &k3, 1),
                            ("NL-FREE#1", "NL", "Amsterdam", 99, 0, 0, "203.0.113.10", &k1, 0),
                        ]),
                    )
                }
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });

        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-prtnaa"}));
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        let m = h.started().await;

        let (st_cr, v_cr) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820",
                    "name": "My Proton"
                }),
            )
            .await;
        assert_eq!(st_cr, 200, "create failed: {v_cr}");
        assert_eq!(v_cr["tunnelId"], "t-prtnaa");

        let create_req = h
            .fake
            .requests()
            .into_iter()
            .find(|r| r.method == "POST" && r.path == "/tunnels")
            .expect("POST /tunnels");
        assert_eq!(create_req.body["enabled"], true);
        assert_eq!(create_req.body["interface"]["addresses"], json!(["10.2.0.2/32"]));

        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-prtnaa",
                "My Proton",
                &pub_key,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );

        // П. 3: второй туннель на том же ключе ProtonVPN запрещён (`409 freevpn.key_in_use`).
        let posts_before = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/tunnels")
            .count();
        let (st_dup, v_dup) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.20:51820",
                    "name": "Second Proton"
                }),
            )
            .await;
        assert_eq!(
            (st_dup, v_dup["code"].as_str()),
            (409, Some("freevpn.key_in_use"))
        );
        assert_eq!(v_dup["details"]["tunnels"], json!(["My Proton"]));
        let posts_after = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "POST" && r.path == "/tunnels")
            .count();
        assert_eq!(posts_after, posts_before, "второй POST /tunnels не должен уходить");

        // Refresh #1: сервер 203.0.113.10 выпал из свежего списка, но остаётся в `servers`.
        let (st_r1, v_r1) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_r1, 200, "refresh 1 failed: {v_r1}");
        let eps: Vec<&str> = v_r1["servers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["endpoint"].as_str())
            .collect();
        assert!(eps.contains(&"203.0.113.10:51820"), "свой сервер пропал: {eps:?}");
        assert!(eps.contains(&"203.0.113.30:51820"));

        let (st_del, v_del) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
        assert_eq!((st_del, v_del["code"].as_str()), (409, Some("freevpn.key_in_use")));
        assert_eq!(v_del["details"]["tunnels"], json!(["My Proton"]));

        let (st_sw, v_sw) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-prtnaa",
                    "endpoint": "203.0.113.30:51820"
                }),
            )
            .await;
        assert_eq!(st_sw, 200, "swap failed: {v_sw}");

        // Refresh #2: сервер 203.0.113.10 помечен `down` — в список не возвращается.
        let (st_r2, v_r2) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_r2, 200);
        let eps2: Vec<&str> = v_r2["servers"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|s| s["endpoint"].as_str())
            .collect();
        assert!(
            !eps2.contains(&"203.0.113.10:51820"),
            "снятый сервер не должен оставаться: {eps2:?}"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B76: ядро шлёт `tunnel.changed` на каждую серию провалов проверки. Туннель, который лежит, как лежал, —
// не причина повторить продление, оживший — причина. Мутация: не сравнивать туннель с прежним → красный.
#[tokio::test]
async fn proton_failed_checks_are_not_a_reason() {
    let mut h = H::with_clock("fv-p-checks", 1_700_600_100).await;
    let acct = sample_free_proton(31, 1_700_600_000, 1_700_513_600, 1_700_000_000);
    let (id, server) = ("t-expeaa", &acct.servers[0]);
    let mut tunnel = proton_tunnel_json(
        id,
        "ProtonExp",
        &acct.public_key,
        &server.public_key,
        &server.endpoint,
        true,
        1000,
    );
    h.fake.rule("GET", "/tunnels", 200, json!([tunnel]));
    let data = ModuleData { owned: vec![id.to_owned()], proton: Some(acct), ..ModuleData::default() };
    std::fs::write(h.data(), serde_json::to_vec(&data).unwrap()).unwrap();
    let fs = FetchServer::install(&mut h, |_| (503, json!({"Code": 503, "Error": "offline"}).to_string()));
    let mut ev_rx = h.hits("POST", "/events");
    let m = h.started().await;
    h.wait_worker_pass(1).await;
    assert_eq!(fs.calls().len(), 1);

    for (state, fails, calls) in [("down", 3, 1), ("down", 6, 1), ("down", 9, 1), ("ok", 0, 2)] {
        tunnel["check"]["state"] = json!(state);
        tunnel["check"]["fails"] = json!(fails);
        tunnel["tx"] = json!(fails);
        h.fake.rule("GET", "/tunnels", 200, json!([tunnel]));
        h.fake.emit(CoreEvent::TunnelChanged { id: id.parse().unwrap() });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), calls, "{state} {fails}");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// П. 15 (B76), п. 3 (нет таймерного повтора через advance, `needKey` проверяется после прохода),
// п. 4 (причины повтора — только выбранный маршрут / WAN и туннели ProtonVPN).
#[tokio::test]
async fn proton_item15_expired_key_retry_filters_no_timer_retry_and_need_key_stops_auto() {
    // Часть 1: истёкший ключ, отсутствие таймерного повтора (`tokio::time::advance`), игнор
    // посторонних интерфейсов/туннелей в режиме WAN, повтор по WAN `PPPoE0`.
    {
        let mut h = H::with_clock("fv-p-item15a", 1_700_600_100).await;
        let expired_acct = sample_free_proton(31, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        let pub_key = expired_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-expeaa".to_owned()],
                proton: Some(expired_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([
                proton_tunnel_json(
                    "t-expeaa",
                    "ProtonExp",
                    &pub_key,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    true,
                    1000
                ),
                other_running_tunnel_json("t-other7"),
            ]),
        );

        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if online_in.load(Ordering::SeqCst) == 0 {
                return (503, json!({"Code": 503, "Error": "offline"}).to_string());
            }
            if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 20, 0, 1, "203.0.113.10", &k1, 1)]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let pass_after_fail = h.wait_worker_pass(1).await;
        assert_eq!(fs.calls().len(), 1, "ровно одна попытка автопродления при старте");

        // Истёкший ключ блокирует create и swap без обращений к POST/PUT /tunnels.
        let (st_c, v_c) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820"
                }),
            )
            .await;
        assert_eq!((st_c, v_c["code"].as_str()), (409, Some("freevpn.proton_key_expired")));
        let pass_after_c = h.wait_worker_pass(pass_after_fail + 1).await;
        let (st_s, v_s) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-expeaa",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!((st_s, v_s["code"].as_str()), (409, Some("freevpn.proton_key_expired")));
        assert!(
            h.fake
                .requests()
                .iter()
                .all(|r| !(r.path.starts_with("/tunnels") && (r.method == "POST" || r.method == "PUT"))),
            "с истёкшим ключом ядро не должно получать POST/PUT /tunnels"
        );
        let pass_after_apply = h.wait_worker_pass(pass_after_c + 1).await;
        assert_eq!(fs.calls().len(), 1);

        // П. 3: сдвиг виртуальных часов вперёд (включая 200 мс, 1 с, 300 с) НЕ запускает таймерный повтор!
        tokio::time::pause();
        for step in [
            Duration::from_millis(250),
            Duration::from_secs(5),
            Duration::from_secs(300),
        ] {
            tokio::time::advance(step).await;
        }
        tokio::time::resume();
        let pass_after_adv = h.wait_worker_idle().await;
        assert_eq!(
            pass_after_adv, pass_after_apply,
            "таймерный повтор после отказа запрещён"
        );
        assert_eq!(fs.calls().len(), 1);

        // П. 4: посторонние интерфейсы и чужой туннель НЕ являются причиной повтора.
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "Bridge0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "Wireguard7".to_owned(),
            hook: HookName::IfLayerChanged,
        });
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "WifiMaster0/AccessPoint0".to_owned(),
            hook: HookName::IfCreated,
        });
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other7".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        // Принудительно прокручиваем проход воркера без новой причины: если фильтр сломан
        // и успел увеличить `reason_seq`, лишний запрос к API гарантированно уйдёт здесь.
        let _ = h.nudge_proton_worker().await;
        assert_eq!(
            fs.calls().len(),
            1,
            "посторонние интерфейсы/туннели не должны будить автопродление"
        );

        // Реальный WAN (`PPPoE0`): автопродление повторяется ровно один раз и проходит.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let (_, st2) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st2["proton"]["expired"], false);
        assert_eq!(st2["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert!(st2.get("protonError").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2 (п. 4): при выбранном `config.warpApiRoute` WAN и чужие туннели не будят повтор —
    // будит только интерфейс выбранного маршрута.
    {
        let mut h = H::with_clock("fv-p-item4-route", 1_700_600_100).await;
        let mut data = ModuleData {
            proton: Some(sample_free_proton(
                34,
                1_700_600_000,
                1_700_513_600,
                1_700_000_000,
            )),
            ..ModuleData::default()
        };
        data.config.warp_api_route = Some(FetchRoute {
            ifname: "opkgtun0".to_owned(),
            dns: vec!["1.1.1.1".to_owned()],
        });
        std::fs::write(h.data(), serde_json::to_vec_pretty(&data).unwrap()).unwrap();
        let (_, warp_pub) = keypair_from_secret_bytes([35u8; 32]);
        let mut warp_tun = proton_tunnel_json(
            "t-warpaa",
            "WARP",
            &warp_pub,
            WARP_PEER_PUBLIC_KEY,
            "162.159.192.1:2408",
            true,
            1000,
        );
        warp_tun["link"] = json!({"ndms": "OpkgTun0", "kernel": "opkgtun0"});
        mock_pppoe0_wan(&h);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([warp_tun, other_running_tunnel_json("t-other7")]),
        );

        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if online_in.load(Ordering::SeqCst) == 0 {
                return (503, json!({"Code": 503, "Error": "route down"}).to_string());
            }
            if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 20, 0, 1, "203.0.113.10", &k1, 1)]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(fs.calls().len(), 1);

        // При заданном `warpApiRoute = opkgtun0` события WAN `PPPoE0` и чужого `OpkgTun7` игнорируются.
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "OpkgTun7".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other7".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), 1);

        // Подъём NDMS-интерфейса выбранного маршрута (`OpkgTun0` -> `opkgtun0`) запускает повтор.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "OpkgTun0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 3 (п. 3): мёртвая сессия фиксирует `needKey`; последующее событие WAN дожидается
    // полного завершения прохода `proton_worker` и подтверждает 0 лишних запросов.
    {
        let mut h = H::with_clock("fv-p-item15b", 1_700_600_100).await;
        let dead_acct = sample_free_proton(32, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(dead_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired session"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                (400, json!({"Code": 10013, "Error": "invalid refresh token"}).to_string())
            } else if url.ends_with("/auth/v4/sessions") {
                (503, json!({"Code": 503, "Error": "guest service down"}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_need_key").await;
        let pass_after_stop = h.wait_worker_pass(1).await;
        let calls_after_stop = fs.calls().len();
        assert_eq!(calls_after_stop, 3, "cert(401) -> refresh(400) -> sessions(503)");

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(!disk.proton.unwrap().need_key.is_empty());

        // Даём `IfaceChanged` и `CoreEvent::Connected` и ЖДЁМ полного окончания прохода `proton_worker`.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::Connected {
            core_version: awgm_proto::VERSION.to_owned(),
            instance_id: "fake".to_owned(),
        });
        h.wait_worker_pass(pass_after_stop + 1).await;
        assert_eq!(
            fs.calls().len(),
            calls_after_stop,
            "при установленном needKey повторных запросов к API быть не должно"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 4: код 2500 (`PROTON_CODE_KEY_CONFLICT`) при `POST /proton/refresh` автоматически
    // регистрирует новый ключ и переводит собственный туннель без удаления.
    {
        let mut h = H::with_clock("fv-p-item15c", 1_700_000_000).await;
        let acct = sample_free_proton(33, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-confaa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-confaa",
                "ProtonConf",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let k1 = b64_key(1);
        let cert_hit = Arc::new(AtomicUsize::new(0));
        let cert_hit_in = cert_hit.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                if cert_hit_in.fetch_add(1, Ordering::SeqCst) == 0 {
                    (
                        400,
                        json!({"Code": PROTON_CODE_KEY_CONFLICT, "Error": "key conflict"})
                            .to_string(),
                    )
                } else {
                    (
                        200,
                        json!({"Code": 1000, "ExpirationTime": 1_700_900_000i64, "RefreshTime": 1_700_810_000i64})
                            .to_string(),
                    )
                }
            } else if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-c2500", "AccessToken": "a-c2500", "RefreshToken": "r-c2500"}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        let (st_r, v_r) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st_r, 200, "refresh after code 2500 failed: {v_r}");
        assert_ne!(v_r["publicKey"].as_str().unwrap(), old_pub);
        assert!(v_r.get("oldKeys").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// П. 16 (B77), п. 3 (остановка перевода на чужих туннелях и по `SIGTERM`), п. 5 (пропуск `PUT`
// для туннеля, у которого `publicKey` уже новый).
#[tokio::test]
async fn proton_item16_rotate_key_moves_owned_skips_already_moved_stops_on_foreign_and_stop() {
    // 1. Успешная смена ключа с сохранением выпавшего сервера, `qlen` и `persistentKeepalive`.
    {
        let mut h = H::with_clock("fv-p-item16a", 1_700_000_000).await;
        let acct = sample_free_proton(41, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-moveaa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-moveaa",
                "ProtonMain",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                777
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let k9 = b64_key(9);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u2", "AccessToken": "a2", "RefreshToken": "r2"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_610_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("CH-FREE#9", "CH", "Zurich", 10, 0, 1, "203.0.113.90", &k9, 1)]))
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });

        let m = h.started().await;
        let (st, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st, 200, "rotate key failed: {v}");
        let new_pub = v["publicKey"].as_str().unwrap().to_owned();
        assert_ne!(new_pub, old_pub);
        assert!(v.get("oldKeys").is_none());

        let put_req = h
            .fake
            .requests()
            .into_iter()
            .find(|r| r.method == "PUT" && r.path == "/tunnels/t-moveaa")
            .expect("PUT /tunnels/t-moveaa");
        assert_eq!(put_req.body["peer"]["endpoint"], "203.0.113.10:51820");
        assert_eq!(put_req.body["peer"]["persistentKeepalive"], "25");
        assert_eq!(put_req.body["interface"]["awg"]["qlen"], 777);
        let sent_priv = put_req.body["interface"]["privateKey"].as_str().unwrap();
        assert_eq!(public_key_of(sent_priv).unwrap(), new_pub);

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.as_ref().unwrap().public_key, new_pub);
        assert!(disk.proton.unwrap().old_keys.is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. Частичный сбой перевода (PUT -> 503): чужой `TunnelChanged` игнорируется (п. 4),
    // а `TunnelChanged` самого туннеля ProtonVPN доводит перевод до конца.
    {
        let mut h = H::with_clock("fv-p-item16b", 1_700_000_000).await;
        let acct = sample_free_proton(42, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-partaa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([
                proton_tunnel_json(
                    "t-partaa",
                    "ProtonPart",
                    &old_pub,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    true,
                    1000
                ),
                other_running_tunnel_json("t-other2"),
            ]),
        );
        h.fake.rule(
            "PUT",
            "/tunnels/",
            503,
            json!({"code": "unavailable", "message": "туннель занят"}),
        );

        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u3", "AccessToken": "a3", "RefreshToken": "r3"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_610_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let p0 = h.wait_worker_pass(1).await;
        let (st, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st, 502);
        let _pass_mid = h.wait_worker_pass(p0 + 1).await;

        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_mid["proton"]["oldKeys"], json!([old_pub]));
        assert!(!st_mid["protonMoveError"].as_str().unwrap_or("").is_empty());

        // Ядро готово: 1) немедленное эхо неудавшегося PUT для всё ещё работающего `t-partaa`
        // подавляется (F5); 2) чужой туннель `t-other2` игнорируется (п. 4); 3) остановка
        // `t-partaa` (`state=stopped`) не является причиной (`TestProtonMaintain_StoppedTunnelIsNotAReason`).
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-partaa".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        let (_, st_echo) = h.get("/api/m/freevpn/state").await;
        assert_eq!(
            st_echo["proton"]["oldKeys"],
            json!([old_pub]),
            "эхо неудавшегося PUT для работающего туннеля должно подавляться"
        );

        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other2".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        let (_, st_other) = h.get("/api/m/freevpn/state").await;
        assert_eq!(
            st_other["proton"]["oldKeys"],
            json!([old_pub]),
            "посторонний туннель не должен будить перевод"
        );

        let mut part_stopped = proton_tunnel_json(
            "t-partaa",
            "ProtonPart",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        part_stopped["state"] = json!("stopped");
        h.fake.rule("GET", "/tunnels", 200, json!([part_stopped]));
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-partaa".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        let (_, st_stopped) = h.get("/api/m/freevpn/state").await;
        assert_eq!(
            st_stopped["proton"]["oldKeys"],
            json!([old_pub]),
            "выключенный туннель ProtonVPN не должен будить перевод"
        );

        // Переход `stopped -> running` (`down -> up`) самого туннеля ProtonVPN доводит перевод.
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-partaa",
                "ProtonPart",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-partaa".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;

        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(st_done["proton"].get("oldKeys").is_none());
        assert!(st_done.get("protonMoveError").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3 (п. 5): туннель в ядре УЖЕ имеет новый `publicKey` (не записалась только привязка) ->
    // `move_proton_tunnels` НЕ вызывает `PUT /tunnels/{id}`, только сохраняет привязку и очищает `oldKeys`.
    {
        let h = H::with_clock("fv-p-item5-skipput", 1_700_000_000).await;
        let mut acct = sample_free_proton(44, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let new_pub = acct.public_key.clone();
        let (_, old_pub) = keypair_from_secret_bytes([45u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-alrdaa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        // В ядре уже стоит `new_pub`!
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-alrdaa",
                "AlreadyMoved",
                &new_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;

        assert!(
            h.fake
                .requests()
                .iter()
                .all(|r| !(r.method == "PUT" && r.path.starts_with("/tunnels/"))),
            "для туннеля, у которого publicKey уже новый, PUT /tunnels не должен отправляться"
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.as_ref().unwrap().public_key, new_pub);
        assert!(disk.proton.unwrap().old_keys.is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 4 (п. 3): при `oldKeys` на диске `move_proton_tunnels` останавливается на чужом туннеле
    // и не правит ни один туннель (0 PUT).
    {
        let h = H::with_clock("fv-p-move-foreign", 1_700_000_000).await;
        let mut acct = sample_free_proton(46, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([47u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-ownaaa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([
                proton_tunnel_json(
                    "t-ownaaa",
                    "OwnProton",
                    &old_pub,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    true,
                    1000
                ),
                proton_tunnel_json(
                    "t-frnaaa",
                    "ForeignProton",
                    &old_pub,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    false,
                    1000
                )
            ]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_move_failed").await;

        assert!(
            h.fake
                .requests()
                .iter()
                .all(|r| !(r.method == "PUT" && r.path.starts_with("/tunnels/"))),
            "перевод обязан остановиться на чужом туннеле без PUT"
        );
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["oldKeys"], json!([old_pub]));
        assert!(
            st["protonMoveError"]
                .as_str()
                .unwrap_or("")
                .contains("ForeignProton")
        );
        assert_eq!(st["protonMoveErrorCode"], "freevpn.key_in_use");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 5 (п. 3, `TestStop_StartsNoNewMove`): остановка модуля во время первого `PUT` прерывает
    // перевод до второго туннеля и оставляет `oldKeys` на диске.
    {
        let mut h = H::with_clock("fv-p-move-stop", 1_700_000_000).await;
        let mut acct = sample_free_proton(48, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([49u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-mvaaaa".to_owned(), "t-mv2222".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([
                proton_tunnel_json(
                    "t-mvaaaa",
                    "Move1",
                    &old_pub,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    true,
                    1000
                ),
                proton_tunnel_json(
                    "t-mv2222",
                    "Move2",
                    &old_pub,
                    &b64_key(2),
                    "203.0.113.20:51820",
                    true,
                    1000
                )
            ]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        let mut core = SilentCore::install(&mut h);
        core.hold("PUT /tunnels/t-mvaaaa");

        let m = h.started().await;
        recv_timeout(&mut core.held, "удержание первого PUT /tunnels/t-mvaaaa").await;
        // Останавливаем модуль, ждём подтверждения начала остановки (`stop_tx == true`),
        // затем отпускаем первый PUT: второй PUT начинаться не должен.
        let _ = m.stop.send(());
        h.wait_stopping().await;
        core.release.notify_waiters();
        let code = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, m.task)
            .await
            .expect("таймаут остановки во время move")
            .unwrap();
        assert_eq!(code, exit::OK);

        let puts: Vec<String> = h
            .fake
            .requests()
            .into_iter()
            .filter(|r| r.method == "PUT" && r.path.starts_with("/tunnels/"))
            .map(|r| r.path)
            .collect();
        assert_eq!(
            puts,
            vec!["/tunnels/t-mvaaaa".to_owned()],
            "после остановки второй туннель не должен переводиться"
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.unwrap().old_keys, vec![old_pub]);
    }

    // 6. Чужой туннель на прежнем ключе Proton -> 409 freevpn.key_in_use ДО обращения к API Proton.
    {
        let mut h = H::with_clock("fv-p-item16c", 1_700_000_000).await;
        let acct = sample_free_proton(43, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-fornaa",
                "UserProton",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                false,
                1000
            )]),
        );
        let fs = FetchServer::install(&mut h, |req| {
            panic!("сетевой запрос к Proton не должен уходить при чужом туннеле: {req}")
        });
        let m = h.started().await;
        let (st, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!((st, v["code"].as_str()), (409, Some("freevpn.key_in_use")));
        assert_eq!(v["details"]["tunnels"], json!(["UserProton"]));
        assert!(fs.calls().is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Пп. 6, 7, 8, 17 (B78):
// - сбой `/logicals` после `/certificate` сохраняет токены/срок и будит `proton_worker` для взвода дедлайна (п. 7);
// - `SIGTERM` во время `/auth/v4/refresh` даёт запросу 5 с дойти и записать новый токен (п. 6),
//   а зависший запрос ограничен 5 с (`TestStop_IsBounded`);
// - сбой записи на диск при `/auth/v4/refresh` удерживает новые токены в памяти до следующей записи (п. 6);
// - `proton_worker` ждёт занятый `proton_lock` вместо `try_lock`-пропуска (п. 7);
// - без `pendingProton`: обрыв клиента доводится задачей `spawn_op`, а `SIGTERM` до `/certificate` не портит рабочий аккаунт (п. 8).
#[tokio::test]
async fn proton_item6_item7_item8_stop_grace_token_save_failure_wake_and_lock_wait() {
    // 1 (п. 7 + п. 17): сбой `/logicals` после `/certificate` сохраняет аккаунт и будит воркер,
    // взводя дедлайн `certRefreshUnix` без немедленного повтора.
    {
        let now = 1_700_000_000i64;
        let refresh_at = now + 600;
        let expires_at = now + 86_400;
        let mut h = H::with_clock("fv-p-item7-wake", now).await;
        let fail_logicals = Arc::new(AtomicUsize::new(1));
        let fail_in = fail_logicals.clone();
        let sessions = Arc::new(AtomicUsize::new(0));
        let sessions_in = sessions.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") {
                sessions_in.fetch_add(1, Ordering::SeqCst);
                (200, json!({"Code": 1000, "UID": "u17a", "AccessToken": "a17a", "RefreshToken": "r17a"}).to_string())
            } else if url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u17a", "AccessToken": "a17a", "RefreshToken": "r17a"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": expires_at, "RefreshTime": refresh_at}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                if fail_in.load(Ordering::SeqCst) > 0 {
                    fail_in.fetch_sub(1, Ordering::SeqCst);
                    (502, json!({"Code": 502, "Error": "upstream down"}).to_string())
                } else {
                    (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
                }
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let p0 = h.wait_worker_pass(1).await;
        let (st_c, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st_c, 502);
        // Воркер обязан проснуться после неудавшегося connect, взвести дедлайн и не повторять `/logicals` сразу.
        h.wait_worker_pass(p0 + 1).await;
        assert_eq!(fs.calls().len(), 4, "sessions + credentialless + cert + 1 failed logicals");

        let disk_mid: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let p_mid = disk_mid.proton.expect("аккаунт обязан сохраниться до /logicals");
        assert_eq!(p_mid.secrets.uid, "u17a");
        assert_eq!(p_mid.cert_expires_unix, expires_at);

        // Наступает срок `refresh_at` -> взведённый дедлайн автоматически догружает серверы!
        tokio::time::pause();
        h.set_clock(refresh_at);
        tokio::time::advance(Duration::from_secs(601)).await;
        tokio::time::resume();

        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let disk_done: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_done.proton.unwrap().servers.len(), 1);
        assert_eq!(sessions.load(Ordering::SeqCst), 1);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2 (п. 6, `TestStop_KeepsIssuedTokenAndKey`): `SIGTERM` во время `/auth/v4/refresh` НЕ
    // обрывает запрос сразу — ответ успевает дойти и записать новый токен на диск.
    {
        let mut h = H::with_clock("fv-p-stop-refresh", 1_700_000_000).await;
        let acct = sample_free_proton(52, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                let _ = entered_tx.send(());
                gate_in.wait();
                (
                    200,
                    json!({"Code": 1000, "AccessToken": "at-grace-5s", "RefreshToken": "rt-grace-5s"})
                        .to_string(),
                )
            } else {
                panic!("после остановки повтор /certificate уходить не должен: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let m = h.started().await;
        let sock = h.send_and_hold("/api/m/freevpn/proton/refresh", &json!({})).await;
        recv_timeout(&mut entered_rx, "вход в /auth/v4/refresh").await;
        drop(sock);

        // Останавливаем модуль ПОСРЕДИ `/auth/v4/refresh`, ждём начала остановки и отдаём ответ Proton.
        let _ = m.stop.send(());
        h.wait_stopping().await;
        gate.release();

        let code = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, m.task)
            .await
            .expect("таймаут остановки после /auth/v4/refresh")
            .unwrap();
        assert_eq!(code, exit::OK);

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let p = disk.proton.unwrap();
        assert_eq!(p.secrets.access_token, "at-grace-5s");
        assert_eq!(p.secrets.refresh_token, "rt-grace-5s");
    }

    // 3 (п. 6, `TestStop_IsBounded`): зависший `/auth/v4/refresh` обрывается по истечении 5 с.
    {
        let mut h = H::with_clock("fv-p-stop-bounded", 1_700_000_000).await;
        let acct = sample_free_proton(53, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                let _ = entered_tx.send(());
                gate_in.wait();
                (200, json!({"Code": 1000, "AccessToken": "late", "RefreshToken": "late"}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let m = h.started().await;
        let sock = h.send_and_hold("/api/m/freevpn/proton/refresh", &json!({})).await;
        recv_timeout(&mut entered_rx, "вход в зависший /auth/v4/refresh").await;
        drop(sock);

        let _ = m.stop.send(());
        h.wait_stopping().await;
        // Не раньше: пока тест ждёт сокет, стоячие часы tokio сами перескочили бы на срок 4 с.
        tokio::time::pause();
        // На 2-й секунде 4-секундный grace ещё не истёк — модуль ещё ждёт `/auth/v4/refresh`.
        tokio::time::advance(Duration::from_secs(2)).await;
        tokio::task::yield_now().await;
        assert!(
            !m.task.is_finished(),
            "остановка не должна обрывать /auth/v4/refresh раньше 4 с"
        );
        // Пересекаем 4-секундный порог — запрос должен оборваться и модуль выйти сразу.
        tokio::time::advance(Duration::from_secs(3)).await;
        tokio::time::resume();

        let code = tokio::time::timeout(Duration::from_secs(2), m.task)
            .await
            .expect("остановка при зависшем /auth/v4/refresh должна уложиться в срок 4 с")
            .unwrap();
        assert_eq!(code, exit::OK);
        gate.release();
    }

    // 4 (п. 6, `TestProtonRefresh_TokenSurvivesSaveFailure`): сбой записи на диск после
    // `/auth/v4/refresh` не глотается (500), но новые токены остаются в памяти и попадают на диск
    // со следующей удачной записью (`POST /config`).
    {
        let mut h = H::with_clock("fv-p-tok-mem", 1_700_000_000).await;
        let acct = sample_free_proton(55, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                (
                    200,
                    json!({"Code": 1000, "AccessToken": "at-mem-ok", "RefreshToken": "rt-mem-ok"})
                        .to_string(),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        // Ломаем атомарную запись `freevpn.json.part`: непустой каталог не даст `remove_file`/open.
        let part_dir = h.d.join("data/freevpn.json.part");
        std::fs::create_dir_all(part_dir.join("block")).unwrap();

        let (st_fail, v_fail) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(
            (st_fail, v_fail["code"].as_str()),
            (500, Some("freevpn.storage_error")),
            "ошибка записи на диск не должна проглатываться: {v_fail}"
        );

        // Чиним диск и сохраняем любую другую настройку (`POST /config`).
        std::fs::remove_dir_all(&part_dir).unwrap();
        let (st_cfg, _) = h
            .post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"}))
            .await;
        assert_eq!(st_cfg, 200);

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let p = disk.proton.unwrap();
        assert_eq!(
            p.secrets.access_token, "at-mem-ok",
            "новый access_token обязан выжить в памяти и записаться при следующем сохранении"
        );
        assert_eq!(
            p.secrets.refresh_token, "rt-mem-ok",
            "новый refresh_token обязан выжить в памяти и записаться при следующем сохранении"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // 5 (п. 7): занятый `proton_lock` не приводит к пропуску прохода `proton_worker` (`try_lock` убран):
    // задача дожидается освобождения замка и выполняет перевод `oldKeys`.
    {
        let mut h = H::with_clock("fv-p-lock-wait", 1_700_000_000).await;
        let acct = sample_free_proton(56, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let cert_n = Arc::new(AtomicUsize::new(0));
        let cert_n_in = cert_n.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                let n = cert_n_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let _ = entered_tx.send(());
                    gate_in.wait();
                    // Первый ручной refresh отдаёт просроченный RefreshTime (в прошлом после сдвига часов).
                    (
                        200,
                        json!({"Code": 1000, "ExpirationTime": 1_700_600_000i64, "RefreshTime": 1_700_500_000i64})
                            .to_string(),
                    )
                } else {
                    (
                        200,
                        json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64})
                            .to_string(),
                    )
                }
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let p0 = h.wait_worker_pass(1).await;

        // Занимаем `proton_lock` ручным refresh.
        let sock = h.send_and_hold("/api/m/freevpn/proton/refresh", &json!({})).await;
        recv_timeout(&mut entered_rx, "удержание proton_lock в refresh").await;

        // Пока замок занят, сдвигаем часы за `cert_refresh_unix` и даём событие WAN.
        // Воркер входит в проход и ЖДЁТ замок (не пропускает проход через `try_lock`).
        h.set_clock(1_700_550_000);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        let pass_while_locked = h.wait_worker_busy().await;
        assert_eq!(
            pass_while_locked, p0,
            "при занятом proton_lock воркер обязан ждать замок, а не пропускать проход"
        );

        // Освобождаем замок: воркер дожидается `proton_lock` и выполняет автопродление.
        gate.release();
        drop(sock);

        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert_eq!(cert_n.load(Ordering::SeqCst), 2);
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 6 (п. 8 + п. 17 + паникоустойчивый `GateGuard`):
    // - обрыв HTTP-клиента во время `/certificate` всё равно доводит запись до `proton` (`spawn_op`);
    // - `SIGTERM` во время `/certificate` оставляет прежний рабочий аккаунт нетронутым без `pendingProton`.
    {
        let mut h = H::with_clock("fv-p-item8-disc", 1_700_000_000).await;
        let (cert_tx, mut cert_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-disc", "AccessToken": "a-disc", "RefreshToken": "r-disc"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                let _ = cert_tx.send(());
                gate_in.wait();
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_777_000i64, "RefreshTime": 1_700_700_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let sock = h.send_and_hold("/api/m/freevpn/proton/connect", &json!({})).await;
        recv_timeout(&mut cert_rx, "вход в /vpn/v1/certificate").await;
        drop(sock);

        gate.release();
        wait_event_reason(&mut ev_rx, "proton_connected").await;
        let disk_done: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_done.proton.as_ref().unwrap().secrets.uid, "u-disc");
        assert_eq!(disk_done.proton.as_ref().unwrap().cert_expires_unix, 1_700_777_000i64);
        assert_eq!(m.stop().await, exit::OK);
    }

    {
        let mut h = H::with_clock("fv-p-item8-stop", 1_700_000_000).await;
        let working = sample_free_proton(54, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let working_pub = working.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(working),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let (cert_tx, mut cert_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-aborted", "AccessToken": "a-aborted", "RefreshToken": "r-aborted"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                let _ = cert_tx.send(());
                gate_in.wait();
                (200, json!({"Code": 1000}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let m = h.started().await;
        let sock = h.send_and_hold("/api/m/freevpn/proton/connect", &json!({})).await;
        recv_timeout(&mut cert_rx, "пауза на /certificate перед SIGTERM").await;
        drop(sock);
        assert_eq!(m.stop().await, exit::OK);
        gate.release();

        let raw_json = std::fs::read_to_string(h.data()).unwrap();
        assert!(!raw_json.contains("pendingProton"), "pendingProton не должно существовать");
        let disk_after_stop: ModuleData = serde_json::from_str(&raw_json).unwrap();
        assert_eq!(
            disk_after_stop.proton.as_ref().unwrap().public_key,
            working_pub,
            "рабочий аккаунт не должен быть затёрт до успеха /certificate"
        );
    }
}

// B73, B77 и изоляция WARP ↔ Proton: импорт `.conf` без сессии (`proton_no_session` на refresh),
// удаление только при свободном ключе, запрет cross-provider swap и конфликта ключа с WARP.
#[tokio::test]
async fn proton_b55_b59_import_custom_no_session_delete_and_warp_isolation() {
    let h = H::with_clock("fv-p-iso", 1_700_000_000).await;
    let (warp_priv, warp_pub) = keypair_from_secret_bytes([61u8; 32]);
    let warp_acct = WarpAccount {
        id: "warp-iso".to_owned(),
        token: "tok-iso".to_owned(),
        private_key: warp_priv.clone(),
        public_key: warp_pub.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        address_v6: String::new(),
        client_id: "AQID".to_owned(),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token: true,
        imported: false,
        license: String::new(),
        created_at_unix: 100,
        token_origin: TokenOrigin::Official,
    };
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(warp_acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    let m = h.started().await;

    // Конфликт ключа с WARP при импорте Proton -> 409 freevpn.key_in_use.
    let peer_k = b64_key(71);
    let clash_conf = format!(
        "[Interface]\nPrivateKey = {warp_priv}\n[Peer]\n# NL-FREE#1\nPublicKey = {peer_k}\nEndpoint = 203.0.113.10:51820\n"
    );
    let (st_cl, v_cl) = h
        .post("/api/m/freevpn/proton/import", &json!({"confs": [clash_conf]}))
        .await;
    assert_eq!((st_cl, v_cl["code"].as_str()), (409, Some("freevpn.key_in_use")));

    // Нормальный импорт своего `.conf` -> source="custom", hasSession=false.
    let (custom_priv, custom_pub) = keypair_from_secret_bytes([62u8; 32]);
    let ok_conf = format!(
        "[Interface]\nPrivateKey = {custom_priv}\n[Peer]\n# CH-FREE#7\nPublicKey = {peer_k}\nEndpoint = 203.0.113.70:51820\n"
    );
    let (st_im, v_im) = h
        .post("/api/m/freevpn/proton/import", &json!({"confs": [ok_conf]}))
        .await;
    assert_eq!(st_im, 200, "import failed: {v_im}");
    assert_eq!(v_im["source"], "custom");
    assert_eq!(v_im["hasSession"], false);
    assert_eq!(v_im["publicKey"], custom_pub);

    // Refresh на импортированном аккаунте без сессии -> 409 freevpn.proton_no_session.
    let (st_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(
        (st_ref, v_ref["code"].as_str()),
        (409, Some("freevpn.proton_no_session"))
    );

    // Cross-provider: Proton-туннель нельзя сменить с provider="warp".
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-prtn62"}));
    let (st_cr, _) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "proton",
                "action": "create",
                "mode": "kernel",
                "endpoint": "203.0.113.70:51820"
            }),
        )
        .await;
    assert_eq!(st_cr, 200);
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([proton_tunnel_json(
            "t-prtn62",
            "ProtonVPN",
            &custom_pub,
            &peer_k,
            "203.0.113.70:51820",
            true,
            1000
        )]),
    );
    let (st_cross, v_cross) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "warp",
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-prtn62",
                "endpoint": "162.159.192.1:2408"
            }),
        )
        .await;
    assert_eq!((st_cross, v_cross["code"].as_str()), (403, Some("freevpn.not_owned")));

    // Удаление туннеля освобождает ключ и очищает `proton_tunnels`, после чего `proton/delete` проходит.
    let mut ev_rx = h.hits("POST", "/events");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-prtn62".parse::<TunnelId>().unwrap(),
    });
    wait_event_reason(&mut ev_rx, "tunnel_deleted").await;

    let (st_del, v_del) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
    assert_eq!(st_del, 200, "delete failed: {v_del}");
    assert_eq!(v_del["deleted"], true);

    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(disk.proton.is_none());
    assert_eq!(m.stop().await, exit::OK);
}

// П. 15 (B76): одноразовый дедлайн `certRefreshUnix` срабатывает ровно один раз, а устаревший на
// 48 ч список серверов НЕ вызывает TTL-обновление до наступления дедлайна.
#[tokio::test]
async fn proton_item15_one_shot_deadline_fires_once_and_no_24h_server_ttl() {
    let now = 1_700_000_000i64;
    let refresh_at = now + 600;
    let expires_at = now + 86_400;
    let mut h = H::with_clock("fv-p-deadline", now).await;
    let acct = sample_free_proton(71, expires_at, refresh_at, now - 48 * 3600);
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            proton: Some(acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();

    let cert_calls = Arc::new(AtomicUsize::new(0));
    let cert_calls_in = cert_calls.clone();
    let k1 = b64_key(1);
    let fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/vpn/v1/certificate") {
            cert_calls_in.fetch_add(1, Ordering::SeqCst);
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            assert_eq!(body["Mode"], "persistent");
            assert_eq!(body["Duration"], PROTON_CERT_DURATION);
            assert_eq!(body["Renew"], true);
            (
                200,
                json!({
                    "Code": 1000,
                    "ExpirationTime": expires_at + 7 * 86_400,
                    "RefreshTime": expires_at + 6 * 86_400
                })
                .to_string(),
            )
        } else if url.contains("/vpn/v1/logicals") {
            (
                200,
                sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 12, 0, 1, "203.0.113.10", &k1, 1)]),
            )
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });

    let mut ev_rx = h.hits("POST", "/events");
    let m = h.started().await;
    wait_event_reason(&mut ev_rx, "ready").await;
    let p1 = h.wait_worker_pass(1).await;

    // Даже при `IfaceChanged` и `Connected` до `certRefreshUnix` 48-часовой список серверов не запускает обновление.
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "PPPoE0".to_owned(),
        hook: HookName::IfIpChanged,
    });
    h.fake.emit(CoreEvent::Connected {
        core_version: awgm_proto::VERSION.to_owned(),
        instance_id: "fake".to_owned(),
    });
    h.wait_worker_pass(p1 + 1).await;
    let (_, st_before) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_before["proton"]["expired"], false);
    assert!(
        fs.calls().is_empty(),
        "до certRefreshUnix и без TTL-кэша сетевых запросов быть не должно: {:?}",
        fs.calls()
    );

    // Сдвигаем управляемые часы и виртуальный таймер к дедлайну (без sleep).
    tokio::time::pause();
    h.set_clock(refresh_at);
    tokio::time::advance(Duration::from_secs(601)).await;
    tokio::time::resume();

    wait_event_reason(&mut ev_rx, "proton_refreshed").await;
    assert_eq!(cert_calls.load(Ordering::SeqCst), 1);

    let (_, st_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_after["proton"]["certExpiresUnix"], expires_at + 7 * 86_400);
    assert_eq!(st_after["proton"]["certRefreshUnix"], expires_at + 6 * 86_400);
    assert_eq!(m.stop().await, exit::OK);
}

// B76 + п. 3: защита от бесконечных продлений, когда сервер вернул `RefreshTime <= now` или при
// спешащих часах роутера (`PROTON_CLOCK_HINT`), проверяемая ПОСЛЕ повторного прохода `proton_worker`
// и сдвига виртуального времени `tokio::time::advance`.
#[tokio::test]
async fn proton_b58_no_repeat_loop_when_refresh_time_not_in_future_and_clock_ahead() {
    // Граничные случаи `apply_cert_times` и `is_expired`.
    {
        let mut a = sample_free_proton(72, 0, 0, 1000);
        apply_cert_times(&mut a, 0, 0, 10_000);
        assert_eq!(a.cert_expires_unix, 10_000 + 7 * 86_400);
        assert_eq!(a.cert_refresh_unix, a.cert_expires_unix - 86_400);
        assert!(!a.is_expired(a.cert_expires_unix - 1));
        assert!(a.is_expired(a.cert_expires_unix));

        apply_cert_times(&mut a, 500_000, 600_000, 10_000);
        assert_eq!(a.cert_expires_unix, 500_000);
        assert_eq!(a.cert_refresh_unix, 500_000 - 86_400);

        apply_cert_times(&mut a, 500_000, 500_000, 10_000);
        assert_eq!(a.cert_refresh_unix, 500_000);

        a.source = ProtonSource::Custom;
        assert!(!a.is_expired(999_999));
    }

    // Часть A: сервер возвращает `RefreshTime <= now`, `ExpirationTime > now` — ровно 1 продление
    // даже после повторного пробуждения воркера (без новой причины) и сдвига виртуальных часов.
    {
        let now = 1_700_600_000i64;
        let mut h = H::with_clock("fv-p-noloop-a", now).await;
        let acct = sample_free_proton(73, now + 10_000, now - 100, now);
        let pub_key = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-noloop".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-noloop",
                "NoLoopA",
                &pub_key,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let cert_calls_in = cert_calls.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_calls_in.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    json!({
                        "Code": 1000,
                        "ExpirationTime": now + 3_600,
                        "RefreshTime": now - 10
                    })
                    .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let p1 = h.wait_worker_pass(1).await;

        // 1) Сдвигаем виртуальное время (ловит цикл на 0-дедлайне/таймере).
        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::time::resume();
        let p_after_adv = h.wait_worker_idle().await;
        assert_eq!(p_after_adv, p1);

        // 2) Будим воркер без новой причины (`delete` -> 409 будит `proton_rt.wake()`):
        // если пост-состояние `why_after` сломано, второй проход пошлёт 2-й `/certificate`.
        let (st_del, _) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
        assert_eq!(st_del, 409);
        h.wait_worker_pass(p1 + 1).await;

        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["expired"], false);
        assert_eq!(st["proton"]["certExpiresUnix"], now + 3_600);
        assert_eq!(st["proton"]["certRefreshUnix"], now - 10);
        assert!(st.get("protonError").is_none());
        assert_eq!(
            cert_calls.load(Ordering::SeqCst),
            1,
            "при RefreshTime <= now повторного продления без новой причины быть не должно"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть B: часы роутера спешат (`ExpirationTime <= now` после продления) — ровно 1 продление
    // + подсказка о времени роутера, которая пропадает после исправления часов.
    {
        let now = 1_705_000_000i64;
        let mut h = H::with_clock("fv-p-noloop-b", now).await;
        let acct = sample_free_proton(74, now - 1000, now - 2000, now);
        let pub_key = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-noloop".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-noloop",
                "NoLoopB",
                &pub_key,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let cert_calls_in = cert_calls.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_calls_in.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    json!({
                        "Code": 1000,
                        "ExpirationTime": now - 500,
                        "RefreshTime": now - 1500
                    })
                    .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_clock_skew").await;
        let p1 = h.wait_worker_pass(1).await;

        tokio::time::pause();
        tokio::time::advance(Duration::from_secs(60)).await;
        tokio::time::resume();
        assert_eq!(h.wait_worker_idle().await, p1);

        let (st_del, _) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
        assert_eq!(st_del, 409);
        h.wait_worker_pass(p1 + 1).await;

        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["expired"], true);
        assert!(
            st["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("проверьте время роутера")
        );
        assert_eq!(st["protonErrorCode"], PROTON_ERR_CLOCK_SKEW);
        assert_eq!(
            cert_calls.load(Ordering::SeqCst),
            1,
            "при спешащих часах роутера повторного продления быть не должно"
        );

        // Время роутера исправлено -> подсказка и код пропадают в `/state`.
        h.set_clock(now - 2_000);
        let (_, st_fixed) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_fixed["proton"]["expired"], false);
        assert!(st_fixed.get("protonError").is_none());
        assert!(st_fixed.get("protonErrorCode").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B71, B74, B76: классификация статусов `/auth/v4/refresh` (403/429/500 не убивают сессию и не
// заменяют ключ), строгий успех `HTTP 200 && Code == 1000` и видимость `needKey` в `protonError`
// сразу после перезапуска модуля.
#[tokio::test]
async fn proton_b56_refresh_status_classification_and_strict_code_1000() {
    for refresh_status in [403u16, 429u16, 500u16] {
        let mut h = H::with_clock(&format!("fv-p-cls-{refresh_status}"), 1_700_000_000).await;
        let acct = sample_free_proton(75, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let orig_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (401, json!({"Code": 401, "Error": "expired token"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                (
                    refresh_status,
                    json!({"Code": refresh_status, "Error": "temporary"}).to_string(),
                )
            } else {
                panic!("статус {refresh_status} не должен заводить новую сессию: {req}");
            }
        });

        let m = h.started().await;
        let (st_r, _) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        let want_http = if refresh_status == 429 { 429 } else { 502 };
        assert_eq!(st_r, want_http);
        assert_eq!(fs.calls().len(), 2);

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.unwrap().public_key, orig_pub);
        assert_eq!(m.stop().await, exit::OK);
    }

    // Код 1001 при HTTP 200 отклоняется, а сохранённый `needKey` виден в `GET /state.protonError`.
    let mut h = H::with_clock("fv-p-code1000", 1_700_000_000).await;
    let mut acct = sample_free_proton(76, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    acct.need_key = "требуется смена ключа".to_owned();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            proton: Some(acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    let _fs = FetchServer::install(&mut h, |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/vpn/v1/certificate") {
            (200, json!({"Code": 1001, "Error": "multi"}).to_string())
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });

    let m = h.started().await;
    let (_, st_init) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_init["protonError"], "требуется смена ключа");
    assert_eq!(st_init["protonErrorCode"], PROTON_ERR_NEED_KEY);

    let (st_ref, _) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(st_ref, 502);
    assert_eq!(m.stop().await, exit::OK);
}

// П. 16 (B77): при смене ключа, если прежний сервер туннеля отмечен Proton как `down`,
// перевод детерминированно выбирает лучший доступный сервер из нового списка, сохраняя
// посторонние поля туннеля (`qlen`, `persistentKeepalive`), и `delete` очищает `protonTunnels`.
#[tokio::test]
async fn proton_item16_down_server_fallback_and_delete_clears_bindings() {
    let mut h = H::with_clock("fv-p-downfb", 1_700_000_000).await;
    let acct = sample_free_proton(77, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    let old_pub = acct.public_key.clone();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            owned: vec!["t-downaa".to_owned()],
            proton: Some(acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([proton_tunnel_json(
            "t-downaa",
            "ProtonDown",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            888
        )]),
    );
    h.fake.rule("PUT", "/tunnels/", 204, json!(null));

    let k1 = b64_key(1);
    let k8 = b64_key(8);
    let k8_in = k8.clone();
    let _fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
            (200, json!({"Code": 1000, "UID": "u-df", "AccessToken": "a-df", "RefreshToken": "r-df"}).to_string())
        } else if url.ends_with("/vpn/v1/certificate") {
            (200, json!({"Code": 1000, "ExpirationTime": 1_700_800_000i64, "RefreshTime": 1_700_710_000i64}).to_string())
        } else if url.contains("/vpn/v1/logicals") {
            (
                200,
                sample_logicals_json(&[
                    ("NL-FREE#1", "NL", "Amsterdam", 99, 0, 0, "203.0.113.10", &k1, 0),
                    ("SE-FREE#8", "SE", "Stockholm", 12, 0, 1, "203.0.113.80", &k8_in, 1),
                ]),
            )
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });

    let m = h.started().await;
    let (st, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
    assert_eq!(st, 200, "rotate with down server failed: {v}");
    let new_pub = v["publicKey"].as_str().unwrap().to_owned();
    assert_ne!(new_pub, old_pub);

    let put_req = h
        .fake
        .requests()
        .into_iter()
        .find(|r| r.method == "PUT" && r.path == "/tunnels/t-downaa")
        .expect("PUT /tunnels/t-downaa");
    assert_eq!(put_req.body["peer"]["endpoint"], "203.0.113.80:51820");
    assert_eq!(put_req.body["peer"]["publicKey"], k8);
    assert_eq!(put_req.body["peer"]["persistentKeepalive"], "25");
    assert_eq!(put_req.body["interface"]["awg"]["qlen"], 888);
    assert_eq!(
        public_key_of(put_req.body["interface"]["privateKey"].as_str().unwrap()).unwrap(),
        new_pub
    );

    // Освобождаем туннель и удаляем аккаунт: `proton_tunnels` очищается.
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let (st_del, _) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
    assert_eq!(st_del, 200);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(disk.proton.is_none());
    assert_eq!(m.stop().await, exit::OK);
}

fn sample_warp_account(seed: u8) -> WarpAccount {
    let (warp_priv, warp_pub) = keypair_from_secret_bytes([seed; 32]);
    WarpAccount {
        id: format!("warp-{seed}"),
        token: format!("tok-{seed}"),
        private_key: warp_priv,
        public_key: warp_pub,
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        address_v6: String::new(),
        client_id: "AQID".to_owned(),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token: true,
        imported: false,
        license: String::new(),
        created_at_unix: 100,
        token_origin: TokenOrigin::Official,
    }
}

// Взаимодействие #1491 и #1492:
// 1. Сканер, `find-junk` и WARP `/apply` не берут туннель ProtonVPN как цель или маршрут по умолчанию,
//    не прерывают его в `may_interrupt_owners`, а чужой туннель ProtonVPN защищён и скрыт из `routes`.
// 2. Продление ProtonVPN и регистрация `scanAccount` при подготовке скана делят единую очередь
//    `awgm-fetch` без дедлока и с `max_in_flight == 1`; ожидающий в очереди запрос отменяется
//    при остановке модуля сразу, не дожидаясь 5 с grace активного `/auth/v4/refresh`.
#[tokio::test]
async fn proton_scanner_interaction_target_isolation_and_shared_fetch_queue() {
    use awgm_mod_freevpn::fetch::{FetchClient, FetchError, FetchRequest};
    use awgm_mod_freevpn::scanner::resolve_scan_route;
    use awgm_mod_freevpn::warp::{TunnelRef, may_interrupt_owners};
    use awgm_proto::tunnel::TunnelState;
    use tokio::sync::watch;

    // 1. Проверка целевой изоляции ProtonVPN от сканера, `find-junk` и WARP swap.
    {
        let h = H::with_clock("fv-p-scan-iso", 1_700_000_000).await;
        let p_acct = sample_free_proton(81, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let p_pub = p_acct.public_key.clone();
        let w_acct = sample_warp_account(82);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(w_acct),
                owned: vec!["t-prtgta".to_owned()],
                proton: Some(p_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let mut own_proton = proton_tunnel_json(
            "t-prtgta",
            "OwnProtonDefault",
            &p_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        own_proton["defaultRoute"] = json!(true);
        own_proton["link"] = json!({"ndms": "Wireguard0", "kernel": "awg-proton0"});

        let mut foreign_proton = proton_tunnel_json(
            "t-prfrna",
            "ForeignProton",
            &p_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            false,
            1000,
        );
        foreign_proton["link"] = json!({"ndms": "Wireguard1", "kernel": "awg-proton1"});

        h.fake
            .rule("GET", "/tunnels", 200, json!([own_proton, foreign_proton]));
        h.fake.rule(
            "GET",
            "/ndms/interfaces",
            200,
            json!([
                {
                    "id": "GigabitEthernet0/Vlan2",
                    "type": "Vlan",
                    "description": "ISP VLAN",
                    "kernel": "eth3",
                    "state": "up",
                    "conf": "running",
                    "linkUp": true,
                    "address": "198.51.100.2"
                },
                {
                    "id": "Wireguard0",
                    "type": "Wireguard",
                    "description": "OwnProtonDefault",
                    "kernel": "awg-proton0",
                    "state": "up",
                    "conf": "running",
                    "linkUp": true,
                    "address": "10.2.0.2"
                }
            ]),
        );
        h.fake.rule(
            "GET",
            "/ndms/rci/show/ip/route",
            200,
            json!([{"destination": "0.0.0.0/0", "interface": "GigabitEthernet0/Vlan2"}]),
        );

        let params_log = h.d.join("warpscout-params.jsonl");
        h.install_fake_warpscout(&format!(
            "#!/bin/sh\n\
             IFS= read -r line\n\
             printf '%s\\n' \"$line\" >> '{}'\n\
             printf '{{\"type\":\"start\",\"total\":100}}\\n'\n\
             printf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.1:2408\",\"handshake_ms\":12,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\n\
             printf '{{\"type\":\"done\",\"scanned\":100,\"hits\":1,\"elapsed_ms\":10}}\\n'\n",
            params_log.display()
        ));

        // Доменный инвариант: `may_interrupt_owners` и `resolve_scan_route` не берут ProtonVPN.
        let owned_proton_ref = TunnelRef {
            mode: TargetMode::Kernel,
            id: "t-prtgta".to_owned(),
            name: "OwnProtonDefault".to_owned(),
            iface: "awg-proton0".to_owned(),
            endpoint: "203.0.113.10:51820".to_owned(),
            colo: String::new(),
            address_v4: "10.2.0.2".to_owned(),
            local_public_key: p_pub.clone(),
            peer_public_key: b64_key(1),
            is_warp: false,
            is_proton: true,
            owned: true,
            running: true,
            state: TunnelState::Running,
            reason: None,
            stale: false,
            default_route: true,
            protected: false,
            protect_reason: String::new(),
        };
        assert!(
            !may_interrupt_owners(std::slice::from_ref(&owned_proton_ref)),
            "собственный туннель ProtonVPN не должен прерываться фолбэком сканера"
        );
        let route = resolve_scan_route("", "", &[owned_proton_ref], "eth3").unwrap();
        assert_eq!(route.ifname, "eth3");
        assert!(route.outer_tunnel.is_none());

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;

        // `GET /targets`: оба ProtonVPN имеют `isProton=true, isWarp=false`, чужой защищён и скрыт из `routes`.
        let (st_t, targets) = h.get("/api/m/freevpn/targets").await;
        assert_eq!(st_t, 200);
        let t_own = targets["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "t-prtgta")
            .unwrap();
        assert_eq!(t_own["isProton"], true);
        assert_eq!(t_own["isWarp"], false);
        assert_eq!(t_own["protected"], false);
        let t_frn = targets["targets"]
            .as_array()
            .unwrap()
            .iter()
            .find(|t| t["id"] == "t-prfrna")
            .unwrap();
        assert_eq!(t_frn["isProton"], true);
        assert_eq!(t_frn["protected"], true);
        assert!(
            targets["routes"]
                .as_array()
                .unwrap()
                .iter()
                .all(|r| r["name"] != "awg-proton1"),
            "чужой защищённый туннель ProtonVPN не должен попадать в routes"
        );

        // WARP `/apply` (`action=swap`) обязан отклонить собственный туннель ProtonVPN кодом 403.
        let (st_swap, v_swap) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-prtgta",
                    "endpoint": "162.159.192.1:2408"
                }),
            )
            .await;
        assert_eq!(
            (st_swap, v_swap["code"].as_str()),
            (403, Some("freevpn.not_owned"))
        );

        // Ручной скан и `find-junk` + `find-junk/apply` идут через WAN `eth3` и не правят ProtonVPN.
        let (st_sc, _) = h.post("/api/m/freevpn/scan/start", &json!({})).await;
        assert_eq!(st_sc, 200);
        wait_event_reason(&mut ev_rx, "scan_finished").await;

        let (st_fj, v_fj) = h
            .post(
                "/api/m/freevpn/find-junk/start",
                &json!({"maxAttempts": 1, "perSubnet": 1}),
            )
            .await;
        assert_eq!(st_fj, 200);
        let fj_run_id = v_fj["runId"].as_u64().unwrap();
        wait_event_reason(&mut ev_rx, "find_junk_finished").await;

        let (st_ap, _) = h
            .post("/api/m/freevpn/find-junk/apply", &json!({"runId": fj_run_id}))
            .await;
        assert_eq!(st_ap, 200);

        let lines: Vec<Value> = std::fs::read_to_string(&params_log)
            .unwrap()
            .lines()
            .map(|l| serde_json::from_str(l).unwrap())
            .collect();
        assert_eq!(lines.len(), 2);
        for p in &lines {
            assert_eq!(
                p["ifname"], "eth3",
                "сканер и find-junk не должны брать ProtonVPN с defaultRoute вместо WAN"
            );
        }
        assert!(
            h.fake
                .requests()
                .iter()
                .all(|r| !(r.method == "PUT" && r.path.starts_with("/tunnels/"))),
            "сканер и find-junk не должны править туннель ProtonVPN"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. Общая очередь `awgm-fetch`: продление ProtonVPN и регистрация `scanAccount` при подготовке
    //    скана выполняются строго последовательно (`max_in_flight == 1`), без взаимной блокировки.
    {
        let now = 1_700_000_000i64;
        let mut h = H::with_clock("fv-p-scan-queue", now).await;
        let p_acct = sample_free_proton(83, now + 3600, now - 60, now - 100);
        let w_acct = sample_warp_account(84);
        let w_pub = w_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(w_acct),
                owned: vec!["t-warp74".to_owned()],
                proton: Some(p_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let mut warp_tun = proton_tunnel_json(
            "t-warp74",
            "WARP",
            &w_pub,
            WARP_PEER_PUBLIC_KEY,
            "162.159.192.1:2408",
            true,
            1000,
        );
        warp_tun["interface"]["addresses"] = json!(["172.16.0.2/32"]);
        h.fake.rule("GET", "/tunnels", 200, json!([warp_tun]));
        h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
        h.fake.rule("GET", "/ndms/rci/show/ip/route", 200, json!([]));

        h.install_fake_warpscout(
            "#!/bin/sh\n\
             IFS= read -r _\n\
             printf '{\"type\":\"start\",\"total\":1}\\n'\n\
             printf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.1:2408\",\"handshake_ms\":10,\"ping_ms\":15,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\n\
             printf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":5}\\n'\n",
        );

        let cert_gate = Gate::new();
        let cert_gate_in = cert_gate.clone();
        let (cert_tx, mut cert_rx) = mpsc::unbounded_channel::<()>();
        let in_flight = Arc::new(AtomicUsize::new(0));
        let max_in_flight = Arc::new(AtomicUsize::new(0));
        let in_f = in_flight.clone();
        let max_f = max_in_flight.clone();
        let k1 = b64_key(1);

        let fs = FetchServer::install(&mut h, move |req| {
            let cur = in_f.fetch_add(1, Ordering::SeqCst) + 1;
            max_f.fetch_max(cur, Ordering::SeqCst);
            let url = req["url"].as_str().unwrap_or("");
            let res = if url.ends_with("/vpn/v1/certificate") {
                let _ = cert_tx.send(());
                cert_gate_in.wait();
                (
                    200,
                    json!({
                        "Code": 1000,
                        "ExpirationTime": now + 86_400,
                        "RefreshTime": now + 43_200
                    })
                    .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[(
                        "NL-FREE#1",
                        "NL",
                        "Amsterdam",
                        10,
                        0,
                        1,
                        "203.0.113.10",
                        &k1,
                        1,
                    )]),
                )
            } else if url.ends_with("/reg") {
                (
                    200,
                    json!({
                        "id": "scan-slot-84",
                        "token": "tok-scan-84",
                        "warp_enabled": true,
                        "account": {"account_type": "free", "warp_plus": false, "license": ""},
                        "config": {
                            "client_id": "AQID",
                            "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
                            "interface": {"addresses": {"v4": "172.16.0.2"}}
                        }
                    })
                    .to_string(),
                )
            } else {
                panic!("неожиданный вызов awgm-fetch: {req}");
            };
            in_f.fetch_sub(1, Ordering::SeqCst);
            res
        });
        let _gate_guard = cert_gate.guard();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        recv_timeout(&mut cert_rx, "вход proton_worker в /vpn/v1/certificate").await;

        // Пока продление Proton держит очередь `awgm-fetch`, запускаем скан (требует `POST /reg`
        // для `scanAccount`): он переходит в `preparing` и ждёт очередь без дедлока.
        let sock = h.sock();
        let scan_call = tokio::spawn(async move {
            let s = tokio::net::UnixStream::connect(&sock).await.unwrap();
            let (mut tx, conn) =
                hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(s))
                    .await
                    .unwrap();
            tokio::spawn(conn);
            let req = hyper::Request::builder()
                .method("POST")
                .uri("/api/m/freevpn/scan/start")
                .header("host", "localhost")
                .header("content-type", "application/json")
                .header(awgm_proto::HEADER_CORE_VERSION, awgm_proto::VERSION)
                .body(http_body_util::Full::new(hyper::body::Bytes::from("{}")))
                .unwrap();
            let resp = tx.send_request(req).await.unwrap();
            resp.status().as_u16()
        });

        wait_event_reason(&mut ev_rx, "scan_started").await;
        let (_, mid_state) = h.get("/api/m/freevpn/state").await;
        assert_eq!(mid_state["scanner"]["running"], true);
        assert_eq!(mid_state["scanner"]["stage"], "preparing");
        assert_eq!(fs.calls().len(), 1, "второй awgm-fetch не должен стартовать параллельно");

        cert_gate.release();
        let scan_status = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, scan_call)
            .await
            .expect("таймаут POST /scan/start после освобождения очереди")
            .unwrap();
        assert_eq!(scan_status, 200);
        wait_event_reason(&mut ev_rx, "scan_finished").await;
        h.wait_worker_pass(1).await;

        assert_eq!(max_in_flight.load(Ordering::SeqCst), 1);
        let urls: Vec<String> = fs
            .calls()
            .iter()
            .map(|c| c["url"].as_str().unwrap_or("").to_owned())
            .collect();
        assert!(urls.iter().any(|u| u.ends_with("/vpn/v1/certificate")));
        assert!(urls.iter().any(|u| u.ends_with("/reg")));

        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.scan_account.unwrap().id, "scan-slot-84");
        assert_eq!(disk.proton.unwrap().cert_expires_unix, now + 86_400);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. Остановка модуля отменяет ожидающий в очереди `FetchClient` запрос немедленно,
    //    не заставляя его ждать 5 с stop_grace уже отправленного `/auth/v4/refresh`.
    {
        let mut h = H::new("fv-p-fetch-q-cancel").await;
        let gate = Gate::new();
        let gate_in = gate.clone();
        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
        let _fs = FetchServer::install(&mut h, move |_req| {
            let _ = entered_tx.send(());
            gate_in.wait();
            (200, "{}".to_owned())
        });
        let _gate_guard = gate.guard();

        let fetch_path = std::path::PathBuf::from(h.env[awgm_proto::env::FETCH].clone());
        let (stop_tx, stop_rx) = watch::channel(false);
        let client = FetchClient::new(Some(fetch_path), Some(stop_rx));

        let c1 = client.clone();
        let t1 = tokio::spawn(async move {
            c1.request_with_stop_grace(
                FetchRequest {
                    method: "POST",
                    url: "https://vpn-api.proton.me/auth/v4/refresh",
                    headers: &[],
                    body: "{}",
                    route: None,
                    timeout_sec: Some(30),
                    max_bytes: Some(1024),
                },
                Some(PROTON_REFRESH_STOP_GRACE),
            )
            .await
        });
        recv_timeout(&mut entered_rx, "вход первого запроса в FetchServer").await;

        let c2 = client.clone();
        let t2 = tokio::spawn(async move {
            c2.request(FetchRequest {
                method: "POST",
                url: "https://api.devices.cloudflare.com/v0a4005/reg",
                headers: &[],
                body: "{}",
                route: None,
                timeout_sec: Some(15),
                max_bytes: Some(1024),
            })
            .await
        });
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }

        // Подаём остановку, НЕ отпуская gate первого запроса: второй обязан отмениться сразу.
        let _ = stop_tx.send(true);
        let res2 = tokio::time::timeout(Duration::from_secs(1), t2)
            .await
            .expect("ожидающий в очереди запрос обязан отмениться сразу по stop")
            .unwrap();
        assert_eq!(res2.unwrap_err(), FetchError::Cancelled);

        // Отпускаем gate: первый запрос с stop_grace успешно завершается.
        gate.release();
        let res1 = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, t1)
            .await
            .expect("первый запрос с stop_grace обязан завершиться")
            .unwrap();
        assert_eq!(res1.unwrap().0, 200);
    }
}

/// F1 (P0): переход `custom -> Free`, когда `/vpn/v1/logicals` отвечает 502:
/// ни `connect`, ни проснувшийся `proton_worker` НЕ переводят туннель на custom-сервер
/// с бесплатным ключом (0 `PUT`, `oldKeys` остаётся); после восстановления `/logicals`
/// туннель переводится на сервер Free с новым ключом Free и `oldKeys` очищается.
#[tokio::test]
async fn proton_f1_custom_to_free_logicals_fail_keeps_old_keys_until_free_list_loaded() {
    let mut h = H::with_clock("fv-p-f1-cust-free", 1_700_000_000).await;
    let (cust_priv, cust_pub) = keypair_from_secret_bytes([91u8; 32]);
    let cust_peer = b64_key(91);
    let free_peer = b64_key(92);
    let cust_ep = "198.51.100.77:51820";
    let free_ep = "203.0.113.88:51820";

    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            owned: vec!["t-f2cust".to_owned()],
            proton: Some(ProtonAccount {
                source: ProtonSource::Custom,
                public_key: cust_pub.clone(),
                cert_expires_unix: 0,
                cert_refresh_unix: 0,
                servers: vec![ProtonServer {
                    name: "CUSTOM-PAID#1".to_owned(),
                    country: "CH".to_owned(),
                    city: "Zurich".to_owned(),
                    load: 5,
                    endpoint: cust_ep.to_owned(),
                    public_key: cust_peer.clone(),
                }],
                servers_at_unix: 1_700_000_000,
                old_keys: Vec::new(),
                need_key: String::new(),
                secrets: ProtonSecrets {
                    private_key: cust_priv,
                    uid: String::new(),
                    access_token: String::new(),
                    refresh_token: String::new(),
                },
            }),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    mock_pppoe0_wan(&h);
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([proton_tunnel_json(
            "t-f2cust",
            "CustomProton",
            &cust_pub,
            &cust_peer,
            cust_ep,
            true,
            1000
        )]),
    );
    h.fake.rule("PUT", "/tunnels/", 204, json!(null));

    let logicals_ok = Arc::new(AtomicUsize::new(0));
    let logicals_ok_in = logicals_ok.clone();
    let free_peer_in = free_peer.clone();
    let _fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
            (200, json!({"Code": 1000, "UID": "u-f1", "AccessToken": "at-f1", "RefreshToken": "rt-f1"}).to_string())
        } else if url.ends_with("/vpn/v1/certificate") {
            (200, json!({"Code": 1000, "ExpirationTime": 1_700_600_000i64, "RefreshTime": 1_700_500_000i64}).to_string())
        } else if url.contains("/vpn/v1/logicals") {
            if logicals_ok_in.load(Ordering::SeqCst) == 0 {
                (502, json!({"Code": 502, "Error": "logicals unavailable"}).to_string())
            } else {
                (
                    200,
                    sample_logicals_json(&[(
                        "NL-FREE#88",
                        "NL",
                        "Amsterdam",
                        15,
                        0,
                        1,
                        "203.0.113.88",
                        &free_peer_in,
                        1,
                    )]),
                )
            }
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });

    let mut ev_rx = h.hits("POST", "/events");
    let m = h.started().await;
    let p0 = h.wait_worker_pass(1).await;

    let (st, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
    assert_eq!(st, 502);
    let _ = h.wait_worker_pass(p0 + 1).await;
    let _ = h.nudge_proton_worker().await;

    // Ни одного `PUT /tunnels/*` быть не должно: Free-ключ не попал на custom-сервер.
    assert!(
        h.fake
            .requests()
            .iter()
            .all(|r| !(r.method == "PUT" && r.path.starts_with("/tunnels/"))),
        "Free-ключ нельзя применять к custom-серверу до загрузки /logicals"
    );
    let (_, st_mid) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st_mid["proton"]["source"], "free");
    assert_eq!(st_mid["proton"]["servers"], json!([]));
    assert_eq!(st_mid["proton"]["oldKeys"], json!([cust_pub]));

    // Восстанавливаем `/logicals` и подаём WAN: воркер загружает список Free и переводит
    // туннель именно на сервер Free (`203.0.113.88:51820`), а не на custom-сервер.
    logicals_ok.store(1, Ordering::SeqCst);
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "PPPoE0".to_owned(),
        hook: HookName::IfIpChanged,
    });
    wait_event_reason(&mut ev_rx, "proton_refreshed").await;

    let puts: Vec<Value> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-f2cust")
        .map(|r| r.body)
        .collect();
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0]["peer"]["endpoint"], free_ep);
    assert_eq!(puts[0]["peer"]["publicKey"], free_peer);
    let (_, st_done) = h.get("/api/m/freevpn/state").await;
    assert!(st_done["proton"].get("oldKeys").is_none());
    assert_eq!(m.stop().await, exit::OK);
}

/// F3, F4, F5: явный WAN `config.warpApiRoute = "eth3"` просыпается от NDMS `GigabitEthernet0/Vlan2`,
/// LAN-VLAN `GigabitEthernet0/Vlan1` без IP не будит продление, а в спокойном состоянии
/// `IfaceChanged` не опрашивает `GET /tunnels`.
#[tokio::test]
async fn proton_f3_f4_f5_explicit_wan_route_vlan_filter_and_idle_short_circuit() {
    let ndms_json = json!([
        {
            "id": "GigabitEthernet0/Vlan1",
            "type": "Vlan",
            "description": "Home LAN",
            "kernel": "eth2",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": ""
        },
        {
            "id": "GigabitEthernet0/Vlan2",
            "type": "Vlan",
            "description": "ISP WAN VLAN",
            "kernel": "eth3",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": "198.51.100.2"
        }
    ]);

    // 1 (F3): явный WAN `warpApiRoute = eth3` просыпается от NDMS `GigabitEthernet0/Vlan2`.
    {
        let mut h = H::with_clock("fv-p-f3-wan-route", 1_700_600_100).await;
        let mut data = ModuleData {
            proton: Some(sample_free_proton(
                93,
                1_700_600_000,
                1_700_513_600,
                1_700_000_000,
            )),
            ..ModuleData::default()
        };
        data.config.warp_api_route = Some(FetchRoute {
            ifname: "eth3".to_owned(),
            dns: vec!["1.1.1.1".to_owned()],
        });
        std::fs::write(h.data(), serde_json::to_vec_pretty(&data).unwrap()).unwrap();
        h.fake.rule("GET", "/ndms/interfaces", 200, ndms_json.clone());
        h.fake.rule(
            "GET",
            "/ndms/rci/show/ip/route",
            200,
            json!([{"destination": "0.0.0.0/0", "interface": "GigabitEthernet0/Vlan2"}]),
        );
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([other_running_tunnel_json("t-other7")]),
        );

        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if online_in.load(Ordering::SeqCst) == 0 {
                return (503, json!({"Code": 503, "Error": "offline"}).to_string());
            }
            if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(fs.calls().len(), 1);

        // LAN-VLAN `GigabitEthernet0/Vlan1` (kernel `eth2`) не совпадает с `eth3`.
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "GigabitEthernet0/Vlan1".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other7".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), 1, "LAN VLAN не должен будить маршрут eth3");

        // NDMS WAN VLAN `GigabitEthernet0/Vlan2` -> kernel `eth3` будит и продлевает сертификат.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "GigabitEthernet0/Vlan2".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2 (F4 + F5): без `warpApiRoute` LAN-VLAN `Vlan1` без IP игнорируется, WAN-VLAN `Vlan2` будит;
    // после успешного продления (в спокойном состоянии) `IfaceChanged` не вызывает `GET /tunnels`.
    {
        let mut h = H::with_clock("fv-p-f4-vlan-idle", 1_700_600_100).await;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(sample_free_proton(
                    94,
                    1_700_600_000,
                    1_700_513_600,
                    1_700_000_000,
                )),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/ndms/interfaces", 200, ndms_json);
        h.fake.rule("GET", "/ndms/rci/show/ip/route", 200, json!([]));
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([other_running_tunnel_json("t-other7")]),
        );

        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if online_in.load(Ordering::SeqCst) == 0 {
                return (503, json!({"Code": 503, "Error": "offline"}).to_string());
            }
            if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;

        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "GigabitEthernet0/Vlan1".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-other7".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_changed").await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), 1, "LAN VLAN без IP не должен считаться WAN");

        h.fake.emit(CoreEvent::IfaceChanged {
            id: "GigabitEthernet0/Vlan2".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_idle().await;

        // В спокойном состоянии `IfaceChanged` отсекается ДО `GET /tunnels` (F5 п. 3).
        let tunnels_before = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "GET" && r.path == "/tunnels")
            .count();
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "GigabitEthernet0/Vlan2".to_owned(),
            hook: HookName::IfIpChanged,
        });
        // Синхронизируемся по `TunnelDeleted` (очередь event_worker строго FIFO, `TunnelDeleted`
        // не вызывает `GET /tunnels`).
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-other7".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_deleted").await;
        let tunnels_after = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "GET" && r.path == "/tunnels")
            .count();
        assert_eq!(
            tunnels_after, tunnels_before,
            "в спокойном состоянии IfaceChanged не должен опрашивать GET /tunnels"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

/// F6, F7, F8:
/// - `TestProtonMaintain_FailedRegistrationWithBrokenDisk` (`no_auto` в памяти при сломанном диске);
/// - `TestProtonRefresh_ClearsNeedKey`;
/// - `TestProtonSwitch_ReportsSaveFailure` (`protonMoveError` + `tried_move_reason` при сбое очистки `oldKeys`);
/// - `check_proton_key_moveable` отклоняет ключ из `data.scan_account`.
#[tokio::test]
async fn proton_f6_f7_f8_broken_disk_no_auto_swap_save_failure_and_scan_key_conflict() {
    // 1 (F6, `TestProtonMaintain_FailedRegistrationWithBrokenDisk` + `TestProtonRefresh_ClearsNeedKey`).
    {
        let mut h = H::with_clock("fv-p-f6-disk", 1_700_600_100).await;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(sample_free_proton(
                    95,
                    1_700_600_000,
                    1_700_513_600,
                    1_700_000_000,
                )),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let recover = Arc::new(AtomicUsize::new(0));
        let recover_in = recover.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if recover_in.load(Ordering::SeqCst) == 0 {
                if url.ends_with("/vpn/v1/certificate") {
                    (401, json!({"Code": 401, "Error": "expired"}).to_string())
                } else if url.ends_with("/auth/v4/refresh") {
                    (400, json!({"Code": 10013, "Error": "dead session"}).to_string())
                } else if url.ends_with("/auth/v4/sessions") {
                    (503, json!({"Code": 503, "Error": "guest down"}).to_string())
                } else {
                    panic!("неожиданный запрос: {req}");
                }
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        // Ломаем диск до старта, чтобы `needKey` не смог сохраниться в `freevpn.json`.
        let part_dir = h.d.join("data/freevpn.json.part");
        std::fs::create_dir_all(part_dir.join("block")).unwrap();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_need_key").await;
        let p1 = h.wait_worker_pass(1).await;
        let calls_after = fs.calls().len();
        assert_eq!(calls_after, 3);

        // Даже при пустом `need_key` на диске in-memory `no_auto` блокирует автоповторы.
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.proton.unwrap().need_key.is_empty());
        h.fake.emit(CoreEvent::Connected {
            core_version: awgm_proto::VERSION.to_owned(),
            instance_id: "fake".to_owned(),
        });
        h.wait_worker_pass(p1 + 1).await;
        assert_eq!(
            fs.calls().len(),
            calls_after,
            "in-memory no_auto должен останавливать автозамену при сломанном диске"
        );

        // Чиним диск и восстанавливаем сессию: ручной `POST /proton/refresh` снимает `no_auto`/`needKey`.
        std::fs::remove_dir_all(&part_dir).unwrap();
        recover.store(1, Ordering::SeqCst);
        let (st, v) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st, 200);
        assert!(v.get("needKey").is_none());
        let (_, st_after) = h.get("/api/m/freevpn/state").await;
        assert!(st_after.get("protonError").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2 (F7, `TestProtonSwitch_ReportsSaveFailure`): сбой записи на диск при очистке `oldKeys`
    // выставляет `protonMoveError` + `tried_move_reason` (без цикла в `proton_worker`),
    // а `POST /apply` (`action="swap"`) возвращает 500 `Storage`.
    {
        let mut h = H::with_clock("fv-p-f7-swap-save", 1_700_000_000).await;
        let mut acct = sample_free_proton(96, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([97u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        let new_pub = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-f6swpa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-f6swpa",
                "SwapSave",
                &new_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        let part_dir = h.d.join("data/freevpn.json.part");
        std::fs::create_dir_all(part_dir.join("block")).unwrap();

        let mut ev = h.hits("POST", "/events");
        let m = h.started().await;
        // Воркер доходит до `old_keys.clear()`, получает Storage error и фиксирует `protonMoveError`
        // и `tried_move_reason` (F7), а не молчит и не зацикливается.
        wait_event_reason(&mut ev, "proton_move_failed").await;
        let _ = h.wait_worker_pass(1).await;
        let (_, st_err) = h.get("/api/m/freevpn/state").await;
        assert!(
            !st_err["protonMoveError"].as_str().unwrap_or("").is_empty(),
            "при сбое записи old_keys.clear() обязан выставляться protonMoveError"
        );
        assert_eq!(st_err["protonMoveErrorCode"], "freevpn.storage_error");
        // `POST /apply` (`action="swap"`) также возвращает 500 Storage при сломанном диске.
        let (st_sw, _) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-f6swpa",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!(st_sw, 500);
        let _ = h.nudge_proton_worker().await;
        std::fs::remove_dir_all(&part_dir).unwrap();
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3 (F8): `check_proton_key_moveable` запрещает повторно использовать ключ `data.scan_account`.
    {
        let mut data = ModuleData::default();
        let scan_acct = sample_warp_account(98);
        let scan_pub = scan_acct.public_key.clone();
        data.scan_account = Some(scan_acct);
        let err = awgm_mod_freevpn::proton::check_proton_key_moveable(&[], &data, &[], &scan_pub)
            .unwrap_err();
        assert_eq!(err.code(), "freevpn.key_in_use");
    }
}

/// F11 (паритет 2.x):
/// - `TestProtonConnect_SaveFailureKeepsOldKey`;
/// - `TestProtonConnect_FailedMoveFinishedBySwitch`;
/// - `TestProtonImport_MovesTunnelToNewKey`;
/// - `TestProtonMove_WokenByFreedTunnel`;
/// - `TestProtonMaintain_LockedTunnelDoesNotStopAuto` + `TestProtonMaintain_DeadSessionReplacesKeyAndTunnel`;
/// - `TestProtonMaintain_RouteUpDuringAttempt` + `TestProtonMove_ReasonDuringAttempt`.
#[tokio::test]
async fn proton_f11_2x_parity_connect_save_fail_switch_finish_import_move_freed_and_dead_auto() {
    // 1 (`TestProtonConnect_SaveFailureKeepsOldKey`): сбой диска при `POST /proton/connect`
    // возвращает 500 и сохраняет прежний ключ на диске.
    {
        let mut h = H::with_clock("fv-p-f11-savefail", 1_700_000_000).await;
        let orig = sample_free_proton(101, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let orig_pub = orig.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(orig),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-sf", "AccessToken": "at-sf", "RefreshToken": "rt-sf"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_610_000i64}).to_string())
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let m = h.started().await;
        let part_dir = h.d.join("data/freevpn.json.part");
        std::fs::create_dir_all(part_dir.join("block")).unwrap();

        let (st, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st, 500);
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.proton.unwrap().public_key, orig_pub);
        std::fs::remove_dir_all(&part_dir).unwrap();
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2 (`TestProtonConnect_FailedMoveFinishedBySwitch`): после неудавшегося `PUT` в `connect`
    // ручной `POST /apply` (`action="swap"`) обновляет туннель и очищает `oldKeys`.
    {
        let mut h = H::with_clock("fv-p-f11-switch-fin", 1_700_000_000).await;
        let old_acct = sample_free_proton(102, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = old_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2swpa".to_owned()],
                proton: Some(old_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-p2swpa",
                "SwFinish",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 503, json!({"code": "unavailable", "message": "busy"}));
        let k1 = b64_key(1);
        let k2 = b64_key(2);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-sw", "AccessToken": "at-sw", "RefreshToken": "rt-sw"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_610_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[
                        ("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1),
                        ("DE-FREE#2", "DE", "Frankfurt", 20, 0, 1, "203.0.113.20", &k2, 1),
                    ]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let m = h.started().await;
        let (st_c, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(st_c, 502);
        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        let new_pub = st_mid["proton"]["publicKey"].as_str().unwrap().to_owned();
        assert_eq!(st_mid["proton"]["oldKeys"], json!([old_pub]));

        // Теперь `PUT` проходит: ручной `swap` отправляет новый ключ и выбранный сервер,
        // обновляет привязку `protonTunnels` и очищает `oldKeys`.
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));
        let puts_before = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-p2swpa")
            .count();
        let (st_s, _) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2swpa",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!(st_s, 200);
        let swap_puts: Vec<Value> = h
            .fake
            .requests()
            .into_iter()
            .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-p2swpa")
            .skip(puts_before)
            .map(|r| r.body)
            .collect();
        assert!(!swap_puts.is_empty(), "swap обязан выполнить PUT /tunnels/t-p2swpa");
        let first_priv = swap_puts[0]["interface"]["privateKey"].as_str().unwrap();
        assert_eq!(public_key_of(first_priv).unwrap(), new_pub);
        assert_eq!(swap_puts[0]["peer"]["endpoint"], "203.0.113.20:51820");
        assert_eq!(swap_puts[0]["peer"]["publicKey"], b64_key(2));
        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(
            st_done["proton"].get("oldKeys").is_none(),
            "swap обязан очистить oldKeys после перевода последнего туннеля"
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.proton.as_ref().unwrap().old_keys.is_empty());
        assert_eq!(disk.proton.unwrap().public_key, new_pub);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3 (`TestProtonImport_MovesTunnelToNewKey`): `POST /proton/import` переводит собственный
    // туннель на новый импортированный ключ через `PUT /tunnels/{id}` и очищает `oldKeys`.
    {
        let h = H::with_clock("fv-p-f11-imp-move", 1_700_000_000).await;
        let old_acct = sample_free_proton(103, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = old_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2impa".to_owned()],
                proton: Some(old_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-p2impa",
                "ImpMove",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let m = h.started().await;
        let (imp_priv, imp_pub) = keypair_from_secret_bytes([104u8; 32]);
        let imp_peer = b64_key(104);
        let conf = format!(
            "[Interface]\nPrivateKey = {imp_priv}\nAddress = 10.2.0.2/32\n\n[Peer]\n# CH-PRO#1\nPublicKey = {imp_peer}\nEndpoint = 198.51.100.44:51820\n"
        );
        let (st, v) = h
            .post("/api/m/freevpn/proton/import", &json!({"confs": [conf]}))
            .await;
        assert_eq!(st, 200);
        assert_eq!(v["publicKey"], imp_pub);
        assert!(v.get("oldKeys").is_none());
        let puts: Vec<Value> = h
            .fake
            .requests()
            .into_iter()
            .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-p2impa")
            .map(|r| r.body)
            .collect();
        assert_eq!(puts.len(), 1);
        assert_eq!(puts[0]["interface"]["privateKey"], imp_priv);
        assert_eq!(puts[0]["peer"]["endpoint"], "198.51.100.44:51820");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 4 (`TestProtonMove_WokenByFreedTunnel`): чужой туннель блокирует перевод `oldKeys`,
    // затем `TunnelDeleted` чужого туннеля будит `proton_worker` и завершает перевод своего.
    {
        let h = H::with_clock("fv-p-f11-freed", 1_700_000_000).await;
        let mut acct = sample_free_proton(105, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([106u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2own2".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let own_json = proton_tunnel_json(
            "t-p2own2",
            "OwnFree",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        let frn_json = proton_tunnel_json(
            "t-p2frn2",
            "ForeignHold",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            false,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([own_json.clone(), frn_json]));
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_move_failed").await;

        // Удаляем чужой туннель: `TunnelDeleted` будит воркер и доводит перевод `t-p2own2`.
        h.fake.rule("GET", "/tunnels", 200, json!([own_json]));
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p2frn2".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;
        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(st_done["proton"].get("oldKeys").is_none());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 5 (`TestProtonMaintain_LockedTunnelDoesNotStopAuto` +
    //    `TestProtonMaintain_DeadSessionReplacesKeyAndTunnel`):
    //    чужой туннель при мёртвой сессии НЕ выставляет `needKey`; после его удаления
    //    автопродление само регистрирует новый ключ Free и переводит свой туннель.
    {
        let mut h = H::with_clock("fv-p-f11-dead-auto", 1_700_600_100).await;
        let old_acct = sample_free_proton(107, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        let old_pub = old_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2ded2".to_owned()],
                proton: Some(old_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);
        let own_json = proton_tunnel_json(
            "t-p2ded2",
            "AutoOwn",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        let frn_json = proton_tunnel_json(
            "t-p2frn3",
            "AutoForeign",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            false,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([own_json.clone(), frn_json]));
        h.fake.rule("PUT", "/tunnels/", 204, json!(null));

        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            let uid = req["headers"]["x-pm-uid"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") && uid == "uid-seed" {
                (401, json!({"Code": 401, "Error": "expired"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                (400, json!({"Code": 10013, "Error": "dead session"}).to_string())
            } else if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "uid-auto-new", "AccessToken": "at-auto-new", "RefreshToken": "rt-auto-new"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") && uid == "uid-auto-new" {
                (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        // Пока чужой туннель жив — `connect_or_rotate` отклоняется `409` и НЕ ставит `needKey`.
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        let (_, st_locked) = h.get("/api/m/freevpn/state").await;
        assert!(
            st_locked["proton"].get("needKey").is_none(),
            "чужой туннель не должен выставлять needKey и останавливать автозамену"
        );

        // Удаляем чужой туннель и подаём WAN: воркер сам регистрирует новый ключ и переводит `t-p2ded2`.
        h.fake.rule("GET", "/tunnels", 200, json!([own_json]));
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_connected").await;
        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert_ne!(st_done["proton"]["publicKey"], old_pub);
        assert!(st_done["proton"].get("oldKeys").is_none());
        assert!(
            h.fake
                .requests()
                .iter()
                .any(|r| r.method == "PUT" && r.path == "/tunnels/t-p2ded2"),
            "автозамена мёртвой сессии обязана перевести собственный туннель на новый ключ"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // 6 (`TestProtonMaintain_RouteUpDuringAttempt` + `TestProtonMove_ReasonDuringAttempt`):
    //    событие WAN / freed-tunnel, пришедшее ПОСРЕДИ неудавшейся попытки продления или перевода,
    //    не теряется и запускает повтор сразу после завершения текущей попытки.
    {
        let mut h = H::with_clock("fv-p-f11-during", 1_700_600_100).await;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(sample_free_proton(
                    108,
                    1_700_600_000,
                    1_700_513_600,
                    1_700_000_000,
                )),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let attempt = Arc::new(AtomicUsize::new(0));
        let attempt_in = attempt.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                let n = attempt_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    let _ = entered_tx.send(());
                    gate_in.wait();
                    (503, json!({"Code": 503, "Error": "transient"}).to_string())
                } else {
                    (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}).to_string())
                }
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        recv_timeout(&mut entered_rx, "вход в первую попытку продления").await;

        // Во время идущей попытки приходит WAN: `reason_seq` увеличивается до возврата 503.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        // Убеждаемся, что `event_worker` обработал `IfaceChanged` (FIFO за ним `TunnelDeleted`).
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p2rta2".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_deleted").await;

        // Отпускаем 503: воркер сразу выполняет повтор по накопленному `reason_seq` и завершает продление.
        gate.release();
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert_eq!(attempt.load(Ordering::SeqCst), 2);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 7 (`TestProtonMove_ReasonDuringAttempt`): событие WAN, пришедшее ПОСРЕДИ неудавшегося
    // `PUT` в `move_proton_tunnels`, не теряется и запускает повтор перевода сразу после него.
    {
        let mut h = H::with_clock("fv-p-f11-move-dur", 1_700_000_000).await;
        let mut acct = sample_free_proton(109, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([110u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2mvd2".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-p2mvd2",
                "MoveDuring",
                &old_pub,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 503, json!({"code": "unavailable", "message": "busy"}));
        let mut core = SilentCore::install(&mut h);
        core.hold("PUT /tunnels/t-p2mvd2");

        let m = h.started().await;
        recv_timeout(&mut core.held, "удержание первого PUT /tunnels/t-p2mvd2").await;

        // Пока первый PUT заблокирован и вернёт 503, приходит событие WAN: `reason_seq` растёт.
        // (`IfaceChanged` не берёт `op_lock`; два `IfaceChanged` подряд гарантируют, что к моменту
        // второго `GET /ndms/interfaces` первый уже завершил `note_reason_and_wake()`.)
        let mut ndms_hit = h.hits("GET", "/ndms/interfaces");
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        recv_timeout(&mut ndms_hit, "первый IfaceChanged во время PUT").await;
        recv_timeout(&mut ndms_hit, "второй IfaceChanged (первый уже вызвал wake)").await;

        // Снимаем удержание с `PUT`: первый получает 503, но воркер сразу же повторяет
        // без новых событий благодаря накопленному `reason_seq`.
        core.hold("-");
        core.release.notify_waiters();
        let _ = h.wait_worker_pass(2).await;
        let put_count = h
            .fake
            .requests()
            .iter()
            .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-p2mvd2")
            .count();
        assert!(
            put_count >= 2,
            "причина, пришедшая во время неудавшегося PUT, обязана запустить повтор (puts={put_count})"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

fn proton_disk_json(h: &H) -> Value {
    serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap()
}

async fn proton_target_of(h: &H, id: &str) -> Value {
    let (s, v) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s, 200, "{v}");
    v["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap_or_else(|| panic!("нет туннеля {id}: {v}"))
        .clone()
}

fn apply_proton_puts(h: &H, tunnels: Value) {
    let fake = h.fake.clone();
    let list = Mutex::new(tunnels);
    h.fake.on("PUT", "/tunnels/", move |r| {
        let mut list = list.lock().unwrap();
        for t in list.as_array_mut().unwrap() {
            if r.path.ends_with(t["id"].as_str().unwrap()) {
                if let Some(ep) = r.body["peer"]["endpoint"].as_str() {
                    t["peer"]["endpoint"] = json!(ep);
                }
                if let Some(pk) = r.body["peer"]["publicKey"].as_str() {
                    t["peer"]["publicKey"] = json!(pk);
                }
                if let Some(priv_k) = r.body["interface"]["privateKey"].as_str() {
                    let pub_k = public_key_of(priv_k).unwrap();
                    t["publicKey"] = json!(pub_k);
                }
            }
        }
        fake.rule("GET", "/tunnels", 200, list.clone());
    });
}

fn req_count(h: &H, method: &str, path: &str) -> usize {
    h.fake
        .requests()
        .iter()
        .filter(|r| r.method == method && r.path.starts_with(path))
        .count()
}

// B37, B43, B77, B78 (#1493): место сервера (`places` с адресом `endpoint`) пишется на всех
// путях ProtonVPN (create, swap, перевод при смене ключа и импорте), скрывается при внешней
// правке адреса, удаляется вместе с туннелем, а `config.excludeColos` относится только к WARP.
#[tokio::test]
async fn proton_places_written_on_create_swap_rotate_import_and_hidden_on_external_change() {
    let mut h = H::with_clock("fv-p-places", 1_700_000_000).await;
    let init_acct = sample_free_proton(111, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    let init_pub = init_acct.public_key.clone();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            proton: Some(init_acct),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-p2aaaa"}));
    h.fake.rule("PUT", "/tunnels/", 204, Value::Null);

    let k3 = b64_key(3);
    let _fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
            (
                200,
                json!({"Code": 1000, "UID": "u-plc", "AccessToken": "a-plc", "RefreshToken": "r-plc"})
                    .to_string(),
            )
        } else if url.ends_with("/vpn/v1/certificate") {
            (
                200,
                json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64})
                    .to_string(),
            )
        } else if url.contains("/vpn/v1/logicals") {
            // Прежний Tokyo отмечен `down`, остаётся New York (длинный город с пробелом).
            (
                200,
                sample_logicals_json(&[
                    ("JP-FREE#2", "JP", "Tokyo", 10, 0, 0, "203.0.113.20", &b64_key(2), 0),
                    ("US-FREE#3", "US", "New York", 15, 0, 1, "203.0.113.30", &k3, 1),
                ]),
            )
        } else {
            panic!("неожиданный запрос Proton: {req}");
        }
    });

    let m = h.started().await;

    // 1. `excludeColos` относится только к WARP и не мешает ProtonVPN.
    let (s_cfg, v_cfg) = h
        .post(
            "/api/m/freevpn/config",
            &json!({"excludeColos": ["DME", "LED", "AMS", "NRT", "NYC"]}),
        )
        .await;
    assert_eq!(s_cfg, 200, "{v_cfg}");

    // 2. Создание туннеля ProtonVPN записывает город и адрес в `places` (без `loc`).
    let (s_cr, v_cr) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "proton",
                "action": "create",
                "mode": "kernel",
                "endpoint": "203.0.113.10:51820",
                "name": "ProtonPlace"
            }),
        )
        .await;
    assert_eq!(s_cr, 200, "{v_cr}");
    let tun_ams = proton_tunnel_json(
        "t-p2aaaa",
        "ProtonPlace",
        &init_pub,
        &b64_key(1),
        "203.0.113.10:51820",
        true,
        1000,
    );
    h.fake.rule("GET", "/tunnels", 200, json!([tun_ams.clone()]));
    apply_proton_puts(&h, json!([tun_ams]));
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert_eq!(t["colo"], "Amsterdam");
    assert!(t.get("loc").is_none(), "{t}");
    assert_eq!(
        proton_disk_json(&h)["places"]["t-p2aaaa"],
        json!({"colo": "Amsterdam", "endpoint": "203.0.113.10:51820", "since": 1_700_000_000})
    );

    // 3. Ручная смена сервера обновляет `places` новым городом и адресом.
    let (s_sw, v_sw) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "provider": "proton",
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-p2aaaa",
                "endpoint": "203.0.113.20:51820"
            }),
        )
        .await;
    assert_eq!(s_sw, 200, "{v_sw}");
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert_eq!(t["colo"], "Tokyo");
    assert!(t.get("loc").is_none(), "{t}");
    assert_eq!(
        proton_disk_json(&h)["places"]["t-p2aaaa"],
        json!({"colo": "Tokyo", "endpoint": "203.0.113.20:51820", "since": 1_700_000_000})
    );

    // Переживает перезапуск модуля.
    assert_eq!(m.stop().await, exit::OK);
    let m = h.started().await;
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert_eq!(t["colo"], "Tokyo");
    assert!(t.get("loc").is_none(), "{t}");

    // 4. Смена ключа (`POST /proton/connect`) переводит туннель на New York и обновляет `places`;
    // `excludeColos` из настроек WARP список серверов Proton не фильтрует.
    let (s_rot, v_rot) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
    assert_eq!(s_rot, 200, "{v_rot}");
    assert_eq!(v_rot["servers"].as_array().unwrap().len(), 1);
    assert_eq!(v_rot["servers"][0]["city"], "New York");
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert_eq!(t["colo"], "New York");
    assert!(t.get("loc").is_none(), "{t}");
    assert_eq!(
        proton_disk_json(&h)["places"]["t-p2aaaa"],
        json!({"colo": "New York", "endpoint": "203.0.113.30:51820", "since": 1_700_000_000})
    );

    // 5. Импорт пользовательского `.conf` (`# DE-CUSTOM#1`, город неизвестен):
    // `move_proton_tunnels` переводит туннель; прежний город `"New York"` к новому адресу не
    // относится и в `GET /targets` не отдаётся.
    let (custom_priv, custom_pub) = keypair_from_secret_bytes([112u8; 32]);
    let conf = format!(
        "[Interface]\nPrivateKey = {custom_priv}\nAddress = 10.2.0.2/32\n\n\
         [Peer]\n# DE-CUSTOM#1\nPublicKey = {}\nEndpoint = 198.51.100.5:51820\n",
        b64_key(4)
    );
    let (s_imp, v_imp) = h
        .post("/api/m/freevpn/proton/import", &json!({"confs": [conf]}))
        .await;
    assert_eq!(s_imp, 200, "{v_imp}");
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert!(t.get("colo").is_none(), "прежний город не должен остаться: {t}");
    assert!(t.get("loc").is_none(), "{t}");
    assert_eq!(
        proton_disk_json(&h)["places"]["t-p2aaaa"],
        json!({"colo": "New York", "endpoint": "203.0.113.30:51820", "since": 1_700_000_000})
    );

    // 6. Внешняя правка адреса туннеля в ядре скрывает прежнее место.
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([proton_tunnel_json(
            "t-p2aaaa",
            "ProtonPlace",
            &custom_pub,
            &b64_key(4),
            "198.51.100.99:51820",
            true,
            1000
        )]),
    );
    let t = proton_target_of(&h, "t-p2aaaa").await;
    assert!(t.get("colo").is_none() && t.get("loc").is_none(), "{t}");

    // 7. Удаление туннеля убирает запись из `places`.
    let mut ev_rx = h.hits("POST", "/events");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-p2aaaa".parse().unwrap(),
    });
    wait_event_reason(&mut ev_rx, "tunnel_deleted").await;
    assert!(
        proton_disk_json(&h).get("places").is_none(),
        "{}",
        proton_disk_json(&h)
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B77, B78 (#1493): `freevpn.outcome_unknown` и однократная сверка при неопределённом сбое ядра
// на создании, смене сервера и переводе ключа ProtonVPN, с готовыми фразами без ответов ядра.
#[tokio::test]
async fn proton_outcome_unknown_readback_on_create_swap_and_key_move() {
    const CREATE_UNKNOWN: &str = "неизвестно, создан ли туннель: он мог появиться — проверьте список туннелей, прежде чем создавать снова";
    const SWAP_UNKNOWN: &str =
        "неизвестно, применилась ли смена сервера — проверьте туннель, прежде чем повторять";
    const KEY_MOVE_UNKNOWN: &str =
        "неизвестно, применилась ли смена ключа — проверьте туннель, прежде чем повторять";

    // Часть 1: `proton_create` при 502 / 400 на `POST /tunnels` — applied / refused / silent / definite.
    for (case_name, post_status, want_status, want_code) in [
        ("applied", 502u16, 200u16, Value::Null),
        ("refused", 502u16, 502u16, json!("freevpn.tunnels_unavailable")),
        ("silent", 502u16, 502u16, json!("freevpn.outcome_unknown")),
        ("definite", 400u16, 400u16, json!("freevpn.router_refused")),
    ] {
        let h = H::with_clock(&format!("fv-p-cr5xx-{case_name}"), 1_700_000_000).await;
        let acct = sample_free_proton(113, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let pub_k = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule(
            "POST",
            "/tunnels",
            post_status,
            json!({"code": "internal", "message": "raw core post fail"}),
        );
        let fake = h.fake.clone();
        let pub_in = pub_k.clone();
        h.fake.on("POST", "/tunnels", move |_| match case_name {
            "applied" => {
                // Конкурирующий WARP-туннель с `createdBy: "freevpn"` не должен быть захвачен.
                let mut warp_tun = proton_tunnel_json(
                    "t-p2bbbb",
                    "ConcurrentWARP",
                    &b64_key(77),
                    WARP_PEER_PUBLIC_KEY,
                    "162.159.192.1:2408",
                    true,
                    0,
                );
                warp_tun["interface"]["addresses"] = json!(["172.16.0.2/32"]);
                let proton_tun = proton_tunnel_json(
                    "t-p2cccc",
                    "ProtonNew",
                    &pub_in,
                    &b64_key(1),
                    "203.0.113.10:51820",
                    true,
                    1000,
                );
                fake.rule("GET", "/tunnels", 200, json!([warp_tun, proton_tun]));
            }
            "refused" | "definite" => fake.rule("GET", "/tunnels", 200, json!([])),
            _ => fake.rule(
                "GET",
                "/tunnels",
                500,
                json!({"code": "internal", "message": "raw core get fail"}),
            ),
        });
        let m = h.started().await;
        let reads_before = req_count(&h, "GET", "/tunnels");
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820",
                    "name": "ProtonNew"
                }),
            )
            .await;
        assert_eq!((s, v["code"].clone()), (want_status, want_code), "{case_name}: {v}");
        assert_eq!(req_count(&h, "POST", "/tunnels"), 1, "{case_name}");
        let expected_reads = if case_name == "definite" { 1 } else { 2 };
        assert_eq!(
            req_count(&h, "GET", "/tunnels") - reads_before,
            expected_reads,
            "{case_name}"
        );
        match case_name {
            "applied" => {
                assert_eq!(v["tunnelId"], "t-p2cccc");
                assert_eq!(
                    proton_disk_json(&h)["places"]["t-p2cccc"],
                    json!({"colo": "Amsterdam", "endpoint": "203.0.113.10:51820", "since": 1_700_000_000})
                );
            }
            "silent" => {
                assert_eq!(v["message"], CREATE_UNKNOWN);
                assert!(!v["message"].as_str().unwrap().contains("raw core"));
            }
            _ => assert!(proton_disk_json(&h).get("places").is_none()),
        }
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2: `proton_swap` при 502 / 400 на `PUT /tunnels/{id}` — applied / refused / gone / silent / same / definite.
    for (case_name, endpoint, put_status, want) in [
        ("applied", "203.0.113.20:51820", 502u16, (200u16, Value::Null)),
        (
            "refused",
            "203.0.113.20:51820",
            502u16,
            (502u16, json!("freevpn.tunnels_unavailable")),
        ),
        (
            "gone",
            "203.0.113.20:51820",
            502u16,
            (404u16, json!("freevpn.tunnel_gone")),
        ),
        (
            "silent",
            "203.0.113.20:51820",
            502u16,
            (502u16, json!("freevpn.outcome_unknown")),
        ),
        (
            "same",
            "203.0.113.10:51820",
            502u16,
            (502u16, json!("freevpn.outcome_unknown")),
        ),
        (
            "definite",
            "203.0.113.20:51820",
            400u16,
            (400u16, json!("freevpn.router_refused")),
        ),
    ] {
        let h = H::with_clock(&format!("fv-p-sw5xx-{case_name}"), 1_700_000_000).await;
        let acct = sample_free_proton(114, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let pub_k = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2dddd".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let initial_tun = proton_tunnel_json(
            "t-p2dddd",
            "ProtonSwap",
            &pub_k,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([initial_tun]));
        h.fake.rule(
            "PUT",
            "/tunnels/",
            put_status,
            json!({"code": "internal", "message": "raw core put fail"}),
        );
        let fake = h.fake.clone();
        let pub_in = pub_k.clone();
        h.fake.on("PUT", "/tunnels/", move |_| match case_name {
            "applied" => fake.rule(
                "GET",
                "/tunnels",
                200,
                json!([proton_tunnel_json(
                    "t-p2dddd",
                    "ProtonSwap",
                    &pub_in,
                    &b64_key(2),
                    "203.0.113.20:51820",
                    true,
                    1000
                )]),
            ),
            "gone" => fake.rule("GET", "/tunnels", 200, json!([])),
            "silent" => fake.rule(
                "GET",
                "/tunnels",
                500,
                json!({"code": "internal", "message": "raw core silent"}),
            ),
            _ => {}
        });

        let m = h.started().await;
        let reads_before = req_count(&h, "GET", "/tunnels");
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2dddd",
                    "endpoint": endpoint
                }),
            )
            .await;
        assert_eq!((s, v["code"].clone()), want, "{case_name}: {v}");
        assert_eq!(req_count(&h, "PUT", "/tunnels"), 1, "{case_name}");
        let expected_reads = if case_name == "definite" { 1 } else { 2 };
        assert_eq!(
            req_count(&h, "GET", "/tunnels") - reads_before,
            expected_reads,
            "{case_name}"
        );
        if want.1 == "freevpn.outcome_unknown" {
            assert_eq!(v["message"], SWAP_UNKNOWN, "{case_name}");
            assert!(!v["message"].as_str().unwrap().contains("raw core"));
        }
        let place_colo = proton_disk_json(&h)["places"]["t-p2dddd"]["colo"].clone();
        assert_eq!(
            place_colo,
            if case_name == "applied" { json!("Tokyo") } else { Value::Null },
            "{case_name}"
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 3: `move_proton_tunnels` (смена ключа через `POST /proton/connect`) при 502 / 400 на `PUT`:
    // - `applied` (перечитанный туннель уже на новом ключе и сервере) -> 200, очищает `oldKeys` и пишет `places`;
    // - `refused` (502 + перечитанный туннель всё ещё на старом ключе) -> 502 `freevpn.tunnels_unavailable`, `oldKeys` цел;
    // - `silent` (перечитать не вышло) -> 502 `freevpn.outcome_unknown`, безопасная фраза, `oldKeys` цел;
    // - `no_pubkey` (502 + перечитанный туннель без `publicKey`) -> 502 `freevpn.outcome_unknown`;
    // - `definite` (400 -> без повторного `GET /tunnels`) -> 502 `freevpn.tunnels_unavailable`.
    for (case_name, put_status) in [
        ("applied", 502u16),
        ("refused", 502u16),
        ("silent", 502u16),
        ("no_pubkey", 502u16),
        ("definite", 400u16),
    ] {
        let mut h = H::with_clock(&format!("fv-p-mv5xx-{case_name}"), 1_700_000_000).await;
        let old_acct = sample_free_proton(115, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = old_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2eeee".to_owned()],
                proton: Some(old_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun_old = proton_tunnel_json(
            "t-p2eeee",
            "MoveUnknown",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun_old.clone()]));
        h.fake.rule(
            "PUT",
            "/tunnels/",
            put_status,
            json!({"code": "internal", "message": "raw core move fail"}),
        );
        match case_name {
            "applied" => apply_proton_puts(&h, json!([tun_old])),
            "silent" => {
                let fake = h.fake.clone();
                h.fake.on("PUT", "/tunnels/", move |_| {
                    fake.rule(
                        "GET",
                        "/tunnels",
                        500,
                        json!({"code": "internal", "message": "raw core readback fail"}),
                    );
                });
            }
            "no_pubkey" => {
                let fake = h.fake.clone();
                let mut no_pk = proton_tunnel_json(
                    "t-p2eeee",
                    "MoveUnknown",
                    &old_pub,
                    &b64_key(2),
                    "203.0.113.20:51820",
                    true,
                    1000,
                );
                no_pk["publicKey"] = Value::Null;
                h.fake.on("PUT", "/tunnels/", move |_| {
                    fake.rule("GET", "/tunnels", 200, json!([no_pk.clone()]));
                });
            }
            _ => {}
        }
        let k2 = b64_key(2);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (
                    200,
                    json!({"Code": 1000, "UID": "u-mv", "AccessToken": "a-mv", "RefreshToken": "r-mv"})
                        .to_string(),
                )
            } else if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[
                        ("NL-FREE#1", "NL", "Amsterdam", 10, 0, 0, "203.0.113.10", &b64_key(1), 0),
                        ("JP-FREE#2", "JP", "Tokyo", 12, 0, 1, "203.0.113.20", &k2, 1),
                    ]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        let reads_before = req_count(&h, "GET", "/tunnels");
        let (s, v) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(req_count(&h, "PUT", "/tunnels"), 1, "{case_name}");
        // `connect` (1) + `load_and_save_servers` (1) + `move_proton_tunnels` (1) + readback (0 или 1).
        let expected_reads = if case_name == "definite" { 3 } else { 4 };
        assert_eq!(
            req_count(&h, "GET", "/tunnels") - reads_before,
            expected_reads,
            "{case_name}"
        );
        match case_name {
            "applied" => {
                assert_eq!(s, 200, "{v}");
                assert!(v.get("oldKeys").is_none(), "{v}");
                assert_eq!(
                    proton_disk_json(&h)["places"]["t-p2eeee"],
                    json!({"colo": "Tokyo", "endpoint": "203.0.113.20:51820", "since": 1_700_000_000})
                );
            }
            "silent" | "no_pubkey" => {
                assert_eq!((s, v["code"].as_str()), (502, Some("freevpn.outcome_unknown")), "{v}");
                assert_eq!(v["message"], KEY_MOVE_UNKNOWN);
                assert!(!v["message"].as_str().unwrap().contains("raw core"));
                let (_, st) = h.get("/api/m/freevpn/state").await;
                assert_eq!(st["protonMoveError"], KEY_MOVE_UNKNOWN);
                assert_eq!(st["protonMoveErrorCode"], "freevpn.outcome_unknown");
                assert_eq!(st["proton"]["oldKeys"], json!([old_pub]));
            }
            _ => {
                assert_eq!(
                    (s, v["code"].as_str()),
                    (502, Some("freevpn.tunnels_unavailable")),
                    "{case_name}: {v}"
                );
                let (_, st) = h.get("/api/m/freevpn/state").await;
                assert_eq!(st["proton"]["oldKeys"], json!([old_pub]));
                let want_move_code = if case_name == "definite" {
                    "freevpn.router_refused"
                } else {
                    "freevpn.tunnels_unavailable"
                };
                assert_eq!(st["protonMoveErrorCode"], want_move_code, "{case_name}: {st}");
            }
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B77, B78 (#1493): `proton_create`, `proton_swap` и `move_proton_tunnels` отпускают `op_lock`
// на время записи в ядро под стражем занятости: конкурирующие ручные запросы Proton сразу
// получают 409 `freevpn.conflict`, а `POST /config` и `tunnel.deleted` не ждут ядро; при удалении
// туннеля во время `PUT` осиротевшего `places`/`protonTunnels` не остаётся.
#[tokio::test]
async fn proton_core_write_releases_op_lock_and_busy_guard_returns_immediate_409() {
    // Часть 1: ручной `proton_swap` удерживает `PUT /tunnels/t-p2ffff`.
    {
        let mut h = H::with_clock("fv-p-busy-swap", 1_700_000_000).await;
        let acct = sample_free_proton(116, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let pub_k = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2ffff".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun = proton_tunnel_json(
            "t-p2ffff",
            "BusySwap",
            &pub_k,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun]));
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        let mut core = SilentCore::install(&mut h);
        core.hold("PUT /tunnels/t-p2ffff");

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;

        let _held_req = h
            .send_and_hold(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2ffff",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        recv_timeout(&mut core.held, "удержание PUT /tunnels/t-p2ffff").await;

        // Конкурирующие ручные запросы Proton сразу получают 409, не ожидая ядра.
        for (path, body) in [
            (
                "/api/m/freevpn/apply",
                json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2ffff",
                    "endpoint": "203.0.113.20:51820"
                }),
            ),
            ("/api/m/freevpn/proton/connect", json!({})),
            ("/api/m/freevpn/proton/refresh", json!({})),
            ("/api/m/freevpn/proton/import", json!({"confs": []})),
            ("/api/m/freevpn/proton/delete", json!({})),
        ] {
            let (s, v) = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, h.post(path, &body))
                .await
                .unwrap_or_else(|_| panic!("{path} ждёт ответа ядра вместо 409"));
            assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.conflict")), "{path}: {v}");
        }

        // `op_lock` отпущен: `POST /config` и `CoreEvent::TunnelDeleted` проходят сразу.
        let (s_cfg, v_cfg) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"})),
        )
        .await
        .expect("POST /config не должен ждать PUT Proton");
        assert_eq!((s_cfg, &v_cfg["scanInterface"]), (200, &json!("eth3")));

        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p2ffff".parse().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_deleted").await;

        // Отпускаем PUT: для удалённого туннеля не остаётся `places`.
        core.hold("-");
        core.release.notify_waiters();
        wait_event_reason(&mut ev_rx, "apply_swap").await;
        let disk = proton_disk_json(&h);
        assert!(disk.get("places").is_none(), "осиротевший places: {disk}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 2: фоновый `move_proton_tunnels` в `proton_worker` удерживает `PUT /tunnels/t-p2gggg`.
    {
        let mut h = H::with_clock("fv-p-busy-move", 1_700_000_000).await;
        let mut acct = sample_free_proton(117, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let (_, old_pub) = keypair_from_secret_bytes([118u8; 32]);
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p2gggg".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun = proton_tunnel_json(
            "t-p2gggg",
            "BusyMove",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun.clone()]));
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        apply_proton_puts(&h, json!([tun]));
        let mut core = SilentCore::install(&mut h);
        core.hold("PUT /tunnels/t-p2gggg");

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        recv_timeout(&mut core.held, "удержание PUT /tunnels/t-p2gggg в worker").await;

        let (s_sw, v_sw) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2gggg",
                    "endpoint": "203.0.113.20:51820"
                }),
            ),
        )
        .await
        .expect("ручной swap не должен ждать PUT воркера");
        assert_eq!((s_sw, v_sw["code"].as_str()), (409, Some("freevpn.conflict")), "{v_sw}");

        let (s_cfg, _) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"})),
        )
        .await
        .expect("POST /config не должен ждать PUT воркера");
        assert_eq!(s_cfg, 200);

        core.hold("-");
        core.release.notify_waiters();
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;
        assert_eq!(
            proton_disk_json(&h)["places"]["t-p2gggg"],
            json!({"colo": "Amsterdam", "endpoint": "203.0.113.10:51820", "since": 1_700_000_000})
        );

        // После снятия стража ручная смена проходит штатно.
        let (s_ok, v_ok) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p2gggg",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!(s_ok, 200, "{v_ok}");
        assert_eq!(
            proton_disk_json(&h)["places"]["t-p2gggg"],
            json!({"colo": "Tokyo", "endpoint": "203.0.113.20:51820", "since": 1_700_000_000})
        );
        assert_eq!(m.stop().await, exit::OK);
    }

    // Часть 3: `proton_create` удерживает `POST /tunnels` — второй create получает 409, `config` проходит.
    {
        let mut h = H::with_clock("fv-p-busy-create", 1_700_000_000).await;
        let acct = sample_free_proton(119, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-p2hhhh"}));
        let mut core = SilentCore::install(&mut h);
        core.hold("POST /tunnels");

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let _held_cr = h
            .send_and_hold(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820",
                    "name": "BusyCreate"
                }),
            )
            .await;
        recv_timeout(&mut core.held, "удержание POST /tunnels").await;

        let (s_dup, v_dup) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.20:51820",
                    "name": "BusyCreate2"
                }),
            ),
        )
        .await
        .expect("второй create не должен ждать POST /tunnels");
        assert_eq!((s_dup, v_dup["code"].as_str()), (409, Some("freevpn.conflict")), "{v_dup}");

        let (s_cfg, _) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"})),
        )
        .await
        .expect("POST /config не должен ждать POST /tunnels Proton");
        assert_eq!(s_cfg, 200);

        core.hold("-");
        core.release.notify_waiters();
        wait_event_reason(&mut ev_rx, "apply_create").await;
        assert_eq!(
            proton_disk_json(&h)["places"]["t-p2hhhh"],
            json!({"colo": "Amsterdam", "endpoint": "203.0.113.10:51820", "since": 1_700_000_000})
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

/// Регрессии по замечаниям владельца `8032794573` и аудиту `rev1492d`:
/// 1) изоляция `get-warp` (ручные `proton_create`/`proton_swap` -> `409 scanner_busy`, фоновый
///    перевод `oldKeys` ждёт конца `get-warp` без 409; WARP `find_created_tunnel` не крадёт
///    конкурирующий туннель ProtonVPN);
/// 2) ручная правка ключа/сервера туннеля пользователем без `protonTunnels`: перевод ключа не
///    переписывает чужую настройку, `POST /proton/delete` проходит;
/// 3) частичное автопродление (сертификат обновлён, `/logicals` упал): по следующей причине
///    догружается только `/logicals`, обновляется список серверов и снимается `protonError`;
/// 4) `needKey` на диске удерживает запрет автопродления после перезапуска модуля;
/// 5) при отказе ядра `IfaceChanged` пропускается без угадывания имени WAN;
/// 6) ожидающий на `proton_lock` ручной запрос немедленно получает 409 при входе в `core_write`.
#[tokio::test]
async fn proton_review_8032794573_mandatory_and_audit_regressions() {
    // 1. Изоляция `get-warp`: `proton_create`/`proton_swap` получают `409 scanner_busy`, а фоновый
    //    `move_proton_tunnels` дожидается завершения `get-warp` и затем переводит туннель.
    {
        let mut h = H::with_clock("fv-p-gw-iso", 1_700_000_000).await;
        let clean_acct = sample_free_proton(121, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let p_pub = clean_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(sample_warp_account(120)),
                owned: vec!["t-p3gwma".to_owned()],
                proton: Some(clean_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun_cur = proton_tunnel_json(
            "t-p3gwma",
            "ProtonWaitGw",
            &p_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun_cur]));
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-p3gwwa"}));
        mock_pppoe0_wan(&h);

        let started_fifo = h.d.join("gw-started.fifo");
        assert!(Command::new("mkfifo").arg(&started_fifo).status().unwrap().success());
        let _start_rw = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&started_fifo)
            .unwrap();
        h.install_fake_warpscout(&format!(
            "#!/bin/sh\ncat >/dev/null\nprintf 'GO\\n' > '{}'\nexec sleep 30\n",
            started_fifo.display(),
        ));

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let _ = h.wait_worker_pass(1).await;

        let (s_gw, v_gw) = h
            .post(
                "/api/m/freevpn/get-warp/start",
                &json!({"endpoints": ["162.159.192.1:2408"], "reuseAccount": true}),
            )
            .await;
        assert_eq!(s_gw, 200, "{v_gw}");
        let sf = started_fifo.clone();
        tokio::task::spawn_blocking(move || {
            use std::io::BufRead;
            let mut r = std::io::BufReader::new(std::fs::File::open(sf).unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
        })
        .await
        .unwrap();

        // Пока идёт `get-warp`, ручные `proton_create` и `proton_swap` получают `409 scanner_busy`.
        let (s_pc, v_pc) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "create",
                    "mode": "kernel",
                    "endpoint": "203.0.113.10:51820",
                    "name": "BlockedByGw"
                }),
            )
            .await;
        assert_eq!((s_pc, v_pc["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v_pc}");

        let (s_ps, v_ps) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p3gwma",
                    "endpoint": "203.0.113.20:51820"
                }),
            )
            .await;
        assert_eq!((s_ps, v_ps["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v_ps}");

        // Останавливаем `get-warp` штатным `/get-warp/stop` (не уходим во 2-й запуск masking).
        let (s_stop, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
        assert_eq!(s_stop, 200);
        wait_event_reason(&mut ev_rx, "get_warp_finished").await;
        assert_eq!(m.stop().await, exit::OK);
    }

    // 1b (Аудит2 P1 #1): автозамена мёртвой сессии во время активной «Получить WARP»
    // сохраняет новый ключ, отпускает `proton_lock` (ручной `POST /apply` сразу получает
    // `409 scanner_busy`, не вися на замке), а шаг 3 (`maintain_move_old_keys`) ждёт конца
    // `get-warp` без замка и переводит туннель после её завершения.
    {
        let mut h = H::with_clock("fv-p-gw-bgwait", 1_700_000_000).await;
        let mut acct = sample_free_proton(123, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        let old_pub = acct.public_key.clone();
        acct.cert_expires_unix = 1_700_600_000;
        acct.cert_refresh_unix = 1_700_500_000;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(sample_warp_account(124)),
                owned: vec!["t-p3bgwa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun_old = proton_tunnel_json(
            "t-p3bgwa",
            "ProtonBgWait",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun_old.clone()]));
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        apply_proton_puts(&h, json!([tun_old]));
        mock_pppoe0_wan(&h);

        let started_fifo = h.d.join("gw2-started.fifo");
        assert!(Command::new("mkfifo").arg(&started_fifo).status().unwrap().success());
        let _start_rw = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&started_fifo)
            .unwrap();
        h.install_fake_warpscout(&format!(
            "#!/bin/sh\ncat >/dev/null\nprintf 'GO\\n' > '{}'\nexec sleep 30\n",
            started_fifo.display(),
        ));

        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            let uid = req["headers"]["x-pm-uid"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") && uid == "uid-seed" {
                (401, json!({"Code": 401, "Error": "dead"}).to_string())
            } else if url.ends_with("/auth/v4/refresh") {
                (400, json!({"Code": 10013, "Error": "dead"}).to_string())
            } else if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "uid-bgw", "AccessToken": "at-bgw", "RefreshToken": "rt-bgw"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") && uid == "uid-bgw" {
                (200, json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let _ = h.wait_worker_pass(1).await;

        let (s_gw, v_gw) = h
            .post(
                "/api/m/freevpn/get-warp/start",
                &json!({"endpoints": ["162.159.192.1:2408"], "reuseAccount": true}),
            )
            .await;
        assert_eq!(s_gw, 200, "{v_gw}");
        let sf = started_fifo.clone();
        tokio::task::spawn_blocking(move || {
            use std::io::BufRead;
            let mut r = std::io::BufReader::new(std::fs::File::open(sf).unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
        })
        .await
        .unwrap();

        // Пока идёт `get-warp`, сдвигаем часы и будим воркер: шаг 2 регистрирует новый ключ,
        // публикует `proton_connected` и ОТПУСКАЕТ `proton_lock` до ожидания `get-warp`.
        h.set_clock(1_700_550_000);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_connected").await;
        assert_eq!(
            req_count(&h, "PUT", "/tunnels"),
            0,
            "перевод туннеля не должен начинаться, пока идёт get-warp"
        );
        // `proton_lock` отпущен: ручной `POST /apply` Proton не висит, а сразу получает 409!
        let (s_fast, v_fast) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p3bgwa",
                    "endpoint": "203.0.113.10:51820"
                }),
            ),
        )
        .await
        .expect("proton_lock не должен удерживаться во время ожидания get-warp");
        assert_eq!(
            (s_fast, v_fast["code"].as_str()),
            (409, Some("freevpn.scanner_busy")),
            "{v_fast}"
        );
        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert!(st_mid.get("protonMoveError").is_none(), "{st_mid}");
        assert_eq!(st_mid["proton"]["oldKeys"], json!([old_pub]));

        // Останавливаем `get-warp`: шаг 3 просыпается и переводит `t-p3bgwa` без 409.
        let (s_stop, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
        assert_eq!(s_stop, 200);
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;
        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(st_done["proton"].get("oldKeys").is_none(), "{st_done}");
        assert!(st_done.get("protonMoveError").is_none(), "{st_done}");
        assert_eq!(req_count(&h, "PUT", "/tunnels"), 1);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 1d (Аудит2 P1 #1): `refresh_proton(by_user = false)` загружает пустой список `/logicals`
    // при `oldKeys` во время активной «Получить WARP» — НЕ вызывает `PUT` до конца `get-warp`
    // и не держит `proton_lock`, а после конца `get-warp` шаг 3 переводит туннель.
    {
        let mut h = H::with_clock("fv-p-gw-refwait", 1_700_000_000).await;
        let mut acct = sample_free_proton(137, 1_700_600_000, 1_700_500_000, 0);
        let (_, old_pub) = keypair_from_secret_bytes([138u8; 32]);
        acct.servers.clear();
        acct.old_keys = vec![old_pub.clone()];
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(sample_warp_account(139)),
                owned: vec!["t-p3rfwa".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun_old = proton_tunnel_json(
            "t-p3rfwa",
            "ProtonRefWait",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun_old.clone()]));
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        apply_proton_puts(&h, json!([tun_old]));
        mock_pppoe0_wan(&h);

        let started_fifo = h.d.join("gw3-started.fifo");
        assert!(Command::new("mkfifo").arg(&started_fifo).status().unwrap().success());
        let _start_rw = std::fs::OpenOptions::new()
            .read(true)
            .write(true)
            .open(&started_fifo)
            .unwrap();
        h.install_fake_warpscout(&format!(
            "#!/bin/sh\ncat >/dev/null\nprintf 'GO\\n' > '{}'\nexec sleep 30\n",
            started_fifo.display(),
        ));

        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if online_in.load(Ordering::SeqCst) == 0 {
                return (503, json!({"Code": 503, "Error": "offline"}).to_string());
            }
            if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;

        let (s_gw, v_gw) = h
            .post(
                "/api/m/freevpn/get-warp/start",
                &json!({"endpoints": ["162.159.192.1:2408"], "reuseAccount": true}),
            )
            .await;
        assert_eq!(s_gw, 200, "{v_gw}");
        let sf = started_fifo.clone();
        tokio::task::spawn_blocking(move || {
            use std::io::BufRead;
            let mut r = std::io::BufReader::new(std::fs::File::open(sf).unwrap());
            let mut line = String::new();
            r.read_line(&mut line).unwrap();
        })
        .await
        .unwrap();

        // Пока идёт `get-warp`, приходит WAN: `refresh_proton` загружает `/logicals` и публикует
        // `proton_refreshed`, НО не трогает ядро (`PUT == 0`) и отпускает `proton_lock`.
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert_eq!(req_count(&h, "PUT", "/tunnels"), 0);
        let (s_fast, v_fast) = tokio::time::timeout(
            common::TEST_WAIT_TIMEOUT,
            h.post(
                "/api/m/freevpn/apply",
                &json!({
                    "provider": "proton",
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-p3rfwa",
                    "endpoint": "203.0.113.10:51820"
                }),
            ),
        )
        .await
        .expect("proton_lock должен быть свободен при ожидании get-warp");
        assert_eq!((s_fast, v_fast["code"].as_str()), (409, Some("freevpn.scanner_busy")));

        let (s_stop, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
        assert_eq!(s_stop, 200);
        wait_event_reason(&mut ev_rx, "proton_tunnels_moved").await;
        assert_eq!(req_count(&h, "PUT", "/tunnels"), 1);
        let (_, st_done) = h.get("/api/m/freevpn/state").await;
        assert!(st_done["proton"].get("oldKeys").is_none(), "{st_done}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 1c (Аудит #1 P0): WARP `find_created_tunnel` и стартовый `converge` (`reconcile_pending_create`)
    // никогда не захватывают конкурирующий туннель ProtonVPN с `createdBy: "freevpn"`.
    {
        let h = H::with_clock("fv-p-no-hijack", 1_700_000_000).await;
        let p_acct = sample_free_proton(125, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let p_pub = p_acct.public_key.clone();
        let mut warp_pending = sample_warp_account(126);
        warp_pending.id = "warp-pending-temp".to_owned();
        warp_pending.token = "tok-pending-temp".to_owned();
        warp_pending.token_origin = TokenOrigin::Official;
        let data = ModuleData {
            proton: Some(p_acct),
            pending_create: Some(awgm_mod_freevpn::data::PendingCreate {
                account: warp_pending.clone(),
                temp_created: true,
            }),
            ..ModuleData::default()
        };
        let proton_tun = proton_tunnel_json(
            "t-p3hija",
            "ProtonConcurrent",
            &p_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        let snap = SnapshotDir::from_core(
            serde_json::from_value(json!([proton_tun.clone()])).unwrap(),
            &data,
        );
        assert!(snap.tunnels()[0].is_proton);
        assert!(
            snap.find_created_tunnel(&BTreeSet::new(), &warp_pending.peer_public_key)
                .is_none(),
            "WARP find_created_tunnel не имеет права захватывать туннель ProtonVPN"
        );
        std::fs::write(h.data(), serde_json::to_vec_pretty(&data).unwrap()).unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([proton_tun]));
        let m = h.started().await;
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.pending_create.is_none(), "pendingCreate должен быть сведён при старте");
        assert!(
            disk.tunnel_accounts.is_empty(),
            "туннель ProtonVPN не должен попадать в WARP tunnelAccounts: {:?}",
            disk.tunnel_accounts
        );
        assert!(
            disk.pending_retire.iter().any(|a| a.id == "warp-pending-temp"),
            "несозданный временный WARP-аккаунт должен уйти в pendingRetire: {:?}",
            disk.pending_retire
        );
        let t = proton_target_of(&h, "t-p3hija").await;
        assert_eq!((&t["isProton"], &t["isWarp"]), (&json!(true), &json!(false)));
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2 (Обязательно #2): человек вручную сменил ключ и сервер в туннеле ProtonVPN — без
    // `protonTunnels` туннель больше не считается ProtonVPN, смена ключа его не переписывает,
    // а `POST /proton/delete` проходит с 200.
    {
        let mut h = H::with_clock("fv-p-manual-edit", 1_700_000_000).await;
        let acct = sample_free_proton(127, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p3mana".to_owned()],
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let (_, user_custom_pub) = keypair_from_secret_bytes([128u8; 32]);
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([proton_tunnel_json(
                "t-p3mana",
                "UserRepurposed",
                &user_custom_pub,
                &b64_key(129),
                "198.51.100.88:51820",
                true,
                0
            )]),
        );
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-man", "AccessToken": "a-man", "RefreshToken": "r-man"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let m = h.started().await;
        let t = proton_target_of(&h, "t-p3mana").await;
        assert_eq!(t["isProton"], false, "туннель с чужим ключом не должен быть isProton: {t}");

        let (s_rot, v_rot) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
        assert_eq!(s_rot, 200, "{v_rot}");
        assert_eq!(
            req_count(&h, "PUT", "/tunnels"),
            0,
            "смена ключа не должна переписывать туннель, перенастроенный пользователем"
        );

        let (s_del, v_del) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
        assert_eq!(s_del, 200, "удаление аккаунта Proton должно проходить: {v_del}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3 (Обязательно #4): частичное автопродление — сертификат обновился, но `/vpn/v1/logicals`
    // упал с 503 при непустом старом списке серверов. По следующей причине воркер догружает ТОЛЬКО
    // `/logicals` (без повторного `/certificate`), обновляет серверы и снимает `protonError`.
    {
        let mut h = H::with_clock("fv-p-part-log", 1_700_600_100).await;
        let acct = sample_free_proton(130, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        assert!(!acct.servers.is_empty());
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let log_calls = Arc::new(AtomicUsize::new(0));
        let cert_in = cert_calls.clone();
        let log_in = log_calls.clone();
        let k9 = b64_key(9);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_in.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                let n = log_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (503, json!({"Code": 503, "Error": "logicals down"}).to_string())
                } else {
                    (
                        200,
                        sample_logicals_json(&[(
                            "CH-FREE#9",
                            "CH",
                            "Zurich",
                            5,
                            0,
                            1,
                            "203.0.113.99",
                            &k9,
                            1,
                        )]),
                    )
                }
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(cert_calls.load(Ordering::SeqCst), 1);
        assert_eq!(log_calls.load(Ordering::SeqCst), 1);
        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert!(
            st_mid["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("Ключ продлён, список серверов обновить не удалось"),
            "{st_mid}"
        );
        assert_eq!(
            st_mid["protonErrorCode"],
            PROTON_ERR_SERVERS_REFRESH_FAILED,
            "{st_mid}"
        );
        assert_eq!(st_mid["proton"]["certExpiresUnix"], 1_701_200_000i64);

        // По следующей причине WAN воркер догружает только `/logicals` и снимает `protonError`.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_idle().await;
        assert_eq!(
            cert_calls.load(Ordering::SeqCst),
            1,
            "сертификат уже обновлён — повторный /certificate не нужен"
        );
        assert_eq!(log_calls.load(Ordering::SeqCst), 2);
        let (_, st_ok) = h.get("/api/m/freevpn/state").await;
        assert!(st_ok.get("protonError").is_none(), "ошибка обязана сняться: {st_ok}");
        assert!(
            st_ok.get("protonErrorCode").is_none(),
            "код ошибки обязан сняться: {st_ok}"
        );
        assert_eq!(st_ok["proton"]["servers"][0]["endpoint"], "203.0.113.99:51820");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 4 (Тесты #1): `needKey` на диске удерживает запрет автопродления после перезапуска модуля
    // (когда in-memory `no_auto` сброшен).
    {
        let mut h = H::with_clock("fv-p-needkey-rst", 1_700_600_100).await;
        let mut acct = sample_free_proton(131, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        acct.need_key = "ключ больше не действует — нажмите «Сменить ключ»".to_owned();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);
        let fs = FetchServer::install(&mut h, move |req| {
            panic!("при needKey на диске после перезапуска запросов быть не должно: {req}");
        });

        let m = h.started().await;
        let p1 = h.wait_worker_pass(1).await;
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(
            st["protonError"],
            "ключ больше не действует — нажмите «Сменить ключ»"
        );
        assert_eq!(st["protonErrorCode"], PROTON_ERR_NEED_KEY);
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::Connected {
            core_version: awgm_proto::VERSION.to_owned(),
            instance_id: "fake".to_owned(),
        });
        let _ = h.wait_worker_pass(p1 + 1).await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), 0);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 5 (Мелочи #1): если ядро не ответило на `GET /tunnels` при `IfaceChanged`, событие
    // пропускается без угадывания имени WAN по префиксу.
    {
        let mut h = H::with_clock("fv-p-no-wan-guess", 1_700_600_100).await;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(sample_free_proton(
                    132,
                    1_700_600_000,
                    1_700_513_600,
                    1_700_000_000,
                )),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let fs = FetchServer::install(&mut h, move |_req| {
            if online_in.load(Ordering::SeqCst) == 0 {
                (503, json!({"Code": 503, "Error": "offline"}).to_string())
            } else {
                panic!("при недоступном ядре IfaceChanged PPPoE0 не должен будить повтор");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(fs.calls().len(), 1);

        // Ядро отказывает в `/tunnels` — `IfaceChanged PPPoE0` должен быть пропущен.
        online.store(1, Ordering::SeqCst);
        h.fake.rule("GET", "/tunnels", 500, json!({"code": "internal", "message": "down"}));
        let mut tun_hits = h.hits("GET", "/tunnels");
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        recv_timeout(&mut tun_hits, "первый IfaceChanged при 500 /tunnels").await;
        recv_timeout(&mut tun_hits, "второй IfaceChanged (первый уже обработан)").await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(fs.calls().len(), 1);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 6 (Аудит #11): ручной запрос, УЖЕ ждущий `proton_lock` в `spawn_proton_op`, немедленно
    // получает `409 freevpn.conflict`, как только активная операция входит в `begin_core_write()`.
    {
        let mut h = H::with_clock("fv-p-sel-409", 1_700_000_000).await;
        let old_acct = sample_free_proton(133, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let old_pub = old_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-p3sela".to_owned()],
                proton: Some(old_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let tun_old = proton_tunnel_json(
            "t-p3sela",
            "SelectWait",
            &old_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule("GET", "/tunnels", 200, json!([tun_old.clone()]));
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        apply_proton_puts(&h, json!([tun_old]));
        let mut core = SilentCore::install(&mut h);
        core.hold("PUT /tunnels/t-p3sela");

        let (cert_tx, mut cert_rx) = mpsc::unbounded_channel::<()>();
        let gate = Gate::new();
        let gate_in = gate.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
                (200, json!({"Code": 1000, "UID": "u-sel", "AccessToken": "a-sel", "RefreshToken": "r-sel"}).to_string())
            } else if url.ends_with("/vpn/v1/certificate") {
                let _ = cert_tx.send(());
                gate_in.wait();
                (200, json!({"Code": 1000, "ExpirationTime": 1_700_700_000i64, "RefreshTime": 1_700_600_000i64}).to_string())
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let _gate_guard = gate.guard();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let _first = h.send_and_hold("/api/m/freevpn/proton/connect", &json!({})).await;
        recv_timeout(&mut cert_rx, "connect занял proton_lock в /certificate").await;

        // Второй запрос встаёт в очередь `spawn_proton_op` (`tokio::select!`) ДО `begin_core_write()`.
        let sock2 = h.sock();
        let queued_task = tokio::spawn(async move {
            let s = tokio::net::UnixStream::connect(sock2).await.unwrap();
            let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
                .await
                .unwrap();
            tokio::spawn(conn);
            let req = hyper::Request::builder()
                .method("POST")
                .uri("/api/m/freevpn/proton/delete")
                .header("host", "localhost")
                .header("content-type", "application/json")
                .header(awgm_proto::HEADER_CORE_VERSION, awgm_proto::VERSION)
                .body(Full::new(Bytes::from_static(b"{}")))
                .unwrap();
            let resp = tx.send_request(req).await.unwrap();
            let st = resp.status().as_u16();
            let b = resp.into_body().collect().await.unwrap().to_bytes();
            let v: Value = serde_json::from_slice(&b).unwrap();
            (st, v)
        });
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        assert!(!queued_task.is_finished(), "второй запрос должен ждать proton_lock до core_write");

        // Отпускаем `/certificate` -> `connect` доходит до удержанного `PUT /tunnels/t-p3sela`:
        // `begin_core_write()` немедленно будит `select!` и возвращает второму запросу `409`.
        gate.release();
        recv_timeout(&mut core.held, "удержание PUT /tunnels/t-p3sela").await;
        let (s2, v2) = tokio::time::timeout(common::TEST_WAIT_TIMEOUT, queued_task)
            .await
            .expect("ожидающий запрос должен сразу получить 409 при входе в core_write")
            .unwrap();
        assert_eq!((s2, v2["code"].as_str()), (409, Some("freevpn.conflict")), "{v2}");

        core.hold("-");
        core.release.notify_waiters();
        wait_event_reason(&mut ev_rx, "proton_connected").await;
        assert_eq!(m.stop().await, exit::OK);
    }

    // 7 (Аудит2 P1 #2): при висящей ошибке `protonError` (без `oldKeys`) удаление постороннего
    // туннеля и удаление собственного WARP-туннеля НЕ будят автопродление ProtonVPN, тогда как
    // удаление наблюдаемого туннеля ProtonVPN — будит.
    {
        let mut h = H::with_clock("fv-p-del-filter", 1_700_600_100).await;
        let p_acct = sample_free_proton(140, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        let p_pub = p_acct.public_key.clone();
        let warp_acct = sample_warp_account(141);
        let warp_pub = warp_acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(warp_acct),
                owned: vec!["t-p3wrpa".to_owned(), "t-p3prta".to_owned()],
                proton: Some(p_acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let warp_tun = proton_tunnel_json(
            "t-p3wrpa",
            "OwnedWarp",
            &warp_pub,
            WARP_PEER_PUBLIC_KEY,
            "162.159.192.1:2408",
            true,
            0,
        );
        let proton_tun = proton_tunnel_json(
            "t-p3prta",
            "OwnedProton",
            &p_pub,
            &b64_key(1),
            "203.0.113.10:51820",
            true,
            1000,
        );
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([
                warp_tun,
                proton_tun,
                other_running_tunnel_json("t-p3frna"),
            ]),
        );

        let online = Arc::new(AtomicUsize::new(0));
        let online_in = online.clone();
        let k1 = b64_key(1);
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if online_in.load(Ordering::SeqCst) == 0 {
                return (503, json!({"Code": 503, "Error": "offline"}).to_string());
            }
            if url.ends_with("/vpn/v1/certificate") {
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": 1_701_200_000i64, "RefreshTime": 1_701_100_000i64})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (200, sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]))
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(fs.calls().len(), 1);

        // Включаем API, но удаляем сначала чужой туннель, затем свой WARP — 0 лишних повторов!
        online.store(1, Ordering::SeqCst);
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p3frna".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_deleted").await;
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p3wrpa".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "tunnel_deleted").await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(
            fs.calls().len(),
            1,
            "удаление чужого и WARP-туннеля не должно будить автопродление ProtonVPN"
        );

        // Удаление наблюдаемого туннеля ProtonVPN — будит и продлевает сертификат.
        h.fake.emit(CoreEvent::TunnelDeleted {
            id: "t-p3prta".parse::<TunnelId>().unwrap(),
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        assert!(fs.calls().len() >= 3);
        assert_eq!(m.stop().await, exit::OK);
    }
}

/// Тесты `8032794573` (Тесты #3 и #4) и `audit2.md` (P2 #3 и #4):
/// 1) `proton_worker` с настоящими системными часами (без `H::with_clock`) проходит проход 1
///    вхолостую (0 вызовов `/certificate`), взводит реальный `timerfd` и просыпается по сроку;
/// 2) `watch_clock_set_target` возвращает `None` при RTC >= `KTIME_SAFE_MAX_SECS - 60` (без spin);
/// 3) `Code: 401` при HTTP 200 не запускает `/auth/v4/refresh`;
/// 4) один и тот же адрес сервера в двух записях `logicals` (`Status: 0` и `Status: 1`) в обоих
///    порядках не считается снятым и попадает в список серверов.
#[tokio::test]
async fn proton_review_8032794573_real_clock_timerfd_and_parser_edges() {
    // 1. Настоящие системные часы (`H::new`, `custom_clock = false`): сперва ставим `FetchServer`,
    //    затем фиксируем `now_real + 2`, убеждаемся что проход 1 завершился с 0 вызовов (взвёл
    //    реальный `timerfd`), и только затем `timerfd` будит автопродление.
    {
        let mut h = H::new("fv-p-real-tfd").await;
        let cert_calls = Arc::new(AtomicUsize::new(0));
        let cert_in = cert_calls.clone();
        let new_exp_box = Arc::new(Mutex::new(0i64));
        let new_exp_in = new_exp_box.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_in.fetch_add(1, Ordering::SeqCst);
                let exp = *new_exp_in.lock().unwrap();
                (
                    200,
                    json!({"Code": 1000, "ExpirationTime": exp, "RefreshTime": exp - 86_400})
                        .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[("NL-FREE#1", "NL", "Amsterdam", 10, 0, 1, "203.0.113.10", &k1, 1)]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });
        let now_real = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        let new_exp = now_real + 604_800;
        *new_exp_box.lock().unwrap() = new_exp;
        let acct = sample_free_proton(134, now_real + 3600, now_real + 2, now_real);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let p1 = h.wait_worker_pass(1).await;
        assert_eq!(
            cert_calls.load(Ordering::SeqCst),
            0,
            "проход 1 обязан завершиться вхолостую и взвести timerfd до дедлайна"
        );
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_pass(p1 + 1).await;
        assert_eq!(cert_calls.load(Ordering::SeqCst), 1);
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["proton"]["certExpiresUnix"], new_exp);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 1b (Аудит2 P2 #3): защита от 100% CPU busy-spin при сбитом RTC >= 2100-01-01.
    #[cfg(target_os = "linux")]
    {
        use awgm_mod_freevpn::proton_http::watch_clock_set_target;

        let normal = watch_clock_set_target(1_700_000_000).expect("normal target");
        assert!(normal > 1_700_000_000);
        assert!(watch_clock_set_target(4_102_444_800).is_none());
        assert!(watch_clock_set_target(i64::MAX).is_none());
    }

    // 2. `HTTP 200` с `Code: 401` НЕ запускает `/auth/v4/refresh` (только HTTP 401 обновляет токен).
    {
        let mut h = H::with_clock("fv-p-code401-200", 1_700_000_000).await;
        let acct = sample_free_proton(135, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                (200, json!({"Code": 401, "Error": "code 401 with http 200"}).to_string())
            } else {
                panic!("при HTTP 200 + Code 401 не должен вызываться {url}");
            }
        });
        let m = h.started().await;
        let (st, v) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(st, 502, "HTTP 200 + Code 401 обязан вернуть ошибку: {v}");
        assert_eq!(fs.calls().len(), 1);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. Один IP-адрес в двух записях `logicals` (`Status: 0` и `Status: 1`) в обоих порядках:
    //    адрес не попадает в `down_endpoints` и включается в рабочий список серверов.
    {
        let k_live = b64_key(136);
        let watched = BTreeSet::from(["203.0.113.55:51820".to_owned()]);
        for rows in [
            [
                ("NL-FREE#DOWN", "NL", "Amsterdam", 10, 0, 0, "203.0.113.55", k_live.as_str(), 0),
                ("NL-FREE#UP", "NL", "Amsterdam", 15, 0, 1, "203.0.113.55", k_live.as_str(), 1),
            ],
            [
                ("NL-FREE#UP", "NL", "Amsterdam", 15, 0, 1, "203.0.113.55", k_live.as_str(), 1),
                ("NL-FREE#DOWN", "NL", "Amsterdam", 10, 0, 0, "203.0.113.55", k_live.as_str(), 0),
            ],
        ] {
            let body = sample_logicals_json(&rows);
            let parsed = stream_parse_free_servers(200, &body, &watched).unwrap();
            assert!(
                !parsed.down_endpoints.contains("203.0.113.55:51820"),
                "адрес с хотя бы одной рабочей записью не должен считаться снятым: {parsed:?}"
            );
            assert_eq!(parsed.servers.len(), 1);
            assert_eq!(parsed.servers[0].endpoint, "203.0.113.55:51820");
            assert_eq!(parsed.servers[0].name, "NL-FREE#UP");
        }
    }
}

/// Регрессии по `issuecomment-8066167843`:
/// 1) `proton_create` сохраняет отпечаток собранной модулем маскировки (`d.set_mask`), поэтому в
///    `GET /targets` у туннеля ProtonVPN `generated: true`, а при `signatureProfile: "custom"` —
///    `generated: false`;
/// 2) спешащие часы не съедают попытку продления: срок 1700500000, часы 1700550000 → отказ →
///    часы исправлены на 1700400000 → наступает срок 1700500010 → продление выполняется; при этом
///    при отказе сертификата отдаётся `freevpn.proton_renew_failed` и фраза «Продление ключа не
///    удалось» (в отличие от `freevpn.proton_servers_refresh_failed`);
/// 3) `arm_realtime_timerfd` ставит `CLOCK_REALTIME` и `TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET`
///    (проверяется по `/proc/self/fdinfo/<fd>`: `clockid: 0`, `settime flags: 03`).
#[tokio::test]
async fn proton_review_8066167843_mask_clock_ahead_fdinfo_and_error_codes() {
    // 1. Отпечаток маскировки при создании туннеля ProtonVPN: `generated: true` для собранной
    //    модулем маскировки и `generated: false` для пользовательской (`custom`).
    for (case_name, tunnel_id, custom_awg, want_generated) in [
        ("generated", "t-p4mska", None, true),
        (
            "custom",
            "t-p4mskb",
            Some(json!({
                "signatureProfile": "custom",
                "jc": 4,
                "jmin": 10,
                "jmax": 20,
                "i1": "<b 0102>"
            })),
            false,
        ),
    ] {
        let h = H::with_clock(&format!("fv-p-mask-{case_name}"), 1_700_000_000).await;
        let acct = sample_free_proton(142, 1_700_600_000, 1_700_500_000, 1_700_000_000);
        let pub_k = acct.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule("POST", "/tunnels", 201, json!({"id": tunnel_id}));

        let fake = h.fake.clone();
        let pub_in = pub_k.clone();
        h.fake.on("POST", "/tunnels", move |rec| {
            let mut tun = proton_tunnel_json(
                tunnel_id,
                "ProtonMask",
                &pub_in,
                &b64_key(1),
                "203.0.113.10:51820",
                true,
                1000,
            );
            tun["interface"]["awg"] = rec.body["interface"]["awg"].clone();
            fake.rule("GET", "/tunnels", 200, json!([tun]));
        });

        let m = h.started().await;
        let mut req_body = json!({
            "provider": "proton",
            "action": "create",
            "mode": "kernel",
            "endpoint": "203.0.113.10:51820",
            "name": "ProtonMask"
        });
        if let Some(awg) = custom_awg {
            req_body["awg"] = awg;
        }
        let (s_cr, v_cr) = h.post("/api/m/freevpn/apply", &req_body).await;
        assert_eq!(s_cr, 200, "{case_name}: {v_cr}");

        let (s_tgt, v_tgt) = h.get("/api/m/freevpn/targets").await;
        assert_eq!(s_tgt, 200, "{case_name}: {v_tgt}");
        let src = v_tgt["obfuscationSources"]
            .as_array()
            .unwrap()
            .iter()
            .find(|item| item["id"] == tunnel_id)
            .unwrap_or_else(|| panic!("{case_name}: нет туннеля {tunnel_id} в {v_tgt}"));
        assert_eq!(
            src["generated"],
            json!(want_generated),
            "{case_name}: {src}"
        );
        let disk = proton_disk_json(&h);
        if want_generated {
            assert!(
                !disk["masks"][tunnel_id].as_str().unwrap_or("").is_empty(),
                "{case_name}: отпечаток маскировки обязан быть на диске: {disk}"
            );
        } else {
            assert!(
                disk.get("masks").is_none(),
                "{case_name}: для custom маскировки отпечатка быть не должно: {disk}"
            );
        }
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. Спешащие часы не съедают попытку продления:
    //    cert_refresh_unix = 1700500000, часы 1700550000 -> отказ -> 1700400000 -> 1700500010.
    {
        let mut h = H::with_clock("fv-p-clock-ahead-reset", 1_700_550_000).await;
        let acct = sample_free_proton(143, 1_700_586_400, 1_700_500_000, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let cert_in = cert_calls.clone();
        let k1 = b64_key(1);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                let n = cert_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (503, json!({"Code": 503, "Error": "temporarily offline"}).to_string())
                } else {
                    (
                        200,
                        json!({
                            "Code": 1000,
                            "ExpirationTime": 1_701_200_000i64,
                            "RefreshTime": 1_701_100_000i64
                        })
                        .to_string(),
                    )
                }
            } else if url.contains("/vpn/v1/logicals") {
                (
                    200,
                    sample_logicals_json(&[(
                        "NL-FREE#1",
                        "NL",
                        "Amsterdam",
                        10,
                        0,
                        1,
                        "203.0.113.10",
                        &k1,
                        1,
                    )]),
                )
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let _ = h.wait_worker_pass(1).await;
        assert_eq!(cert_calls.load(Ordering::SeqCst), 1);

        let (_, st_fail) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_fail["protonErrorCode"], PROTON_ERR_RENEW_FAILED, "{st_fail}");
        assert!(
            st_fail["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("Продление ключа не удалось"),
            "{st_fail}"
        );

        // Часы поправились (до срока продления): отметка «уже пробовал» обязана сняться.
        h.set_clock(1_700_400_000);
        let _ = h.nudge_proton_worker().await;
        assert_eq!(cert_calls.load(Ordering::SeqCst), 1);

        // Наступил настоящий срок без нового внешнего события: продление обязано сработать.
        h.set_clock(1_700_500_010);
        let _ = h.nudge_proton_worker().await;
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_idle().await;
        assert_eq!(
            cert_calls.load(Ordering::SeqCst),
            2,
            "после исправления спешащих часов продление на настоящем сроке обязано выполниться"
        );
        let (_, st_ok) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_ok["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert!(st_ok.get("protonError").is_none(), "{st_ok}");
        assert!(st_ok.get("protonErrorCode").is_none(), "{st_ok}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. Проверка флага `TFD_TIMER_CANCEL_ON_SET` по `/proc/self/fdinfo/<fd>`:
    //    `clockid: 0` (`CLOCK_REALTIME`), `settime flags: 03` (`ABSTIME | CANCEL_ON_SET`).
    #[cfg(target_os = "linux")]
    {
        use std::os::fd::AsRawFd;

        use awgm_mod_freevpn::proton_http::{arm_realtime_timerfd, watch_clock_set_target};

        let now_real = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_secs() as i64;
        for target_sec in [
            now_real + 3600,
            watch_clock_set_target(now_real).expect("watch_clock_set_target"),
        ] {
            let owned = arm_realtime_timerfd(target_sec, 0).expect("arm_realtime_timerfd");
            let fdinfo = std::fs::read_to_string(format!("/proc/self/fdinfo/{}", owned.as_raw_fd()))
                .expect("read /proc/self/fdinfo/<fd>");
            let clockid = fdinfo
                .lines()
                .find_map(|l| l.strip_prefix("clockid:"))
                .map(str::trim)
                .unwrap_or_else(|| panic!("нет clockid в fdinfo:\n{fdinfo}"));
            assert_eq!(clockid, "0", "ожидается CLOCK_REALTIME (0):\n{fdinfo}");
            let raw_flags = fdinfo
                .lines()
                .find_map(|l| l.strip_prefix("settime flags:"))
                .map(str::trim)
                .unwrap_or_else(|| panic!("нет settime flags в fdinfo:\n{fdinfo}"));
            let flags = u32::from_str_radix(raw_flags, 8)
                .unwrap_or_else(|e| panic!("неверный octal settime flags {raw_flags:?}: {e}"));
            assert_eq!(
                flags, 0o3,
                "ожидается settime flags: 03 (TFD_TIMER_ABSTIME | TFD_TIMER_CANCEL_ON_SET), получено {raw_flags:?}:\n{fdinfo}"
            );
        }
    }
}

/// Регрессия P2 (частичный успех ручного `POST /api/m/freevpn/proton/refresh`):
/// 1) при висящем `needKey` (`freevpn.proton_need_key`) ручной `POST /proton/refresh` обновляет
///    сертификат, очищает `needKey` на диске, а при отказе `/vpn/v1/logicals`:
///    - публикует инвалидацию `freevpn.state` (`proton_refreshed`);
///    - заменяет устаревший `proton_need_key` на `freevpn.proton_servers_refresh_failed` и фразу
///      «Ключ продлён, список серверов обновить не удалось»;
///    - не уходит в немедленный автоповтор без новой причины;
///    - по следующей целевой причине (WAN) догружает только `/logicals` (без повторного
///      `/certificate`) и снимает `protonError`/`protonErrorCode`;
/// 2) то же при предшествующем в памяти `freevpn.proton_renew_failed` после сбоя автопродления.
#[tokio::test]
async fn proton_manual_partial_refresh_updates_state_code_invalidation_and_auto_recovery() {
    // 1. Исходное состояние: сохранённый `needKey` (`freevpn.proton_need_key`).
    {
        let mut h = H::with_clock("fv-p-man-part-needkey", 1_700_600_100).await;
        let mut acct = sample_free_proton(144, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        acct.need_key = "ключ больше не действует — нажмите «Сменить ключ»".to_owned();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let log_calls = Arc::new(AtomicUsize::new(0));
        let cert_in = cert_calls.clone();
        let log_in = log_calls.clone();
        let k9 = b64_key(9);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                cert_in.fetch_add(1, Ordering::SeqCst);
                (
                    200,
                    json!({
                        "Code": 1000,
                        "ExpirationTime": 1_701_200_000i64,
                        "RefreshTime": 1_701_100_000i64
                    })
                    .to_string(),
                )
            } else if url.contains("/vpn/v1/logicals") {
                let n = log_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (503, json!({"Code": 503, "Error": "logicals down"}).to_string())
                } else {
                    (
                        200,
                        sample_logicals_json(&[(
                            "CH-FREE#9",
                            "CH",
                            "Zurich",
                            5,
                            0,
                            1,
                            "203.0.113.99",
                            &k9,
                            1,
                        )]),
                    )
                }
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let p1 = h.wait_worker_pass(1).await;
        let (_, st0) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st0["protonErrorCode"], PROTON_ERR_NEED_KEY, "{st0}");
        assert_eq!(st0["proton"]["needKey"], "ключ больше не действует — нажмите «Сменить ключ»");
        assert_eq!((cert_calls.load(Ordering::SeqCst), log_calls.load(Ordering::SeqCst)), (0, 0));

        // Ручной refresh: сертификат обновляется, /logicals падает с 503.
        let (s_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(s_ref, 502, "{v_ref}");
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_pass(p1 + 1).await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!(
            (cert_calls.load(Ordering::SeqCst), log_calls.load(Ordering::SeqCst)),
            (1, 1),
            "без новой внешней причины немедленного автоповтора /logicals быть не должно"
        );

        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_mid["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert_eq!(st_mid["proton"]["certRefreshUnix"], 1_701_100_000i64);
        assert!(st_mid["proton"].get("needKey").is_none(), "{st_mid}");
        assert_eq!(
            st_mid["protonErrorCode"],
            PROTON_ERR_SERVERS_REFRESH_FAILED,
            "устаревший proton_need_key обязан смениться на proton_servers_refresh_failed: {st_mid}"
        );
        assert!(
            st_mid["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("Ключ продлён, список серверов обновить не удалось"),
            "{st_mid}"
        );

        // По следующей целевой причине WAN воркер догружает только /logicals и снимает ошибку.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_idle().await;
        assert_eq!(
            (cert_calls.load(Ordering::SeqCst), log_calls.load(Ordering::SeqCst)),
            (1, 2),
            "автодогрузка обязана вызвать только /logicals без повторного /certificate"
        );
        let (_, st_ok) = h.get("/api/m/freevpn/state").await;
        assert!(st_ok.get("protonError").is_none(), "{st_ok}");
        assert!(st_ok.get("protonErrorCode").is_none(), "{st_ok}");
        assert_eq!(st_ok["proton"]["servers"][0]["endpoint"], "203.0.113.99:51820");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. Исходное состояние: `freevpn.proton_renew_failed` в памяти после сбоя автопродления.
    {
        let mut h = H::with_clock("fv-p-man-part-renfail", 1_700_600_100).await;
        let acct = sample_free_proton(145, 1_700_600_000, 1_700_513_600, 1_700_000_000);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                proton: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        mock_pppoe0_wan(&h);

        let cert_calls = Arc::new(AtomicUsize::new(0));
        let log_calls = Arc::new(AtomicUsize::new(0));
        let cert_in = cert_calls.clone();
        let log_in = log_calls.clone();
        let k9 = b64_key(9);
        let _fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if url.ends_with("/vpn/v1/certificate") {
                let n = cert_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (503, json!({"Code": 503, "Error": "cert offline"}).to_string())
                } else {
                    (
                        200,
                        json!({
                            "Code": 1000,
                            "ExpirationTime": 1_701_200_000i64,
                            "RefreshTime": 1_701_100_000i64
                        })
                        .to_string(),
                    )
                }
            } else if url.contains("/vpn/v1/logicals") {
                let n = log_in.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (503, json!({"Code": 503, "Error": "logicals offline"}).to_string())
                } else {
                    (
                        200,
                        sample_logicals_json(&[(
                            "CH-FREE#9",
                            "CH",
                            "Zurich",
                            5,
                            0,
                            1,
                            "203.0.113.99",
                            &k9,
                            1,
                        )]),
                    )
                }
            } else {
                panic!("неожиданный запрос: {req}");
            }
        });

        let mut ev_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut ev_rx, "proton_renew_failed").await;
        let p1 = h.wait_worker_pass(1).await;
        let (_, st_fail) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_fail["protonErrorCode"], PROTON_ERR_RENEW_FAILED, "{st_fail}");

        // Ручной refresh: сертификат продлён, /logicals падает -> ошибка и код обновляются + инвалидация.
        let (s_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
        assert_eq!(s_ref, 502, "{v_ref}");
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_pass(p1 + 1).await;
        let _ = h.nudge_proton_worker().await;
        assert_eq!((cert_calls.load(Ordering::SeqCst), log_calls.load(Ordering::SeqCst)), (2, 1));

        let (_, st_mid) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st_mid["proton"]["certExpiresUnix"], 1_701_200_000i64);
        assert_eq!(
            st_mid["protonErrorCode"],
            PROTON_ERR_SERVERS_REFRESH_FAILED,
            "{st_mid}"
        );
        assert!(
            st_mid["protonError"]
                .as_str()
                .unwrap_or("")
                .contains("Ключ продлён, список серверов обновить не удалось"),
            "{st_mid}"
        );

        // Целевое событие WAN догружает только /logicals и очищает состояние ошибки.
        h.fake.emit(CoreEvent::IfaceChanged {
            id: "PPPoE0".to_owned(),
            hook: HookName::IfIpChanged,
        });
        wait_event_reason(&mut ev_rx, "proton_refreshed").await;
        let _ = h.wait_worker_idle().await;
        assert_eq!((cert_calls.load(Ordering::SeqCst), log_calls.load(Ordering::SeqCst)), (2, 2));
        let (_, st_ok) = h.get("/api/m/freevpn/state").await;
        assert!(st_ok.get("protonError").is_none(), "{st_ok}");
        assert!(st_ok.get("protonErrorCode").is_none(), "{st_ok}");
        assert_eq!(st_ok["proton"]["servers"][0]["endpoint"], "203.0.113.99:51820");
        assert_eq!(m.stop().await, exit::OK);
    }
}
