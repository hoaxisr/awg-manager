//! Порты на WAN (право `ports`): заявка модуля и её состояние.

use std::num::NonZeroU16;

use serde::{Deserialize, Serialize};

use crate::error::{ErrorBody, WireCode};

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Proto {
    Tcp,
    Udp,
}

impl Proto {
    pub fn as_str(self) -> &'static str {
        match self {
            Proto::Tcp => "tcp",
            Proto::Udp => "udp",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PortState {
    Applied,
    /// Наружу не открыт: роутер отказал или WAN нет — `PortView::reason`.
    NotApplied,
    /// Правило удалили или изменили в настройках роутера либо порт закрыли в панели: вернёт повторный
    /// `PUT`.
    Removed,
}

/// Коды `PortView::reason`. Перевод каждого — в `externalaccess/reasons.ts` панели; её тест читает список отсюда.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PortReason {
    NoWan,
    Unchecked,
    Listening,
    /// Отказ системы — в тексте.
    ListenerUnknown,
    /// `details.wan` — только если правила нет не на всех подключениях.
    Gone,
    /// `details.wan` — как у `gone`.
    Edited,
    Closed,
    /// `details.list`, `details.wan`.
    ListUnbound,
    /// `details.list`.
    RuleDisabled,
    /// Настройки подключения не прочитаны: почему — в тексте.
    IfaceUnread,
    /// Отказ или молчание роутера: его слова — в тексте.
    Router,
}

impl WireCode for PortReason {}

/// Элемент `GET /ports`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PortView {
    pub proto: Proto,
    pub port: NonZeroU16,
    pub state: PortState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ErrorBody>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Мутации: `lowercase` вместо `snake_case` у `PortState`; снять `skip_serializing_if`;
    // `#[serde(other)]` у состояния → красный.
    #[test]
    fn port_view_json_roundtrip() {
        let view = |proto, port, state, reason: Option<(PortReason, &str)>| PortView { proto, port: NonZeroU16::new(port).unwrap(), state, reason: reason.map(ErrorBody::from) };
        for (v, j) in [
            (view(Proto::Tcp, 2053, PortState::Applied, None), json!({"proto": "tcp", "port": 2053, "state": "applied"})),
            (view(Proto::Udp, 65535, PortState::NotApplied, Some((PortReason::NoWan, "нет WAN"))), json!({"proto": "udp", "port": 65535, "state": "not_applied", "reason": {"code": "no_wan", "message": "нет WAN"}})),
            (view(Proto::Tcp, 1, PortState::Removed, None), json!({"proto": "tcp", "port": 1, "state": "removed"})),
        ] {
            assert_eq!(serde_json::to_value(&v).unwrap(), j);
            assert_eq!(v.proto.as_str(), j["proto"]);
            assert_eq!(serde_json::from_value::<PortView>(j).unwrap(), v);
        }
        for bad in [
            json!({"proto": "tcp", "port": 2053, "state": "opened"}),
            json!({"proto": "icmp", "port": 2053, "state": "applied"}),
            json!({"proto": "tcp", "port": 0, "state": "applied"}),
            json!({"proto": "tcp", "port": 65536, "state": "applied"}),
        ] {
            assert!(serde_json::from_value::<PortView>(bad.clone()).is_err(), "{bad}");
        }
    }
}
