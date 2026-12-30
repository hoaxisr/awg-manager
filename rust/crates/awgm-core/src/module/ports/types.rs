//! Ключ порта, заявка на него, отказы и тексты причин.

use super::*;

pub(super) type Why = (PortReason, &'static str);

pub(super) const NO_WAN: Why = (PortReason::NoWan, "нет подключения к интернету");
pub(super) const UNCHECKED: Why = (PortReason::Unchecked, "правило ещё не проверено");
pub(super) const LISTENING: Why = (PortReason::Listening, "порт слушает другой процесс");
pub(super) const GONE: Why = (PortReason::Gone, "правила больше нет в настройках роутера");
pub(super) const REWRITTEN: Why = (PortReason::Edited, EDITED);
pub(super) const CLOSED: Why = (PortReason::Closed, "порт закрыли в панели");

/// Ключ заявки; в `core.json` — `"tcp/2053"`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct PortKey {
    pub proto: Proto,
    pub port: NonZeroU16,
}

impl fmt::Display for PortKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}/{}", self.proto.as_str(), self.port)
    }
}

impl FromStr for PortKey {
    type Err = String;

    fn from_str(s: &str) -> Result<PortKey, String> {
        let key = s.split_once('/').and_then(|(proto, port)| {
            let proto = [Proto::Tcp, Proto::Udp].into_iter().find(|p| p.as_str() == proto)?;
            Some(PortKey { proto, port: port.parse().ok()? })
        });
        // Одна запись на порт: `tcp/02053` — не второй ключ.
        key.filter(|k| k.to_string() == s).ok_or_else(|| format!("порт {s:?}: нужно tcp/<порт> или udp/<порт>"))
    }
}

impl Serialize for PortKey {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.collect_str(self)
    }
}

impl<'de> Deserialize<'de> for PortKey {
    fn deserialize<D: Deserializer<'de>>(d: D) -> Result<PortKey, D::Error> {
        String::deserialize(d)?.parse().map_err(de::Error::custom)
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PortClaim {
    pub module: ModuleName,
    /// WAN, где ядро видело порт открытым: правила там больше нет — убрали не мы.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub on: BTreeSet<String>,
    /// WAN, где правило убрали или изменили: сами туда его не ставим.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub closed: BTreeSet<String>,
    /// Порт закрыл человек в панели: ни на какой WAN сами его не ставим.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub off: bool,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Порт заявил другой модуль.
    Held(ModuleName),
    /// Порт слушает процесс не этого модуля: заявка открыла бы наружу чужую службу.
    Listening,
    /// Роутер не ответил или отказал: строки могли остаться, заявка на месте.
    Ndms(GuestError),
    Internal(String),
}

impl From<Lost> for Refusal {
    fn from(lost: Lost) -> Refusal {
        Refusal::Internal(lost.to_string())
    }
}
