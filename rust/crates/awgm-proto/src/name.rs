//! Имена контракта: имя модуля `[a-z][a-z0-9]{1,15}`, у стороннего — `x-[a-z][a-z0-9]{1,13}` (Q14),
//! и id объекта модуля `[a-z0-9-]{1,32}` (MODULES.md §0, §1). Значение без проверки не строится: serde идёт через `FromStr`.

use std::fmt;
use std::str::FromStr;

/// Имя модуля: каталог, префикс ключей событий, сегмент URL, метка в NDMS.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct ModuleName(String);

/// Начало имени стороннего модуля.
pub(crate) const THIRD_PARTY: &str = "x-";

/// Имена, занятые ядром: `servers` — раздел панели и страницы под `/servers/…` (сервер AmneziaWG — не
/// ядро, а компонент `awgserver`); `core` — владелец инструментов MCP ядра (MODULES.md §0).
const RESERVED: &[&str] = &["core", "servers"];

/// Id объекта у модуля (часть метки интерфейса NDMS).
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct OwnId(String);

impl FromStr for ModuleName {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        if RESERVED.contains(&s) {
            return Err(format!("имя компонента {s:?} занято ядром"));
        }
        // Дефис — только здесь: по нему кончается имя в `NN-awgm-<модуль>-*`.
        let b = s.strip_prefix(THIRD_PARTY).unwrap_or(s).as_bytes();
        let ok = b.len() >= 2
            && s.len() <= 16
            && b[0].is_ascii_lowercase()
            && b[1..].iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit());
        if ok { Ok(ModuleName(s.to_owned())) } else { Err(format!("имя компонента {s:?}: нужно [a-z][a-z0-9]{{1,15}} или x-[a-z][a-z0-9]{{1,13}}")) }
    }
}

impl ModuleName {
    /// Сторонний модуль: каталогу выпуска такие имена не принадлежат.
    pub fn is_third_party(&self) -> bool {
        self.0.starts_with(THIRD_PARTY)
    }
}

impl FromStr for OwnId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let ok = (1..=32).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'-');
        if ok { Ok(OwnId(s.to_owned())) } else { Err(format!("ownId {s:?}: нужно [a-z0-9-]{{1,32}}")) }
    }
}

/// serde строкой — через `Display` и `FromStr`: негодное значение не строится и из JSON.
macro_rules! string_serde {
    ($t:ty) => {
        impl serde::Serialize for $t {
            fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
                s.collect_str(self)
            }
        }

        impl<'de> serde::Deserialize<'de> for $t {
            fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                <String as serde::Deserialize>::deserialize(d)?.parse().map_err(serde::de::Error::custom)
            }
        }
    };
}
pub(crate) use string_serde;

macro_rules! string_newtype {
    ($t:ident) => {
        impl $t {
            pub fn as_str(&self) -> &str {
                &self.0
            }
        }

        impl fmt::Display for $t {
            fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
                f.write_str(&self.0)
            }
        }

        string_serde!($t);
    };
}

pub(crate) use string_newtype;

string_newtype!(ModuleName);
string_newtype!(OwnId);

#[cfg(test)]
mod tests {
    use super::*;

    // Мутация: длина имени модуля {1,15} → {0,15} (принять `a`) → красный.
    #[test]
    fn name_pattern_bounds() {
        for s in ["ab", "a1", "a234567890123456"] {
            assert_eq!(s.parse::<ModuleName>().map(|n| n.as_str().to_owned()), Ok(s.to_owned()), "{s}");
        }
        for s in ["a", "1a", "Ab", "a-b", "a2345678901234567", ""] {
            assert!(s.parse::<ModuleName>().is_err(), "{s:?}");
        }
        let own32 = "a".repeat(32);
        for s in ["srv-1", own32.as_str()] {
            assert_eq!(s.parse::<OwnId>().map(|n| n.to_string()), Ok(s.to_owned()), "{s}");
        }
        for s in [String::new(), "a".repeat(33), "Srv".into(), "a_b".into()] {
            assert!(s.parse::<OwnId>().is_err(), "{s:?}");
        }
        // serde — через ту же проверку.
        assert_eq!(serde_json::from_str::<ModuleName>(r#""hello""#).unwrap().as_str(), "hello");
        assert!(serde_json::from_str::<ModuleName>(r#""Hello""#).is_err());
        assert!(serde_json::from_str::<OwnId>(r#""a_b""#).is_err());
        assert_eq!(serde_json::to_string(&"srv-1".parse::<OwnId>().unwrap()).unwrap(), r#""srv-1""#);
    }

    // R021, ADR-0024. Мутация: убрать любое имя из `RESERVED` → красный.
    #[test]
    fn name_reserved_by_core() {
        assert_eq!("servers".parse::<ModuleName>(), Err("имя компонента \"servers\" занято ядром".to_owned()));
        assert_eq!("core".parse::<ModuleName>(), Err("имя компонента \"core\" занято ядром".to_owned()));
        assert!(serde_json::from_str::<ModuleName>(r#""servers""#).is_err());
        for s in ["cores", "x-core", "server", "servers1", "ingress", "x-servers", "awgserver"] {
            assert!(s.parse::<ModuleName>().is_ok(), "{s}");
        }
    }

    // Мутации: дефис где угодно → `a-b`, `x-a-b`, `y-ab` приняты; длина без `x-` → 16 букв после него
    // приняты; `is_third_party` по первой букве → `x1` сторонний — красный.
    #[test]
    fn name_third_party_prefix_q14() {
        for s in ["x-ab", "x-a2345678901234"] {
            let n: ModuleName = s.parse().unwrap();
            assert_eq!((n.as_str(), n.is_third_party()), (s, true));
        }
        for s in ["x-a", "x-", "x-1a", "x-a23456789012345", "a-b", "x-a-b", "y-ab", "x-Ab", "x-x-ab", "X-ab"] {
            assert!(s.parse::<ModuleName>().is_err(), "{s:?}");
        }
        for s in ["ab", "x1", "xab"] {
            assert!(!s.parse::<ModuleName>().unwrap().is_third_party(), "{s}");
        }
    }
}
