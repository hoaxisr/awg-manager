//! Соединения Shoes: сайт и правило каждого. Соединение узнаётся по обеим сторонам, как их видит движок: откуда оно
//! пришло в TUN (после SNAT роутера — это адресат ответа) и куда его послал клиент.

use std::collections::HashMap;
use std::net::SocketAddr;

use awgm_proto::card::Text;
use serde::Deserialize;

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
}

#[derive(Default, Deserialize)]
#[serde(from = "Answer")]
pub struct Flows {
    by: HashMap<Key, Flow>,
    pub rules: Vec<Text>,
}

impl Flows {
    pub fn of(&self, line: &Line) -> Option<&Flow> {
        let src = SocketAddr::new(line.reply_dst?, line.reply_dport?);
        self.by.get(&(line.proto, src, SocketAddr::new(line.dst, line.dport)))
    }
}

#[derive(Deserialize)]
struct Answer {
    connections: Vec<Connection>,
    rules: Vec<Text>,
}

#[derive(Deserialize)]
struct Connection {
    proto: String,
    src: SocketAddr,
    dst: SocketAddr,
    host: Option<String>,
    rule: Option<u16>,
}

impl From<Answer> for Flows {
    fn from(Answer { connections, rules }: Answer) -> Flows {
        let known = connections.into_iter().filter_map(|c| {
            let proto = match c.proto.as_str() {
                "tcp" => TCP,
                "udp" => UDP,
                _ => return None,
            };
            Some(((proto, c.src, c.dst), Flow { host: c.host, rule: c.rule }))
        });
        Flows { by: known.collect(), rules }
    }
}

#[cfg(test)]
mod tests;
