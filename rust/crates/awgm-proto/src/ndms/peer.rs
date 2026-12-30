//! Формы пира `wireguard peer`: id интерфейса не несут — в тело их кладёт тот, кто доказал, что интерфейс его.
//!
//! `comment` — имя пира на роутере; `None` — поле не шлётся. Команда без него стирает сохранённое, поэтому пиру с
//! именем (клиент сервера) его несёт любая частичная команда; у пира туннеля имени нет (импорт оставляет пустым).

use serde_json::{Value, json};

/// `via: None` — через любой WAN (`"connect":true`).
pub fn peer_connect(key: &str, via: Option<&str>, comment: Option<&str>) -> Value {
    let connect = via.map_or(json!(true), |v| json!({"via": v}));
    with_comment(json!({"key": key, "connect": connect}), comment)
}

/// Выключить пира: NDMS помнит его и не соединяет. Пира с отсутствующим ключом эта команда **создала бы** —
/// перед ней проверяют, что он есть.
pub fn peer_off(key: &str, comment: Option<&str>) -> Value {
    with_comment(json!({"key": key, "connect": false}), comment)
}

/// Сети и keepalive пира. `ka: None` — поля нет: у нового пира снимать нечего.
pub fn peer_nets(key: &str, allowed: &[(String, String)], ka: Option<&str>) -> Value {
    let mut p = json!({"key": key, "allow-ips": nets(allowed)});
    if ka.is_some() {
        p["keepalive-interval"] = keepalive(ka);
    }
    p
}

/// Снять одну сеть пира: поле `allow-ips` инкрементальное, полный пир лишнюю не снимает
/// (приёмка задачи 17). Форма — 2.x (`peerAllowIPPayload`, стенд 5.02.A.11); на
/// 5.02.C.2 и для IPv6 (`адрес` + длина префикса) не снята — CARRY стенда.
pub fn peer_allow_no(key: &str, (address, mask): &(String, String)) -> Value {
    json!({"key": key, "allow-ips": [{"address": address, "mask": mask, "no": true}]})
}

pub fn peer_no(key: &str) -> Value {
    json!({"key": key, "no": true})
}

/// PSK пира в полной правке: поле пира в RCI инкрементальное — без поля прежний ключ
/// остаётся, снять — только `{"no":true}` (стенд 5.02.C.2, 21.12).
#[derive(Debug, Clone, Copy)]
pub enum Psk<'a> {
    Keep,
    Set(&'a str),
    Remove,
}

/// `allowed` — пары (адрес, маска). `endpoint: None` — поле не шлётся: у пира остаётся
/// прежний адрес (поле инкрементальное), резолв не нужен.
pub fn peer_full(key: &str, psk: Psk<'_>, endpoint: Option<&str>, allowed: &[(String, String)], ka: Option<&str>, comment: Option<&str>) -> Value {
    let mut p = peer_new(key, psk, endpoint);
    p["allow-ips"] = nets(allowed);
    p["keepalive-interval"] = keepalive(ka);
    with_comment(p, comment)
}

/// Новый пир без сетей и keepalive: они — вторым запросом (`peer_nets`).
pub fn peer_new(key: &str, psk: Psk<'_>, endpoint: Option<&str>) -> Value {
    let mut p = json!({"key": key});
    if let Some(e) = endpoint {
        p["endpoint"] = json!({"address": e});
    }
    match psk {
        Psk::Keep => {}
        Psk::Set(k) => p["preshared-key"] = json!(k),
        Psk::Remove => p["preshared-key"] = json!({"no": true}),
    }
    p
}

/// `None` — выключить: `{"no":true}`, ноль значением прошивка отвергает (rci B10).
/// NDMS принимает интервал только числом (стенд 5.02.C.2); диапазон AWG 3.0 `A-B` —
/// нижней границей, паритет с 2.x (`types.go` `Effective`).
pub fn keepalive(v: Option<&str>) -> Value {
    match v {
        None => json!({"no": true}),
        Some(v) => {
            let low = v.split_once('-').map_or(v, |(a, _)| a);
            // Инвариант: запись проверяет keepalive (`N` | `A-B`, 1..65535, задача 3).
            let n: u16 = low.parse().expect("keepalive проверен записью");
            json!({"interval": n})
        }
    }
}

pub fn nets(allowed: &[(String, String)]) -> Value {
    allowed.iter().map(|(a, m)| json!({"address": a, "mask": m})).collect()
}

/// Частичная команда по пиру с именем (B18 модуля сервера): без `comment` роутер стирает сохранённый.
pub fn with_comment(mut p: Value, comment: Option<&str>) -> Value {
    if let Some(c) = comment {
        p["comment"] = json!(c);
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутация: `interval: 0` вместо `no` → красный.
    #[test]
    fn rci_b10_keepalive_off_is_no_form() {
        let p = peer_full("k", Psk::Keep, None, &[], None, None);
        assert_eq!(p["keepalive-interval"], json!({"no": true}));
        assert!(!p.to_string().contains("\"interval\""), "{p}");
    }

    #[test]
    fn rci_b10_keepalive_range_sent_as_lower_bound() {
        // NDMS принимает интервал числом; диапазон AWG 3.0 — нижней границей (как 2.x).
        assert_eq!(peer_full("k", Psk::Keep, None, &[], Some("20-30"), None)["keepalive-interval"], json!({"interval": 20}));
    }

    // Мутация: `comment` не кладётся или кладётся без значения → красный.
    #[test]
    fn peer_comment_only_when_given() {
        assert_eq!(peer_connect("k", None, Some("дача")), json!({"key": "k", "connect": true, "comment": "дача"}));
        assert_eq!(peer_full("k", Psk::Keep, None, &[], None, Some("дача"))["comment"], json!("дача"));
        for p in [peer_connect("k", None, None), peer_full("k", Psk::Keep, None, &[], None, None)] {
            assert!(p.get("comment").is_none(), "{p}");
        }
    }
}
