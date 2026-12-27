//! Общие туннели, списки серверов и проверки запросов.

use super::*;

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

/// Чужой туннель на ключе `pub_key`: держит ключ, модулю не принадлежит.
pub(super) fn foreign_proton_tunnel(id: &str, name: &str, pub_key: &str) -> Value {
    proton_tunnel_json(id, name, pub_key, &b64_key(1), "203.0.113.10:51820", false, 1000)
}

/// На диске новый ключ `new_pub`, прежних не осталось.
pub(super) fn assert_key_moved(h: &H, new_pub: &str) {
    let disk: ModuleData = h.disk();
    assert_eq!(disk.proton.as_ref().unwrap().public_key, new_pub);
    assert!(disk.proton.unwrap().old_keys.is_empty());
}

/// `connect` отказывает `502`, исполнитель проходит следом; отдаёт номер прохода до запроса.
pub(super) async fn connect_502(h: &mut H) -> u64 {
    let before = h.wait_worker_pass(1).await;
    let (st, _) = h.post("/api/m/freevpn/proton/connect", &json!({})).await;
    assert_eq!(st, 502);
    let _ = h.wait_worker_pass(before + 1).await;
    before
}

/// Время идёт (ловит цикл на нулевом сроке), затем исполнитель разбужен без новой причины:
/// `delete` отвечает `409` и будит `proton_rt.wake()`.
pub(super) async fn wake_without_reason(h: &mut H, pass: u64) {
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(60)).await;
    tokio::time::resume();
    assert_eq!(h.wait_worker_idle().await, pass);

    let (st_del, _) = h.post("/api/m/freevpn/proton/delete", &json!({})).await;
    assert_eq!(st_del, 409);
    h.wait_worker_pass(pass + 1).await;
}

/// Сертификат продлён, а список серверов нет — так и сказано в `/state`.
pub(super) fn assert_servers_refresh_failed_text(state: &Value) {
    assert!(
        state["protonError"]
            .as_str()
            .unwrap_or("")
            .contains("Ключ продлён, список серверов обновить не удалось"),
        "{state}"
    );
}

/// Догрузка списка сняла ошибку: `/state` чист, серверы новые.
pub(super) async fn assert_servers_recovered(h: &H) {
    let (_, state) = h.get("/api/m/freevpn/state").await;
    assert!(state.get("protonError").is_none(), "{state}");
    assert!(state.get("protonErrorCode").is_none(), "{state}");
    assert_eq!(state["proton"]["servers"][0]["endpoint"], "203.0.113.99:51820");
}

/// Сколько раз спрошены сертификат и список.
pub(super) fn api_calls(certificate: &AtomicUsize, logicals: &AtomicUsize) -> (usize, usize) {
    (certificate.load(Ordering::SeqCst), logicals.load(Ordering::SeqCst))
}

/// Сохранённый аккаунт на роутере с WAN `PPPoE0`.
pub(super) fn seed_on_wan(h: &H, account: ProtonAccount) {
    seed_proton(h, account);
    mock_pppoe0_wan(h);
}

/// Ручной `refresh`, где `/logicals` падает: ждёт событие, проход воркера после `pass` и толкает его ещё.
pub(super) async fn refresh_servers_down(h: &mut H, events: &mut mpsc::UnboundedReceiver<Recorded>, pass: u64) {
    let (s, v) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(s, 502, "{v}");
    wait_event_reason(events, "proton_refreshed").await;
    let _ = h.wait_worker_pass(pass + 1).await;
    let _ = h.nudge_proton_worker().await;
}
