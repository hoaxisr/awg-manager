//! Публикации KeenDNS (право `publications`): метка, пути, цели и состояние.

use std::fmt;
use std::num::NonZeroU16;
use std::str::FromStr;

use serde::{Deserialize, Deserializer, Serialize, de::Error};

use crate::error::{ErrorBody, WireCode};

use crate::manifest::plain_path;

/// Метки, занятые прошивкой (B2).
const RESERVED: &[&str] = &["no", "default", "admin", "setup", "my", "keenetic"];
const PATH_MAX: usize = 255;
const SOCK_NAME_MAX: usize = 64;
const ROUTES_MAX: usize = 16;

/// Имя публикации — одна метка DNS (B2): `^[a-z0-9]([a-z0-9-]{0,61}[a-z0-9])?$`, не из занятых.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Label(String);

/// Начало пути: `/` либо `plain_path` с `/` в начале и без `/` в конце, до 255 байт.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct PathPrefix(String);

macro_rules! checked_str {
    ($t:ident, $what:literal, $ok:expr) => {
        impl FromStr for $t {
            type Err = String;

            fn from_str(s: &str) -> Result<Self, String> {
                let ok: fn(&str) -> bool = $ok;
                if ok(s) { Ok($t(s.to_owned())) } else { Err(format!(concat!($what, " {:?} недопустимо"), s)) }
            }
        }

        impl TryFrom<String> for $t {
            type Error = String;

            fn try_from(s: String) -> Result<Self, String> {
                s.parse()
            }
        }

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
    };
}

checked_str!(Label, "имя публикации", |s| {
    let b = s.as_bytes();
    (1..=63).contains(&b.len())
        && b.iter().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || *c == b'-')
        && b[0] != b'-'
        && b[b.len() - 1] != b'-'
        && !RESERVED.contains(&s)
});

checked_str!(PathPrefix, "начало пути", |s| s == "/" || (s.len() <= PATH_MAX && s.starts_with('/') && !s.ends_with('/') && plain_path(s)));

/// Цель пути (B10): сокет в `AWGM_RUN_DIR` модуля либо порт на `127.0.0.1`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Target {
    Unix(#[serde(deserialize_with = "sock_name")] String),
    Port(NonZeroU16),
}

/// Одно имя файла, не путь: вход не выходит из рабочего каталога модуля.
fn sock_name<'de, D: Deserializer<'de>>(d: D) -> Result<String, D::Error> {
    let s = String::deserialize(d)?;
    let ok = (1..=SOCK_NAME_MAX).contains(&s.len()) && !s.contains('/') && s != "." && s != "..";
    if ok { Ok(s) } else { Err(D::Error::custom(format!("имя сокета {s:?}: одно имя файла, 1–{SOCK_NAME_MAX} байт"))) }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
pub struct Route {
    pub path_prefix: PathPrefix,
    pub target: Target,
    /// Долгие закачки (B26).
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub long_uploads: bool,
}

/// Тело `PUT /publications/{name}`: весь набор путей модуля на имени.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PublicationPut {
    #[serde(deserialize_with = "routes")]
    pub routes: Vec<Route>,
}

fn routes<'de, D: Deserializer<'de>>(d: D) -> Result<Vec<Route>, D::Error> {
    let r = Vec::<Route>::deserialize(d)?;
    if !(1..=ROUTES_MAX).contains(&r.len()) {
        return Err(D::Error::custom(format!("путей {}, нужно 1–{ROUTES_MAX}", r.len())));
    }
    // У пути одна цель: из двух пришлось бы выбирать молча.
    let twice = r.iter().enumerate().find(|(i, x)| r[..*i].iter().any(|y| y.path_prefix == x.path_prefix));
    if let Some((_, x)) = twice { Err(D::Error::custom(format!("путь {} назван дважды", x.path_prefix))) } else { Ok(r) }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationState {
    Applied,
    /// Заявка принята, но не действует: причина — `PublicationView::reason` (B8).
    NotApplied,
    /// Снята в панели.
    Removed,
}

/// Коды `PublicationView::reason`. Перевод каждого — в `externalaccess/reasons.ts` панели; её тест читает список отсюда.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum PublicationReason {
    NoKeendns,
    Foreign,
    Drifted,
    Unchecked,
    Ownerless,
    NoRight,
    /// Отказ или молчание роутера: его слова — в тексте.
    Router,
    /// Порт входа занят: чем — в тексте.
    IngressBusy,
    /// `core.json` не записан: почему — в тексте.
    SaveFailed,
    /// Долгие закачки не включились: почему — в тексте. Бывает и у `applied`.
    LongUploads,
}

impl WireCode for PublicationReason {}

/// Элемент `GET /publications`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct PublicationView {
    pub name: Label,
    /// Полное имя; нет, пока KeenDNS не настроен.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fqdn: Option<String>,
    pub state: PublicationState,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub reason: Option<ErrorBody>,
    pub routes: Vec<Route>,
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{Value, json};

    fn put(path: &str, target: Value) -> Result<PublicationPut, serde_json::Error> {
        serde_json::from_value(json!({"routes": [{"pathPrefix": path, "target": target}]}))
    }

    // B2, B10. Мутации: снять занятые имена; `untagged` у `Target`; убрать `plain_path`; снять
    // `skip_serializing_if` у `longUploads` или `deny_unknown_fields`; `>=` в пределе путей → красный.
    #[test]
    fn publication_json_roundtrip() {
        let body = json!({"routes": [
            {"pathPrefix": "/", "target": {"unix": "x.sock"}},
            {"pathPrefix": "/a/b", "target": {"port": 8080}, "longUploads": true},
        ]});
        let p: PublicationPut = serde_json::from_value(body.clone()).unwrap();
        assert_eq!((p.routes[0].long_uploads, p.routes[1].long_uploads), (false, true));
        assert_eq!(serde_json::to_value(&p).unwrap(), body);

        for (state, s) in [(PublicationState::Applied, "applied"), (PublicationState::NotApplied, "not_applied"), (PublicationState::Removed, "removed")] {
            assert_eq!(serde_json::to_value(state).unwrap(), json!(s));
        }
        for j in [
            json!({"name": "cloud", "fqdn": "cloud.h.keenetic.pro", "state": "applied", "routes": body["routes"]}),
            json!({"name": "a-1", "state": "not_applied", "reason": {"code": "no_keendns", "message": "KeenDNS не настроен"}, "routes": []}),
        ] {
            let v: PublicationView = serde_json::from_value(j.clone()).unwrap();
            assert_eq!(serde_json::to_value(&v).unwrap(), j);
        }

        for ok in ["a", "a-1", "0", &"a".repeat(63)] {
            assert_eq!(ok.parse::<Label>().unwrap().as_str(), ok);
        }
        for bad in ["Admin", "no", "default", "admin", "setup", "my", "keenetic", "a.b", "-a", "a-", "", &"a".repeat(64)] {
            assert!(serde_json::from_value::<Label>(json!(bad)).is_err(), "{bad}");
        }

        for ok in ["x", &"a".repeat(64), "..."] {
            assert!(put("/", json!({"unix": ok})).is_ok(), "{ok}");
        }
        for bad in [
            json!({"unix": "../x"}),
            json!({"unix": "a/b"}),
            json!({"unix": "."}),
            json!({"unix": ".."}),
            json!({"unix": ""}),
            json!({"unix": "a".repeat(65)}),
            json!({"port": 0}),
            json!({"host": "1.2.3.4"}),
            json!({"unix": "x", "port": 1}),
        ] {
            assert!(put("/", bad.clone()).is_err(), "{bad}");
        }

        let long = format!("/{}", "a".repeat(254));
        assert!(put(&long, json!({"port": 1})).is_ok());
        for bad in ["x", "", "/a/", "/a//b", "/a/../b", "/a%2f", &format!("{long}a")] {
            assert!(put(bad, json!({"port": 1})).is_err(), "{bad}");
        }

        let routes = |n: usize| json!({"routes": (0..n).map(|i| json!({"pathPrefix": format!("/{i}"), "target": {"port": 1}})).collect::<Vec<_>>()});
        for (n, ok) in [(0, false), (1, true), (16, true), (17, false)] {
            assert_eq!(serde_json::from_value::<PublicationPut>(routes(n)).is_ok(), ok, "{n}");
        }
        for bad in [
            json!({"routes": [{"pathPrefix": "/", "target": {"port": 1}}], "x": 1}),
            json!({"routes": [{"pathPrefix": "/", "target": {"port": 1}, "longUpload": true}]}),
        ] {
            assert!(serde_json::from_value::<PublicationPut>(bad.clone()).is_err(), "{bad}");
        }
    }

    // Мутации: без проверки; сверять только соседние → красный.
    #[test]
    fn publication_put_refuses_repeated_path() {
        let parse = |paths: &[&str]| {
            let routes: Vec<_> = paths.iter().enumerate().map(|(i, p)| json!({"pathPrefix": p, "target": {"port": i + 1}})).collect();
            serde_json::from_value::<PublicationPut>(json!({"routes": routes}))
        };
        assert!(parse(&["/a", "/a/b", "/"]).is_ok());
        for twice in [&["/a", "/a"][..], &["/a", "/b", "/a"]] {
            let e = parse(twice).unwrap_err().to_string();
            assert!(e.contains("/a") && e.contains("дважды"), "{e}");
        }
    }
}
