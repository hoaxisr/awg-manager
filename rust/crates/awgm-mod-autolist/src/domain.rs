//! Домен, который может стать правилом (B8). Приходит он из чужих пакетов, из файла и от человека: форма проверена в
//! одном месте, и негодный не создать.

use awgm_proto::net::is_hostname;
use serde::{Deserialize, Serialize};

/// Зоны домашней сети и служебные: в интернете их нет.
const LOCAL: [&str; 13] =
    ["local", "lan", "home", "internal", "intranet", "localdomain", "localhost", "corp", "private", "arpa", "test", "invalid", "onion"];

/// Строчными, в punycode, без точки на конце, от двух меток.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(try_from = "String")]
pub struct Domain(Box<str>);

impl Domain {
    pub fn parse(text: &str) -> Option<Domain> {
        let name = text.strip_suffix('.').unwrap_or(text).to_ascii_lowercase();
        let (_, zone) = name.rsplit_once('.')?;
        (is_hostname(&name) && !LOCAL.contains(&zone)).then(|| Domain(name.into()))
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }

    /// `other` — этот домен или его поддомен.
    pub fn covers(&self, other: &Domain) -> bool {
        other.0.strip_suffix(&*self.0).is_some_and(|head| head.is_empty() || head.ends_with('.'))
    }
}

impl TryFrom<String> for Domain {
    type Error = &'static str;

    /// Самого значения в отказе нет: он уходит в журнал.
    fn try_from(text: String) -> Result<Domain, Self::Error> {
        Domain::parse(&text).ok_or("негодный домен")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // B8. Мутации: регистр или точка на конце остаются; одна метка, адрес или домашняя зона годны → красный.
    #[test]
    fn domain_b8_takes_only_names_of_the_internet() {
        let ok = |s: &str| Domain::parse(s).map(|d| d.as_str().to_owned());
        assert_eq!(ok("Forum.Example.COM.").as_deref(), Some("forum.example.com"));
        assert_eq!(ok("xn--e1afmkfd.xn--p1ai").as_deref(), Some("xn--e1afmkfd.xn--p1ai"));
        let long = format!("{}.com", "a.".repeat(125));
        for bad in [
            "", ".", "com", "example..com", "192.0.2.1", "2001:db8::1", "[2001:db8::1]", "nas.lan", "printer.local", "1.168.192.in-addr.arpa",
            "router.home.arpa", "пример.рф", "a b.com", "_dmarc.example.com", "-a.com", "example.com:443", "*.example.com", "a.com\n", &long,
        ] {
            assert_eq!(ok(bad), None, "{bad:?}");
        }
    }

    // B8. Мутации: сравнение без границы метки; покрывает и родителя → красный.
    #[test]
    fn domain_b8_covers_itself_and_what_is_below() {
        let d = |s| Domain::parse(s).unwrap();
        let site = d("example.com");
        assert!(site.covers(&site) && site.covers(&d("a.b.example.com")));
        assert!(!site.covers(&d("notexample.com")) && !d("www.example.com").covers(&site));
    }
}
