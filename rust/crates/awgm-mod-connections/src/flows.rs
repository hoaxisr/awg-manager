//! Соединения Shoes: сайт, правило и выход каждого. Соединение узнаётся по обеим сторонам, как их видит движок: откуда оно
//! пришло в TUN (после SNAT роутера — это адресат ответа) и куда его послал клиент.

use std::collections::HashMap;
use std::net::SocketAddr;

use awgm_proto::card::Text;
use serde::{Deserialize, Serialize};

use crate::proc::Line;
use crate::snapshot::{TCP, UDP};

pub const CONNECTIONS: &str = "shoes.connections";

type Key = (u8, SocketAddr, SocketAddr);

/// Что движок знает о соединении.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Flow {
    pub host: Option<String>,
    /// Номер в [`Flows::rules`].
    pub rule: Option<u16>,
    /// Номер в [`Flows::exits`].
    pub exit: Option<u16>,
}

/// Куда движок отправил соединение: выход и, если его выбрала группа, её название; ближняя — первой.
#[derive(Deserialize, Serialize)]
pub struct Exit {
    name: Text,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    groups: Vec<String>,
}

#[derive(Default, Deserialize)]
#[serde(from = "Answer")]
pub struct Flows {
    by: HashMap<Key, Flow>,
    pub rules: Vec<Text>,
    /// `None` — выхода с таким именем в панели уже нет.
    pub exits: Vec<Option<Exit>>,
}

impl Flows {
    pub fn of(&self, line: &Line) -> Option<&Flow> {
        self.by.get(&(line.proto, entry(line)?, SocketAddr::new(line.dst, line.dport)))
    }
}

/// Откуда соединение вышло из роутера — и вошло в TUN движка, если его маршрут туда.
pub fn entry(line: &Line) -> Option<SocketAddr> {
    Some(SocketAddr::new(line.reply_dst?, line.reply_dport?))
}

#[derive(Deserialize)]
struct Answer {
    connections: Vec<Connection>,
    rules: Vec<Text>,
    /// Shoes беты 5 их не называет.
    #[serde(default)]
    exits: Vec<Option<Exit>>,
}

#[derive(Deserialize)]
struct Connection {
    proto: String,
    src: SocketAddr,
    dst: SocketAddr,
    host: Option<String>,
    rule: Option<u16>,
    exit: Option<u16>,
}

impl From<Answer> for Flows {
    fn from(Answer { connections, rules, exits }: Answer) -> Flows {
        let known = connections.into_iter().filter_map(|c| {
            let proto = match c.proto.as_str() {
                "tcp" => TCP,
                "udp" => UDP,
                _ => return None,
            };
            Some(((proto, c.src, c.dst), Flow { host: c.host, rule: c.rule, exit: c.exit }))
        });
        Flows { by: known.collect(), rules, exits }
    }
}

#[cfg(test)]
mod tests;
