//! Имена клиентов: устройства домашней сети по MAC, клиенты сервера AmneziaWG по адресу.

use std::collections::HashMap;
use std::net::IpAddr;

use awgm_proto::core::{Core, CoreError};
use awgm_proto::ndms::answer::accepted;
use serde::Deserialize;
use serde::de::Error as _;
use serde_json::Value;

use crate::proc::{Mac, mac};

/// Список устройств роутера: из записи берутся только MAC и имя.
pub const HOTSPOT: &str = "show/ip/hotspot";
pub const PEERS: &str = "awgserver.clients";

#[derive(Deserialize)]
struct Hotspot {
    #[serde(default)]
    host: Vec<Host>,
}

#[derive(Deserialize)]
struct Host {
    #[serde(default)]
    mac: String,
    #[serde(default)]
    name: String,
    #[serde(default)]
    hostname: String,
}

/// Имя, данное человеком, главнее того, которым устройство назвалось само. Отказ внутри ответа 200 — не прочитано.
pub fn devices(answer: Value) -> Result<HashMap<Mac, String>, serde_json::Error> {
    accepted(&answer).map_err(serde_json::Error::custom)?;
    let hosts = Hotspot::deserialize(answer)?.host.into_iter();
    Ok(hosts.filter_map(|h| Some((mac(&h.mac)?, [h.name, h.hostname].into_iter().find(|n| !n.is_empty())?))).collect())
}

#[derive(Deserialize)]
struct Peers {
    clients: Vec<Peer>,
}

#[derive(Deserialize)]
struct Peer {
    name: String,
    address: IpAddr,
}

pub async fn peers(core: &Core) -> Result<HashMap<IpAddr, String>, CoreError> {
    let all = core.shared::<Peers>(PEERS).await?.clients;
    Ok(all.into_iter().filter(|c| !c.name.is_empty()).map(|c| (c.address, c.name)).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Мутации: `hostname` вместо `name`; MAC с учётом регистра; запись без имени — с пустым именем;
    // отказ внутри ответа — «устройств нет» → красный.
    #[test]
    fn device_is_named_by_hand_or_by_itself() {
        let got = devices(json!({"host": [
            {"mac": "B0:4A:B4:74:80:F8", "name": "Ноутбук", "hostname": "DESKTOP-1", "ip": "192.168.1.15"},
            {"mac": "00:00:5e:00:53:01", "name": "", "hostname": "android"},
            {"mac": "00:00:5e:00:53:02", "name": "", "hostname": ""},
            {"mac": "00:00:5e:00:53:03"},
            {"mac": "нет", "name": "x"},
            {"name": "без адреса"},
        ]}))
        .unwrap();
        let want = [("b0:4a:b4:74:80:f8", "Ноутбук"), ("00:00:5e:00:53:01", "android")];
        assert_eq!(got, want.map(|(m, n)| (mac(m).unwrap(), n.to_owned())).into());
        assert_eq!(devices(json!({})).unwrap(), HashMap::new());
        assert!(devices(json!("ошибка")).is_err() && devices(awgm_devkit::unread()).is_err());
    }
}
