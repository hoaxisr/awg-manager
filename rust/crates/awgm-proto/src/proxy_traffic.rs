//! Трафик прокси модуля на «Обзоре» и в «Мониторе трафика» (MODULES.md §6): ответ `GET /traffic` на сокете модуля.
//! Форма и пределы здесь — и ядру, которое ответ принимает, и модулю, который его собирает.

use std::fmt;
use std::str::FromStr;

use serde::{Deserialize, Serialize};

use crate::card::cut;
use crate::guest_tunnel::{NAME_MAX, check_href, check_text, from_body};
use crate::manifest::{Manifest, hidden, text_ok};
use crate::name::{string_newtype, string_serde};

pub const LINES_MAX: usize = 32;
/// Имя устройства ядра Linux: `IFNAMSIZ` без нуля.
const DEVICE_MAX: usize = 15;

/// Id прокси у модуля, `[A-Za-z0-9_-]{1,32}`: шире `OwnId` — движки называют прокси сами.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LineId(String);

impl FromStr for LineId {
    type Err = String;

    fn from_str(s: &str) -> Result<Self, String> {
        let ok = (1..=32).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_alphanumeric() || b"_-".contains(&c));
        if ok { Ok(LineId(s.to_owned())) } else { Err(format!("id прокси {s:?}: нужно [A-Za-z0-9_-]{{1,32}}")) }
    }
}

string_newtype!(LineId);

/// Через кого прокси идёт наружу: в его счётчиках этот трафик уже есть.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Uplink {
    /// Устройство ядра Linux.
    Device(String),
    /// Другая строка этого же списка.
    Line(LineId),
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyLine {
    pub id: LineId,
    pub name: String,
    /// Накопительные байты; убыли — счёт начат заново.
    pub rx: u64,
    pub tx: u64,
    /// Нет — прямо в интернет или неизвестно.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub uplink: Option<Uplink>,
}

/// Список всегда полный: чего в нём нет, то удалено.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ProxyTraffic {
    /// Страница прокси; правила — как у `card.href`.
    pub href: String,
    pub lines: Vec<ProxyLine>,
}

impl ProxyTraffic {
    /// Ответ модуля `m`; негодный не принимается целиком. Отказ — текстом для журнала, с именем поля.
    pub fn parse(bytes: &[u8], m: &Manifest) -> Result<ProxyTraffic, String> {
        let t: ProxyTraffic = from_body(bytes)?;
        check_href(m, &t.href)?;
        if t.lines.len() > LINES_MAX {
            return Err(format!("lines: {} строк, предел {LINES_MAX}", t.lines.len()));
        }
        for (i, l) in t.lines.iter().enumerate() {
            l.check(i, &t.lines).map_err(|e| format!("lines[{i}].{e}"))?;
        }
        Ok(t)
    }
}

impl ProxyLine {
    fn check(&self, at: usize, all: &[ProxyLine]) -> Result<(), String> {
        if all[..at].iter().any(|l| l.id == self.id) {
            return Err(format!("id = {:?}: повтор", self.id.as_str()));
        }
        check_text("name", &self.name)?;
        match &self.uplink {
            Some(Uplink::Device(d)) if !(1..=DEVICE_MAX).contains(&d.len()) || !d.bytes().all(|b| b.is_ascii_graphic() && b != b'/') => {
                Err(format!("uplink.device = {d:?}: имя устройства — 1…{DEVICE_MAX} видимых ASCII без /"))
            }
            Some(Uplink::Line(to)) if *to == self.id || !all.iter().any(|l| l.id == *to) => {
                Err(format!("uplink.line = {:?}: другой строки с этим id нет", to.as_str()))
            }
            _ => Ok(()),
        }
    }
}

/// Годное `name` из строки, которую задал человек: без невидимых символов и не длиннее предела; видимого нет — `None`.
/// Иначе одно такое название лишило бы ядро всего списка.
pub fn line_name(s: &str) -> Option<String> {
    let seen: String = s.chars().filter(|c| !hidden(*c)).collect();
    Some(cut(&seen, NAME_MAX)).filter(|s| text_ok(s, NAME_MAX))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::guest_tunnel::BODY_MAX;
    use crate::guest_tunnel::tests::{doc_example, module};
    use serde_json::{Value, json};

    /// Пример ответа из документа.
    fn example() -> Value {
        doc_example("{\"href\":\"/x/x-foo/proxy\",\"lines\":[\n")
    }

    fn parse(v: &Value) -> Result<ProxyTraffic, String> {
        ProxyTraffic::parse(v.to_string().as_bytes(), &module("x-foo"))
    }

    // Мутации: `uplink` без `rename_all`; пустой `uplink` пишется.
    #[test]
    fn proxy_traffic_matches_contract_example() {
        let v = example();
        let t = parse(&v).unwrap();
        let up: Vec<_> = t.lines.iter().map(|l| l.uplink.clone()).collect();
        assert_eq!(up, [None, Some(Uplink::Device("nwg0".into())), Some(Uplink::Line("tv".parse().unwrap()))]);
        assert_eq!((t.lines[0].rx, t.lines[0].tx), (123456, 6543));
        assert_eq!(serde_json::to_value(&t).unwrap(), v);
        assert_eq!(parse(&json!({"href": "/x/x-foo", "lines": []})).unwrap().lines, []);
    }

    // Мутация: снять любую из проверок `parse` → красный её случай.
    #[test]
    fn proxy_traffic_refused_whole() {
        type Edit = fn(&mut Value);
        let of = |n: usize| (0..n).map(|i| json!({"id": format!("L_{i}"), "name": "n", "rx": 0, "tx": 0})).collect::<Value>();
        let cases: [(&str, Edit); 17] = [
            ("lines[1].id = \"nl\": повтор", |v| v["lines"][1]["id"] = json!("nl")),
            ("id прокси \"n.l\"", |v| v["lines"][0]["id"] = json!("n.l")),
            ("id прокси \"\"", |v| v["lines"][0]["id"] = json!("")),
            ("id прокси \"aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa\"", |v| v["lines"][0]["id"] = json!("a".repeat(33))),
            ("lines[0].name", |v| v["lines"][0]["name"] = json!("я".repeat(65))),
            ("lines[2].name", |v| v["lines"][2]["name"] = json!("а\u{200D}б")),
            ("href = \"/x/x-bar\"", |v| v["href"] = json!("/x/x-bar")),
            ("missing field `href`", |v| drop(v.as_object_mut().unwrap().remove("href"))),
            ("lines[1].uplink.device = \"\"", |v| v["lines"][1]["uplink"] = json!({"device": ""})),
            ("lines[1].uplink.device = \"abcdefghijklmnop\"", |v| v["lines"][1]["uplink"] = json!({"device": "abcdefghijklmnop"})),
            ("lines[1].uplink.device = \"a/b\"", |v| v["lines"][1]["uplink"] = json!({"device": "a/b"})),
            ("lines[1].uplink.line = \"tv\"", |v| v["lines"][1]["uplink"] = json!({"line": "tv"})),
            ("lines[1].uplink.line = \"zz\"", |v| v["lines"][1]["uplink"] = json!({"line": "zz"})),
            ("expected value", |v| v["lines"][1]["uplink"] = json!({"device": "nwg0", "line": "nl"})),
            ("expected value", |v| v["lines"][1]["uplink"] = json!({})),
            ("colour", |v| v["lines"][0]["colour"] = json!(1)),
            ("total", |v| v["total"] = json!(1)),
        ];
        for (want, edit) in cases {
            let mut v = example();
            edit(&mut v);
            let e = parse(&v).unwrap_err();
            assert!(e.contains(want), "{want}: {e}");
        }
        for bad in [json!(-1), json!(1.5), json!("1")] {
            let mut v = example();
            v["lines"][0]["rx"] = bad;
            parse(&v).unwrap_err();
        }
        // Пределы — включительно.
        let mut v = example();
        v["lines"] = of(33);
        assert!(parse(&v).unwrap_err().contains("33 строк"));
        v["lines"] = of(32);
        (v["lines"][0]["name"], v["lines"][0]["uplink"]) = (json!("я".repeat(64)), json!({"device": "abcdefghijklmno"}));
        v["lines"][0]["id"] = json!("A_-".repeat(10) + "zZ");
        parse(&v).unwrap();
        let long = format!("{}{}", example(), " ".repeat(BODY_MAX));
        let e = ProxyTraffic::parse(long.as_bytes(), &module("x-foo")).unwrap_err();
        assert!(e.contains(&format!("{} байт", long.len())), "{e}");
    }

    // Мутации: невидимое остаётся; без обрезки; обрезка по байтам; пустое — имя.
    #[test]
    fn line_name_is_always_accepted() {
        let long = "я".repeat(70);
        for (s, want) in [("Дом", Some("Дом".to_owned())), ("а\u{200D}\u{AD}б", Some("аб".into())), (long.as_str(), Some("я".repeat(63) + "…")), ("", None), (" \u{200B} ", None)] {
            assert_eq!(line_name(s), want, "{s:?}");
        }
        check_text("name", &line_name(&long).unwrap()).unwrap();
    }
}
