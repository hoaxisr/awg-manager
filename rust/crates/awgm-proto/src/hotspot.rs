//! Устройства домашней сети: список роутера и MAC, по которому их узнают модули.

use std::collections::HashMap;

use serde::Deserialize;
use serde::de::Error as _;
use serde_json::Value;

use crate::ndms::answer::accepted;

/// Путь RCI списка устройств.
pub const HOTSPOT: &str = "show/ip/hotspot";

pub type Mac = [u8; 6];

/// `b0:4a:b4:74:80:f8`, в любом регистре.
pub fn mac(text: &str) -> Option<Mac> {
    let mut parts = text.split(':');
    let mut out = [0; 6];
    for b in &mut out {
        *b = parts.next().filter(|p| p.len() == 2).and_then(|p| u8::from_str_radix(p, 16).ok())?;
    }
    parts.next().is_none().then_some(out)
}

pub fn mac_text(m: Mac) -> String {
    m.map(|b| format!("{b:02x}")).join(":")
}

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

/// Имена устройств из ответа [`HOTSPOT`]. Данное человеком главнее того, которым устройство назвалось само. Отказ
/// внутри ответа 200 — не прочитано.
pub fn names(answer: Value) -> Result<HashMap<Mac, String>, serde_json::Error> {
    accepted(&answer).map_err(serde_json::Error::custom)?;
    let hosts = Hotspot::deserialize(answer)?.host.into_iter();
    Ok(hosts.filter_map(|h| Some((mac(&h.mac)?, [h.name, h.hostname].into_iter().find(|n| !n.is_empty())?))).collect())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Мутации: `hostname` вместо `name`; MAC с учётом регистра; запись без имени — с пустым именем;
    // отказ внутри ответа — «устройств нет» → красный.
    #[test]
    fn device_is_named_by_hand_or_by_itself() {
        let got = names(json!({"host": [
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
        assert_eq!(names(json!({})).unwrap(), HashMap::new());
        assert!(names(json!("ошибка")).is_err() && names(awgm_devkit::unread()).is_err());
    }

    #[test]
    fn mac_in_any_case_and_only_whole() {
        assert_eq!(mac("B0:4a:B4:74:80:F8"), mac("b0:4a:b4:74:80:f8"));
        for bad in ["", "0:4a:b4:74:80:f8", "b0:4a:b4:74:80", "b0:4a:b4:74:80:f8:00", "b0:4a:b4:74:80:fz", "192.168.1.1", "fe80::1"] {
            assert_eq!(mac(bad), None, "{bad}");
        }
    }
}
