//! События (MODULES.md §2): ядро → модуль — SSE `event: <имя>\ndata: <json>`; модуль → ядро —
//! `POST /events`; а также тела `POST /ready` и `POST /blocked` (§4).

use std::num::NonZeroU16;

use serde::{Deserialize, Serialize};
use serde_json::Value;

use crate::check::{CheckCause, CheckEvent};
use crate::name::ModuleName;
use crate::ports::{PortState, Proto};
use crate::publications::{Label, PublicationState};
use crate::tunnel::{AnyTunnelId, TunnelId};

/// Имена всех вариантов `CoreEvent` (полноту держит `names_cover_all_variants`).
pub const NAMES: [&str; 11] = [
    "connected", "tunnel.changed", "tunnel.deleted", "iface.changed", "module.changed", "viewers", "tunnel.check", "clock.set", "port.changed", "publication.changed",
    "shared.changed",
];

/// Событие ядра для модуля. Имя SSE — `name()`, тело — `data()`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "event", content = "data")]
pub enum CoreEvent {
    #[serde(rename = "connected", rename_all = "camelCase")]
    Connected { core_version: String, instance_id: String },
    #[serde(rename = "tunnel.changed")]
    TunnelChanged { id: TunnelId },
    #[serde(rename = "tunnel.deleted")]
    TunnelDeleted { id: TunnelId },
    #[serde(rename = "iface.changed")]
    IfaceChanged { id: String, hook: HookName },
    #[serde(rename = "module.changed")]
    ModuleChanged { name: ModuleName, state: ModuleState },
    #[serde(rename = "viewers")]
    Viewers { present: bool },
    /// Порог провалов проверки туннеля, связь вернулась либо серия медленных ответов (pingcheck B17). О туннеле модуля — только ему. При
    /// переподключении не повторяется: текущее — `check.state` в `GET /tunnels/{id}`, у туннеля модуля — `GET
    /// /tunnels/{id}/check`. `cause` — у `failed`; `at` — время пробы, секунды Unix.
    #[serde(rename = "tunnel.check")]
    TunnelCheck {
        id: AnyTunnelId,
        state: CheckEvent,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        cause: Option<CheckCause>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        at: Option<u64>,
    },
    /// Роутер сверил часы по NTP: после каждой сверки, а не только первой. Поля — `{}`: тело
    /// события у контракта — объект.
    #[serde(rename = "clock.set")]
    ClockSet {},
    /// Состояние порта модуля сменилось. Только владельцу заявки.
    #[serde(rename = "port.changed")]
    PortChanged { proto: Proto, port: NonZeroU16, state: PortState },
    /// Состояние публикации сменилось. Только владельцам заявки.
    #[serde(rename = "publication.changed")]
    PublicationChanged { name: Label, state: PublicationState },
    /// Открытое соседом (`shares`) сменилось: объявил сосед, сменилось его состояние или он удалён. Только
    /// тем, у кого ключ в `reads`. Содержимого нет — получатель перечитывает `GET /shared/<key>`.
    #[serde(rename = "shared.changed")]
    SharedChanged { key: String },
}

impl CoreEvent {
    pub fn name(&self) -> &'static str {
        match self {
            CoreEvent::Connected { .. } => "connected",
            CoreEvent::TunnelChanged { .. } => "tunnel.changed",
            CoreEvent::TunnelDeleted { .. } => "tunnel.deleted",
            CoreEvent::IfaceChanged { .. } => "iface.changed",
            CoreEvent::ModuleChanged { .. } => "module.changed",
            CoreEvent::Viewers { .. } => "viewers",
            CoreEvent::TunnelCheck { .. } => "tunnel.check",
            CoreEvent::ClockSet {} => "clock.set",
            CoreEvent::PortChanged { .. } => "port.changed",
            CoreEvent::PublicationChanged { .. } => "publication.changed",
            CoreEvent::SharedChanged { .. } => "shared.changed",
        }
    }

    pub fn data(&self) -> Value {
        // Поля — строки, числа, bool и enum без данных: сериализация не отказывает.
        let mut v = serde_json::to_value(self).expect("CoreEvent сериализуется");
        v["data"].take()
    }

    /// Разбор пары SSE `event`/`data`: незнакомое имя — `None`, известное с негодным телом —
    /// `Some(Err(причина))`.
    pub fn parse(name: &str, data: &str) -> Option<Result<CoreEvent, String>> {
        if !NAMES.contains(&name) {
            return None;
        }
        let r = serde_json::from_str::<Value>(data)
            .and_then(|data| serde_json::from_value(serde_json::json!({ "event": name, "data": data })));
        Some(r.map_err(|e| e.to_string()))
    }
}

/// Хук NDMS, по которому пришло `iface.changed`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum HookName {
    IfCreated,
    IfDestroyed,
    IfLayerChanged,
    IfIpChanged,
}

/// Состояние модуля (MODULES.md §4).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum ModuleState {
    Stopped,
    Starting,
    Running,
    Waiting,
    Failed,
    Outdated,
}

/// Тело `POST /events`: инвалидация либо поток данных, смешанная форма — отказ. У untagged
/// serde имени лишнего поля не называет (известное ограничение, F7). `shared` — модуль объявляет, что
/// открытое им под этим ключом сменилось.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(untagged, deny_unknown_fields)]
pub enum Publish {
    Invalidate { resource: String, reason: String },
    Stream { stream: String, data: Value },
    Shared { shared: String },
}

/// Тело `POST /ready`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Ready {
    pub version: String,
    /// Номер контракта, с которым собран модуль: у стороннего ядро сверяет его, а не версию.
    pub contract: u32,
}

/// Тело `POST /blocked`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Blocked {
    pub dep: Dep,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Dep {
    pub kind: DepKind,
    pub id: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum DepKind {
    Iface,
    Tunnel,
    Module,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Мутации: снять `rename_all` у `Connected` или у `CheckEvent`; снять `skip_serializing_if` у `cause` → красный.
    #[test]
    fn core_event_sse_roundtrip() {
        let all = [
            (CoreEvent::Connected { core_version: "3.0.0".into(), instance_id: "x".into() }, "connected", json!({"coreVersion":"3.0.0","instanceId":"x"})),
            (CoreEvent::TunnelChanged { id: "t-abcdef".parse().unwrap() }, "tunnel.changed", json!({"id":"t-abcdef"})),
            (CoreEvent::TunnelDeleted { id: "t-abcdef".parse().unwrap() }, "tunnel.deleted", json!({"id":"t-abcdef"})),
            (CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated }, "iface.changed", json!({"id":"Wireguard2","hook":"ifcreated"})),
            (CoreEvent::IfaceChanged { id: "W".into(), hook: HookName::IfDestroyed }, "iface.changed", json!({"id":"W","hook":"ifdestroyed"})),
            (CoreEvent::IfaceChanged { id: "W".into(), hook: HookName::IfLayerChanged }, "iface.changed", json!({"id":"W","hook":"iflayerchanged"})),
            (CoreEvent::IfaceChanged { id: "W".into(), hook: HookName::IfIpChanged }, "iface.changed", json!({"id":"W","hook":"ifipchanged"})),
            (
                CoreEvent::ModuleChanged { name: "firc".parse().unwrap(), state: ModuleState::Running },
                "module.changed",
                json!({"name":"firc","state":"running"}),
            ),
            (CoreEvent::Viewers { present: true }, "viewers", json!({"present":true})),
            (CoreEvent::TunnelCheck { id: "t-abcdef".parse().unwrap(), state: CheckEvent::Recovered, cause: None, at: None }, "tunnel.check", json!({"id":"t-abcdef","state":"recovered"})),
            (CoreEvent::TunnelCheck { id: "t-abcdef".parse().unwrap(), state: CheckEvent::Slow, cause: None, at: Some(5) }, "tunnel.check", json!({"id":"t-abcdef","state":"slow","at":5})),
            (
                CoreEvent::TunnelCheck { id: "x-foo:de-1".parse().unwrap(), state: CheckEvent::Failed, cause: Some(CheckCause::NoLink), at: Some(1797800000) },
                "tunnel.check",
                json!({"id":"x-foo:de-1","state":"failed","cause":"no_link","at":1797800000}),
            ),
            (CoreEvent::ClockSet {}, "clock.set", json!({})),
            (
                CoreEvent::PortChanged { proto: Proto::Tcp, port: NonZeroU16::new(2053).unwrap(), state: PortState::Removed },
                "port.changed",
                json!({"proto":"tcp","port":2053,"state":"removed"}),
            ),
            (
                CoreEvent::PublicationChanged { name: "cloud".parse().unwrap(), state: PublicationState::NotApplied },
                "publication.changed",
                json!({"name":"cloud","state":"not_applied"}),
            ),
            (CoreEvent::SharedChanged { key: "firc.groups".into() }, "shared.changed", json!({"key":"firc.groups"})),
        ];
        for (e, name, data) in all {
            assert_eq!((e.name(), e.data()), (name, data), "{e:?}");
            assert_eq!(CoreEvent::parse(e.name(), &e.data().to_string()), Some(Ok(e)));
        }
        assert_eq!(CoreEvent::parse("nope", "{}"), None);
        assert!(matches!(CoreEvent::parse("viewers", "not json"), Some(Err(_))));
        assert!(matches!(CoreEvent::parse("viewers", r#"{"present":1}"#), Some(Err(_))));
        let states = [
            (ModuleState::Stopped, "stopped"),
            (ModuleState::Starting, "starting"),
            (ModuleState::Running, "running"),
            (ModuleState::Waiting, "waiting"),
            (ModuleState::Failed, "failed"),
            (ModuleState::Outdated, "outdated"),
        ];
        for (s, j) in states {
            assert_eq!(serde_json::to_value(s).unwrap(), json!(j));
        }
    }

    /// Образцы событий. Проверка `match` строится из того же списка: новый вариант без образца
    /// — ошибка компиляции «non-exhaustive», а не забытое имя в `NAMES`.
    macro_rules! samples {
        ($($v:ident => $s:expr),* $(,)?) => {{
            let all = vec![$($s),*];
            for e in &all {
                match e {
                    $(CoreEvent::$v { .. } => {})*
                }
            }
            $(assert!(matches!($s, CoreEvent::$v { .. }), stringify!($v));)*
            all
        }};
    }

    // Мутация: убрать имя из `NAMES` → красный; новый вариант без образца не компилируется.
    #[test]
    fn names_cover_all_variants() {
        let all = samples! {
            Connected => CoreEvent::Connected { core_version: "3.0.0".into(), instance_id: "x".into() },
            TunnelChanged => CoreEvent::TunnelChanged { id: "t-abcdef".parse().unwrap() },
            TunnelDeleted => CoreEvent::TunnelDeleted { id: "t-abcdef".parse().unwrap() },
            IfaceChanged => CoreEvent::IfaceChanged { id: "W".into(), hook: HookName::IfCreated },
            ModuleChanged => CoreEvent::ModuleChanged { name: "firc".parse().unwrap(), state: ModuleState::Running },
            Viewers => CoreEvent::Viewers { present: true },
            TunnelCheck => CoreEvent::TunnelCheck { id: "t-abcdef".parse().unwrap(), state: CheckEvent::Failed, cause: None, at: None },
            ClockSet => CoreEvent::ClockSet {},
            PortChanged => CoreEvent::PortChanged { proto: Proto::Udp, port: NonZeroU16::MIN, state: PortState::Applied },
            PublicationChanged => CoreEvent::PublicationChanged { name: "cloud".parse().unwrap(), state: PublicationState::Removed },
            SharedChanged => CoreEvent::SharedChanged { key: "firc.groups".into() },
        };
        let mut names: Vec<&str> = all.iter().map(|e| e.name()).collect();
        names.sort();
        names.dedup();
        let mut want = NAMES.to_vec();
        want.sort();
        assert_eq!(names, want);
    }

    // Мутация: снять `deny_unknown_fields` у `Publish` → смешанные формы разбираются, красный.
    #[test]
    fn publish_rejects_mixed_and_unknown() {
        let p = |s: &str| serde_json::from_str::<Publish>(s);
        assert_eq!(p(r#"{"resource":"a.b","reason":"r"}"#).unwrap(), Publish::Invalidate { resource: "a.b".into(), reason: "r".into() });
        assert_eq!(p(r#"{"stream":"a.s","data":{}}"#).unwrap(), Publish::Stream { stream: "a.s".into(), data: json!({}) });
        assert_eq!(p(r#"{"shared":"a.sites"}"#).unwrap(), Publish::Shared { shared: "a.sites".into() });
        for bad in [r#"{"shared":"a.b","reason":"r"}"#, r#"{"resource":"a.b","stream":"a.s"}"#, r#"{"resource":"a.b","reason":"r","x":1}"#, r#"{"stream":"a.s","data":{},"reason":"r"}"#] {
            assert!(p(bad).is_err(), "{bad}");
        }
    }

    // F7: лишнее поле запроса — отказ с его именем.
    #[test]
    fn requests_deny_unknown_fields() {
        assert_eq!(serde_json::from_str::<Ready>(r#"{"version":"3.0.0","contract":1}"#).unwrap(), Ready { version: "3.0.0".into(), contract: 1 });
        let e = serde_json::from_str::<Ready>(r#"{"version":"3.0.0"}"#).unwrap_err();
        assert!(e.to_string().contains("contract"), "{e}");
        let e = serde_json::from_str::<Ready>(r#"{"version":"3.0.0","contract":1,"x":1}"#).unwrap_err();
        assert!(e.to_string().contains('x'), "{e}");
        let b: Blocked = serde_json::from_str(r#"{"dep":{"kind":"iface","id":"Wireguard2"}}"#).unwrap();
        assert_eq!(b, Blocked { dep: Dep { kind: DepKind::Iface, id: "Wireguard2".into() } });
        for (k, s) in [(DepKind::Tunnel, "tunnel"), (DepKind::Module, "module")] {
            assert_eq!(serde_json::to_value(k).unwrap(), json!(s));
        }
        let e = serde_json::from_str::<Blocked>(r#"{"dep":{"kind":"iface","id":"W","why":1}}"#).unwrap_err();
        assert!(e.to_string().contains("why"), "{e}");
        let e = serde_json::from_str::<Blocked>(r#"{"dep":{"kind":"iface","id":"W"},"extra":1}"#).unwrap_err();
        assert!(e.to_string().contains("extra"), "{e}");
    }
}
