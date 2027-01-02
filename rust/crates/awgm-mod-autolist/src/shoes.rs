//! Что открыл Shoes (B9): готов ли он, куда ведёт правило «Автосписок» и чем проверять.

use std::net::{IpAddr, SocketAddr};

use awgm_proto::card::Text;
use awgm_proto::core::{Core, CoreError};
use awgm_proto::log;
use awgm_proto::net::Net;
use serde::Deserialize;

/// Ключ соседа; он же — в `reads` манифеста.
pub const KEY: &str = "shoes.entry";

#[derive(Debug, Clone, PartialEq)]
pub enum Shoes {
    /// Модуля нет.
    Absent,
    /// Модуль не работает либо не маршрутизирует.
    Waiting,
    /// Работает, но на запросы DNS устройств не отвечает: Fake DNS выключен либо запросы к нему не приходят.
    NoDns,
    /// Правила «Автосписок» нет или оно выключено.
    NoRule,
    Ready(Exit),
}

/// Чем проверять: выход правила «Автосписок» и DNS модуля Shoes.
#[derive(Debug, Clone, PartialEq)]
pub struct Exit {
    pub title: Text,
    /// Вход SOCKS5 на 127.0.0.1, который ведёт в этот выход.
    pub port: u16,
    pub dns: SocketAddr,
    fake: Vec<Net>,
}

impl Exit {
    /// Подменный адрес: домен уже идёт по правилам Shoes.
    pub fn is_fake(&self, address: IpAddr) -> bool {
        self.fake.iter().any(|n| n.contains(&Net::host(address)))
    }
}

/// Незнакомые поля пропускаются.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct Entry {
    serving: bool,
    #[serde(default)]
    fake_ips: Vec<String>,
    dns: Option<SocketAddr>,
    exit: Option<Out>,
    check_port: Option<u16>,
}

#[derive(Deserialize)]
struct Out {
    title: Text,
}

pub async fn read(core: &Core) -> Shoes {
    match core.shared::<Entry>(KEY).await {
        Ok(entry) => entry.into(),
        Err(CoreError::Api { status: 404, .. }) => Shoes::Absent,
        // Сосед стоит или ещё не поднялся: о перемене скажет событие.
        Err(CoreError::Api { status: 503, .. }) => Shoes::Waiting,
        Err(e) => {
            log::warn(format_args!("{KEY} не прочитан: {e}"));
            Shoes::Waiting
        }
    }
}

impl From<Entry> for Shoes {
    fn from(e: Entry) -> Shoes {
        if !e.serving {
            return Shoes::Waiting;
        }
        let fake: Option<Vec<Net>> = e.fake_ips.iter().map(|n| Net::parse(n)).collect();
        // Без подменных сетей не отличить сайт, который уже идёт через выход.
        let (Some(fake), Some(dns)) = (fake.filter(|f| !f.is_empty()), e.dns) else { return Shoes::NoDns };
        match (e.exit, e.check_port) {
            (Some(Out { title }), Some(port)) => Shoes::Ready(Exit { title, port, dns, fake }),
            _ => Shoes::NoRule,
        }
    }
}

#[cfg(test)]
pub mod tests {
    use super::*;
    use serde_json::{Value, json};

    /// Пример стыка: Shoes работает, правило есть.
    pub fn entry() -> Value {
        json!({"serving": true, "fakeIps": ["198.18.0.0/15", "fc00::/18"], "dns": "192.168.1.1:53",
            "exit": {"title": "Нидерланды"}, "checkPort": 41080})
    }

    pub fn shoes(entry: Value) -> Shoes {
        serde_json::from_value::<Entry>(entry).unwrap().into()
    }

    fn of(change: impl FnOnce(&mut Value)) -> Shoes {
        let mut v = entry();
        change(&mut v);
        shoes(v)
    }

    // B9. Мутации: `serving` не сверен; нет сетей или DNS — готов; нет выхода или входа — готов; незнакомое поле —
    // отказ → красный.
    #[test]
    fn shoes_b9_is_ready_only_with_everything_to_check_with() {
        let Shoes::Ready(exit) = of(|v| v["later"] = json!(1)) else { panic!("готов") };
        assert_eq!((exit.title.clone(), exit.port, exit.dns), ("Нидерланды".into(), 41080, "192.168.1.1:53".parse().unwrap()));
        let fake = |a: &str| exit.is_fake(a.parse().unwrap());
        assert!(fake("198.19.0.7") && fake("fc00::7") && !fake("198.20.0.24") && !fake("2606:4700::1"));
        assert!(matches!(of(|v| v["exit"]["title"] = json!({"ru": "Группа", "en": "Group"})), Shoes::Ready(_)));

        assert_eq!(shoes(json!({"serving": false})), Shoes::Waiting);
        assert_eq!(of(|v| v["serving"] = json!(false)), Shoes::Waiting);
        for bad in [json!([]), json!(["нет"])] {
            assert_eq!(of(|v| v["fakeIps"] = bad), Shoes::NoDns);
        }
        assert_eq!(of(|v| v["dns"] = Value::Null), Shoes::NoDns);
        // Так отвечает Shoes с выключенным Fake DNS.
        assert_eq!(shoes(json!({"serving": true, "exit": {"title": "Нидерланды"}, "checkPort": 41080})), Shoes::NoDns);
        for field in ["exit", "checkPort"] {
            assert_eq!(of(|v| v[field] = Value::Null), Shoes::NoRule);
        }
    }
}
