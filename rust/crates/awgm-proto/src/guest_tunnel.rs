//! Туннели модуля на странице «Туннели» (MODULES.md §6): ответ `GET /tunnels` на сокете модуля. Форма и
//! пределы здесь — и ядру, которое ответ принимает, и тестам модуля (`testkit::assert_tunnels`).

use std::fmt;
use std::str::FromStr;

use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::card::Text;
use crate::manifest::{Manifest, NAME_RULE, page_addr, text_ok};
use crate::name::{ModuleName, OwnId, string_serde};

pub const TUNNELS_MAX: usize = 32;
/// Предел тела ответа, байт.
pub const BODY_MAX: usize = 64 * 1024;
/// Пределы строк, символов: название и вид; пояснение.
pub const NAME_MAX: usize = 64;
pub const NOTE_MAX: usize = 256;

/// `<модуль>:<id>`. С `t-…` не спутать: у туннеля ядра двоеточия нет.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct GuestTunnelId {
    pub module: ModuleName,
    pub own: OwnId,
}

impl fmt::Display for GuestTunnelId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}:{}", self.module, self.own)
    }
}

impl FromStr for GuestTunnelId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let (module, own) = s.split_once(':').ok_or_else(|| format!("id туннеля {s:?}: нужно <компонент>:<id>"))?;
        Ok(GuestTunnelId { module: module.parse()?, own: own.parse()? })
    }
}

string_serde!(GuestTunnelId);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum GuestState {
    /// Выключен.
    Stopped,
    Connecting,
    Running,
    /// Связь потеряна, подключается снова.
    Reconnecting,
    /// Не работает и сам не заработает.
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct GuestTunnel {
    pub id: OwnId,
    pub name: String,
    pub kind: String,
    /// Положение переключателя.
    pub enabled: bool,
    pub state: GuestState,
    /// Пояснение к состоянию; при `error` обязательно.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub note: Option<Text>,
    /// Id NDMS интерфейса с меткой модуля; `null`, пока его нет. Ключ обязателен.
    #[serde(deserialize_with = "Option::deserialize")]
    pub interface: Option<String>,
    /// Страница этого подключения; правила — как у `card.href`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub href: Option<String>,
}

/// Список всегда полный: чего в нём нет, то удалено.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct GuestTunnels {
    pub tunnels: Vec<GuestTunnel>,
}

/// Тело `POST /tunnels/{id}/enabled`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SetEnabled {
    pub enabled: bool,
}

/// Ответ модуля на вопрос ядра, не длиннее [`BODY_MAX`].
pub(crate) fn from_body<T: DeserializeOwned>(bytes: &[u8]) -> Result<T, String> {
    if bytes.len() > BODY_MAX {
        return Err(format!("ответ {} байт, предел {BODY_MAX}", bytes.len()));
    }
    serde_json::from_slice(bytes).map_err(|e| e.to_string())
}

pub(crate) fn check_text(field: &str, s: &str) -> Result<(), String> {
    if text_ok(s, NAME_MAX) { Ok(()) } else { Err(format!("{field} = {s:?}: длина — 1…{NAME_MAX}, {NAME_RULE}")) }
}

pub(crate) fn check_href(m: &Manifest, h: &str) -> Result<(), String> {
    page_addr(&m.name, h).map_err(|why| format!("href = {h:?}: {why}"))
}

impl GuestTunnels {
    /// Ответ модуля `m`; негодный не принимается целиком. Отказ — текстом для журнала, с именем поля.
    pub fn parse(bytes: &[u8], m: &Manifest) -> Result<GuestTunnels, String> {
        let list: GuestTunnels = from_body(bytes)?;
        if list.tunnels.len() > TUNNELS_MAX {
            return Err(format!("tunnels: {} туннелей, предел {TUNNELS_MAX}", list.tunnels.len()));
        }
        for (i, t) in list.tunnels.iter().enumerate() {
            t.check(&list.tunnels[..i], m).map_err(|e| format!("tunnels[{i}].{e}"))?;
        }
        Ok(list)
    }
}

impl GuestTunnel {
    fn check(&self, before: &[GuestTunnel], m: &Manifest) -> Result<(), String> {
        if before.iter().any(|t| t.id == self.id) {
            return Err(format!("id = {:?}: повтор", self.id.as_str()));
        }
        for (field, s) in [("name", &self.name), ("kind", &self.kind)] {
            check_text(field, s)?;
        }
        let note = match &self.note {
            None => [None, None],
            Some(Text::Plain(s)) => [Some(s), None],
            Some(Text::L10n(l)) => [Some(&l.ru), Some(&l.en)],
        };
        if let Some(s) = note.into_iter().flatten().find(|s| s.chars().count() > NOTE_MAX) {
            return Err(format!("note: {} символов, предел {NOTE_MAX}", s.chars().count()));
        }
        if self.state == GuestState::Error && self.note.is_none() {
            return Err("note: при state error обязательно".to_owned());
        }
        if let Some(h) = &self.href {
            check_href(m, h)?;
        }
        if let Some(i) = self.interface.as_ref().filter(|_| before.iter().any(|t| t.interface == self.interface)) {
            return Err(format!("interface = {i:?}: назван у двух туннелей"));
        }
        Ok(())
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::tunnel::{AnyTunnelId, TunnelId};
    use serde_json::{Value, json};

    /// Пример JSON из документа, начинающийся с `head`.
    pub(crate) fn doc_example(head: &str) -> Value {
        let doc = include_str!("../../../MODULES.md");
        let at = doc.find(head).unwrap();
        serde_json::from_str(doc[at..].split_once("```").unwrap().0).unwrap()
    }

    fn example() -> Value {
        doc_example("{\"tunnels\":[\n")
    }

    pub(crate) fn module(name: &str) -> Manifest {
        serde_json::from_value(json!({
            "name": name, "version": "1", "title": {"ru": "П", "en": "H"}, "description": {"ru": "", "en": ""}, "bin": "b", "executors": [],
            "requires": {"modules": [], "kmod": false}, "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1
        }))
        .unwrap()
    }

    fn parse(v: &Value) -> Result<GuestTunnels, String> {
        GuestTunnels::parse(v.to_string().as_bytes(), &module("x-foo"))
    }

    // Мутации: снять `rename_all` у состояния; писать пустые `note` и `href`; не писать `interface: null`.
    #[test]
    fn guest_tunnels_match_contract_example() {
        let v = example();
        let list = parse(&v).unwrap();
        assert_eq!((list.tunnels.len(), list.tunnels[0].state, list.tunnels[1].state), (2, GuestState::Running, GuestState::Connecting));
        assert_eq!(serde_json::to_value(&list).unwrap(), v);
        assert_eq!(parse(&json!({"tunnels": []})).unwrap().tunnels, []);
    }

    // Мутация: снять любую из проверок `parse` → красный её случай.
    #[test]
    fn guest_tunnels_refused_whole() {
        type Edit = fn(&mut Value);
        let cases: [(&str, Edit); 14] = [
            ("33 туннелей", |v| {
                let of = |i: usize| json!({"id": format!("t{i}"), "name": "n", "kind": "k", "enabled": true, "state": "running", "interface": null});
                v["tunnels"] = (0..33).map(of).collect();
            }),
            ("tunnels[1].id", |v| v["tunnels"][1]["id"] = json!("de-1")),
            ("ownId \"De\"", |v| v["tunnels"][0]["id"] = json!("De")),
            ("tunnels[0].name", |v| v["tunnels"][0]["name"] = json!("я".repeat(65))),
            ("tunnels[0].kind", |v| v["tunnels"][0]["kind"] = json!("A\nB")),
            ("tunnels[0].note: при state error", |v| v["tunnels"][0]["state"] = json!("error")),
            ("tunnels[0].note: 257", |v| v["tunnels"][0]["note"] = json!("я".repeat(257))),
            ("tunnels[1].note: 257", |v| v["tunnels"][1]["note"]["en"] = json!("я".repeat(257))),
            ("tunnels[0].href", |v| v["tunnels"][0]["href"] = json!("/x/x-bar/de")),
            ("tunnels[1].interface", |v| v["tunnels"][1]["interface"] = json!("OpkgTun7")),
            ("colour", |v| v["tunnels"][0]["colour"] = json!(1)),
            ("total", |v| v["total"] = json!(2)),
            ("interface", |v| drop(v["tunnels"][1].as_object_mut().unwrap().remove("interface"))),
            ("dead", |v| v["tunnels"][0]["state"] = json!("dead")),
        ];
        for (want, edit) in cases {
            let mut v = example();
            edit(&mut v);
            let e = parse(&v).unwrap_err();
            assert!(e.contains(want), "{want}: {e}");
        }
        // Пределы — включительно.
        let mut v = example();
        (v["tunnels"][0]["name"], v["tunnels"][0]["note"], v["tunnels"][0]["state"]) = (json!("я".repeat(64)), json!("я".repeat(256)), json!("error"));
        parse(&v).unwrap();
        let sized = |n: usize| {
            let mut b = example().to_string().into_bytes();
            b.resize(n, b' ');
            GuestTunnels::parse(&b, &module("x-foo"))
        };
        sized(BODY_MAX).unwrap();
        let e = sized(BODY_MAX + 1).unwrap_err();
        assert!(e.contains("65537 байт"), "{e}");
    }

    // Мутации: разбор по первому дефису вместо «:»; свой id — и с двоеточием → красный.
    #[test]
    fn guest_tunnel_ids_never_mix() {
        let own: AnyTunnelId = "t-abcdef".parse().unwrap();
        assert_eq!(own, "t-abcdef".parse::<TunnelId>().unwrap().into());
        let guest: AnyTunnelId = "x-foo:de-1".parse().unwrap();
        let id = GuestTunnelId { module: "x-foo".parse().unwrap(), own: "de-1".parse().unwrap() };
        assert_eq!(guest, id.into());
        for id in [own, guest] {
            assert_eq!(id.to_string().parse(), Ok(id.clone()));
            assert_eq!(serde_json::from_value::<AnyTunnelId>(serde_json::to_value(&id).unwrap()).unwrap(), id);
        }
        for bad in ["x-foo:", ":a", "core:a", "x-foo", "t-abc", "t-abcdef:a:b", "x-foo:a:b", ""] {
            assert!(bad.parse::<AnyTunnelId>().is_err(), "{bad:?}");
        }
    }
}
