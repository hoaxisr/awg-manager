//! Общие туннели, списки серверов и проверки запросов.

use super::*;
use awgm_devkit::rig::Running;
use awgm_proto::testkit::Recorded;

pub(super) fn hex_to_bytes32(hex: &str) -> [u8; 32] {
    assert_eq!(hex.len(), 64);
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = u8::from_str_radix(&hex[i * 2..i * 2 + 2], 16).unwrap();
    }
    out
}

pub(super) fn bytes_to_hex(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write as _;
        let _ = write!(&mut s, "{b:02x}");
    }
    s
}

pub(super) fn proton_tunnel_json(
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

pub(super) fn sample_logicals_json(servers: &[SampleLogicalRow<'_>]) -> String {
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

pub(super) fn mock_pppoe0_wan(h: &H) {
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

pub(super) fn other_running_tunnel_json(id: &str) -> Value {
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

/// Затравка: в файле данных только учётная запись ProtonVPN.
pub(super) fn seed_proton(h: &H, account: ProtonAccount) {
    h.seed(&ModuleData { proton: Some(account), ..ModuleData::default() });
}

/// Ответ `/vpn/v1/certificate` со сроками сертификата.
pub(super) fn cert_ok(expires: i64, refresh: i64) -> (u16, String) {
    (200, json!({"Code": 1000, "ExpirationTime": expires, "RefreshTime": refresh}).to_string())
}

/// Отказ API ProtonVPN.
pub(super) fn api_fail(status: u16, code: u32, error: &str) -> (u16, String) {
    (status, json!({"Code": code, "Error": error}).to_string())
}

/// Список из одного сервера `NL-FREE#1` на ключе `key`.
pub(super) fn nl_logicals(load: u32, key: &str) -> (u16, String) {
    let row = ("NL-FREE#1", "NL", "Amsterdam", load, 0, 1, "203.0.113.10", key, 1);
    (200, sample_logicals_json(&[row]))
}

/// Новый список: один сервер `CH-FREE#9`.
pub(super) fn ch_logicals(key: &str) -> (u16, String) {
    let row = ("CH-FREE#9", "CH", "Zurich", 5, 0, 1, "203.0.113.99", key, 1);
    (200, sample_logicals_json(&[row]))
}

/// Свой туннель ProtonVPN `id` на ключе `pub_key`, на первом сервере списка.
pub(super) fn own_proton_tunnel(id: &str, name: &str, pub_key: &str) -> Value {
    proton_tunnel_json(id, name, pub_key, &b64_key(1), "203.0.113.10:51820", true, 1000)
}

/// Затравка: учётная запись ProtonVPN и один свой туннель.
pub(super) fn seed_owned_proton(h: &H, id: &str, account: ProtonAccount) {
    h.seed(&ModuleData {
        owned: vec![id.to_owned()],
        proton: Some(account),
        ..ModuleData::default()
    });
}

/// Старт при недоступном API ProtonVPN, пока не взведён `online`: автопродление отказало, проход
/// исполнителя закончен.
pub(super) async fn start_with_api_down(
    h: &mut H,
    error: &'static str,
    load: u32,
) -> (Arc<AtomicUsize>, FetchServer, mpsc::UnboundedReceiver<Recorded>, Running, u64) {
    let online = Arc::new(AtomicUsize::new(0));
    let online_in = online.clone();
    let k1 = b64_key(1);
    let fs = FetchServer::install(h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if online_in.load(Ordering::SeqCst) == 0 {
            return api_fail(503, 503, error);
        }
        if url.ends_with("/vpn/v1/certificate") {
            cert_ok(1_701_200_000i64, 1_701_100_000i64)
        } else if url.contains("/vpn/v1/logicals") {
            nl_logicals(load, &k1)
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    wait_event_reason(&mut events, "proton_renew_failed").await;
    let pass = h.wait_worker_pass(1).await;
    (online, fs, events, m, pass)
}
