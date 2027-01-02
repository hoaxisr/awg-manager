//! Снимок таблицы соединений: записи числами, имена — в малых таблицах. Один на процесс.

use std::collections::HashMap;
use std::collections::hash_map::RandomState;
use std::hash::{BuildHasher, Hash, Hasher};
use std::io::{self, BufRead};
use std::net::{IpAddr, Ipv6Addr, SocketAddr};

use awgm_proto::card::Text;
use awgm_proto::clock::unix_now;
use awgm_proto::hotspot::Mac;
use serde::Serialize;

use crate::classify::{Devices, Kind, Route, Routes};
use crate::flows::{Exit, Flow, entry};
use crate::groups;
use crate::proc::{self, Line, MAX, STATES};
use crate::rules::Hit;
use crate::sources::Sources;

pub const TCP: u8 = 6;
pub const UDP: u8 = 17;
pub const ICMP: u8 = 1;
pub const ICMPV6: u8 = 58;

/// Имени, состояния или срока нет.
const NONE: u16 = u16::MAX;
const NO_STATE: u8 = u8::MAX;
const NO_TTL: u32 = u32::MAX;

/// Адрес: IPv4 — внутри IPv6, как `::ffff:a.b.c.d`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Addr([u8; 16]);

impl From<IpAddr> for Addr {
    fn from(ip: IpAddr) -> Addr {
        Addr(match ip {
            IpAddr::V4(ip) => ip.to_ipv6_mapped().octets(),
            IpAddr::V6(ip) => ip.octets(),
        })
    }
}

impl Addr {
    pub fn ip(self) -> IpAddr {
        Ipv6Addr::from(self.0).to_canonical()
    }

    /// Порядок адресов: IPv4 раньше IPv6, внутри — числом.
    pub fn order(self) -> (bool, Addr) {
        (self.ip().is_ipv6(), self)
    }
}

/// Запись. Номера имён — места в таблицах снимка; памяти — 80 байт, до 32 768 штук.
pub struct Rec {
    pub src: Addr,
    pub dst: Addr,
    pub bytes_in: u64,
    pub bytes_out: u64,
    pub packets: u64,
    ttl: u32,
    pub sport: u16,
    pub dport: u16,
    pub route: u16,
    pub client: u16,
    hits: u16,
    group: u16,
    flow: u16,
    /// Откуда соединение вошло в TUN Shoes.
    entry: u16,
    entry_port: u16,
    pub proto: u8,
    state: u8,
}

impl Rec {
    pub fn state(&self) -> Option<&'static str> {
        STATES.get(usize::from(self.state)).copied()
    }

    pub fn ttl(&self) -> Option<u32> {
        (self.ttl != NO_TTL).then_some(self.ttl)
    }

    pub fn bytes(&self) -> u64 {
        self.bytes_in.saturating_add(self.bytes_out)
    }
}

/// Клиент с именем. Без MAC — клиент сервера AmneziaWG.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Client {
    pub name: String,
    pub mac: Option<Mac>,
}

/// Таблица без повторов: одинаковое хранится раз.
struct Table<T> {
    list: Vec<T>,
    seen: HashMap<T, u16>,
}

impl<T: Clone + Eq + Hash> Table<T> {
    fn new() -> Table<T> {
        Table { list: Vec::new(), seen: HashMap::new() }
    }

    fn put(&mut self, value: &T) -> u16 {
        if let Some(&n) = self.seen.get(value) {
            return n;
        }
        // Значений не больше, чем записей.
        let n = self.list.len() as u16;
        self.list.push(value.clone());
        self.seen.insert(value.clone(), n);
        n
    }
}

pub struct Snapshot {
    pub id: String,
    at: u64,
    truncated: bool,
    pub recs: Vec<Rec>,
    pub routes: Vec<Route>,
    pub clients: Vec<Client>,
    hits: Vec<Vec<Hit>>,
    groups: Vec<String>,
    flows: Vec<Flow>,
    /// Адреса, с которых соединения вошли в TUN Shoes.
    entries: Vec<Addr>,
    /// Правила Shoes: в [`Flow`] — номер отсюда.
    engine_rules: Vec<Text>,
    /// Выходы Shoes: так же.
    engine_exits: Vec<Option<Exit>>,
    missing: Vec<&'static str>,
}

impl Snapshot {
    /// Читает таблицу целиком. Блокирующий.
    pub fn read(from: impl BufRead, devices: Devices, known: Sources) -> io::Result<Snapshot> {
        const { assert!(MAX < NONE as usize) };
        let mut routes = Routes::new(&known.tunnels, &known.ifaces, devices);
        let (mut recs, mut clients) = (Vec::new(), Table::new());
        let (mut hits, mut groups, mut flows, mut entries) = (Table::new(), Table::new(), Table::new(), Table::new());
        let truncated = proc::read(from, |line| {
            // Имя устройства домашней сети главнее имени клиента сервера.
            let device = line.mac.and_then(|mac| known.devices.get(&mac).map(|name| (name, Some(mac))));
            let client = device.or_else(|| known.peers.get(&line.src).map(|name| (name, None)));
            let route = routes.of(&line);
            let flow = known.flows.of(&line);
            // Движок о соединении мог и не ответить — его TUN узнаётся и так.
            let entry = entry(&line).filter(|_| flow.is_some() || routes.list[usize::from(route)].shoes);
            recs.push(Rec {
                route,
                client: client.map_or(NONE, |(name, mac)| clients.put(&Client { name: name.clone(), mac })),
                hits: known.rules.get(&line.dst).map_or(NONE, |h| hits.put(h)),
                group: known.groups.get(&groups::part(line.mark)).map_or(NONE, |g| groups.put(g)),
                flow: flow.map_or(NONE, |f| flows.put(f)),
                entry: entry.map_or(NONE, |a| entries.put(&Addr::from(a.ip()))),
                entry_port: entry.map_or(0, |a| a.port()),
                ..rec(&line)
            });
        })?;
        recs.shrink_to_fit();
        Ok(Snapshot {
            id: format!("{:x}", RandomState::new().build_hasher().finish()),
            at: unix_now(),
            truncated,
            recs,
            routes: routes.list,
            clients: clients.list,
            hits: hits.list,
            groups: groups.list,
            flows: flows.list,
            entries: entries.list,
            engine_rules: known.flows.rules,
            engine_exits: known.flows.exits,
            missing: known.missing,
        })
    }

    pub fn client(&self, r: &Rec) -> Option<&Client> {
        self.clients.get(usize::from(r.client))
    }

    pub fn hits(&self, r: &Rec) -> Option<&[Hit]> {
        self.hits.get(usize::from(r.hits)).map(Vec::as_slice)
    }

    pub fn group(&self, r: &Rec) -> Option<&str> {
        self.groups.get(usize::from(r.group)).map(String::as_str)
    }

    /// Сайт соединения, который знает движок.
    pub fn site(&self, r: &Rec) -> Option<&str> {
        self.flows.get(usize::from(r.flow))?.host.as_deref()
    }

    /// Откуда соединение вошло в TUN Shoes; не через него — `None`.
    pub fn entry(&self, r: &Rec) -> Option<SocketAddr> {
        Some(SocketAddr::new(self.entries.get(usize::from(r.entry))?.ip(), r.entry_port))
    }

    /// Правило движка, по которому идёт соединение.
    pub fn engine_rule(&self, r: &Rec) -> Option<&Text> {
        self.engine_rules.get(usize::from(self.flows.get(usize::from(r.flow))?.rule?))
    }

    /// Куда движок отправил соединение.
    pub fn engine_exit(&self, r: &Rec) -> Option<&Exit> {
        self.engine_exits.get(usize::from(self.flows.get(usize::from(r.flow))?.exit?))?.as_ref()
    }

    pub fn route(&self, r: &Rec) -> &Route {
        &self.routes[usize::from(r.route)]
    }

    /// Соединения больше нет.
    pub fn forget(&mut self, proto: u8, src: SocketAddr, dst: SocketAddr) {
        let gone = (proto, Addr::from(src.ip()), src.port(), Addr::from(dst.ip()), dst.port());
        self.recs.retain(|r| (r.proto, r.src, r.sport, r.dst, r.dport) != gone);
    }

    pub fn summary(&self) -> Summary {
        let mut sum = Summary {
            id: self.id.clone(),
            at: self.at,
            total: self.recs.len(),
            truncated: self.truncated,
            bytes_in: 0,
            bytes_out: 0,
            protocols: Protocols::default(),
            states: Vec::new(),
            routes: Vec::new(),
            missing: self.missing.clone(),
        };
        let mut states = [false; STATES.len()];
        let mut routes: Vec<_> = self.routes.iter().map(|r| (r, 0, 0u64, 0u64)).collect();
        for r in &self.recs {
            sum.bytes_in = sum.bytes_in.saturating_add(r.bytes_in);
            sum.bytes_out = sum.bytes_out.saturating_add(r.bytes_out);
            match r.proto {
                TCP => sum.protocols.tcp += 1,
                UDP => sum.protocols.udp += 1,
                ICMP | ICMPV6 => sum.protocols.icmp += 1,
                _ => {}
            }
            if let Some(seen) = states.get_mut(usize::from(r.state)) {
                *seen = true;
            }
            let (_, count, bytes_in, bytes_out) = &mut routes[usize::from(r.route)];
            *count += 1;
            *bytes_in = bytes_in.saturating_add(r.bytes_in);
            *bytes_out = bytes_out.saturating_add(r.bytes_out);
        }
        sum.states = STATES.iter().zip(states).filter(|(_, seen)| *seen).map(|(name, _)| *name).collect();
        sum.routes = routes
            .into_iter()
            .filter(|(r, count, ..)| *count > 0 || r.always)
            .map(|(r, count, bytes_in, bytes_out)| RouteSum {
                key: r.key.clone(),
                kind: r.kind,
                name: r.name.clone(),
                iface: r.iface.clone(),
                count,
                bytes_in,
                bytes_out,
            })
            .collect();
        sum
    }
}

/// Числа записи; номера имён ставит снимок.
fn rec(l: &Line) -> Rec {
    Rec {
        src: l.src.into(),
        dst: l.dst.into(),
        bytes_in: l.bytes_in,
        bytes_out: l.bytes_out,
        packets: l.packets,
        ttl: l.ttl.unwrap_or(NO_TTL),
        sport: l.sport,
        dport: l.dport,
        route: 0,
        client: NONE,
        hits: NONE,
        group: NONE,
        flow: NONE,
        entry: NONE,
        entry_port: 0,
        proto: l.proto,
        state: l.state.unwrap_or(NO_STATE),
    }
}

/// Ответ `POST /snapshot`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Summary {
    pub id: String,
    at: u64,
    total: usize,
    truncated: bool,
    bytes_in: u64,
    bytes_out: u64,
    protocols: Protocols,
    states: Vec<&'static str>,
    routes: Vec<RouteSum>,
    missing: Vec<&'static str>,
}

#[derive(Debug, Clone, Default, Serialize)]
struct Protocols {
    tcp: usize,
    udp: usize,
    icmp: usize,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct RouteSum {
    key: String,
    kind: Kind,
    name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    iface: Option<String>,
    count: usize,
    bytes_in: u64,
    bytes_out: u64,
}

#[cfg(test)]
mod tests;
