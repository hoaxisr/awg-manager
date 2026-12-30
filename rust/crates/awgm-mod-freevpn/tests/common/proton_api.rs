//! Ответы API ProtonVPN: сертификат, сессия, список серверов.

use awgm_mod_freevpn::proton::generate_proton_keys;
use serde_json::{Value, json};

/// Ответ `/vpn/v1/certificate` со сроками сертификата.
pub fn cert_ok(expires: i64, refresh: i64) -> (u16, String) {
    (200, json!({"Code": 1000, "ExpirationTime": expires, "RefreshTime": refresh}).to_string())
}

/// Выданная гостевая сессия.
pub fn session_ok(uid: &str, access: &str, refresh: &str) -> (u16, String) {
    let body = json!({"Code": 1000, "UID": uid, "AccessToken": access, "RefreshToken": refresh});
    (200, body.to_string())
}

/// Файл ProtonVPN с одним сервером; ключ клиента — из `seed`.
pub fn proton_conf(seed: u8, server: &str, server_key: &str) -> String {
    format!(
        "[Interface]\nPrivateKey = {}\nAddress = 10.2.0.2/32\n\n[Peer]\nPublicKey = {server_key}\nEndpoint = {server}\n",
        generate_proton_keys([seed; 32]).wg_private_key
    )
}

pub type SampleLogicalRow<'a> = (&'a str, &'a str, &'a str, u32, i32, i32, &'a str, &'a str, i32);

pub fn sample_logicals_json(servers: &[SampleLogicalRow<'_>]) -> String {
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
