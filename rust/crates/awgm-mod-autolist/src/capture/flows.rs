//! Таблица соединений (B3, B6): что стало с попыткой устройства открыть сайт. Одно соединение — один повод.

use std::collections::{HashMap, VecDeque};
use std::net::IpAddr;
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::hotspot::Mac;
use awgm_proto::net::is_global;
use serde::Serialize;
use tokio::time::Instant;

use super::hello::{self, Hello};
use super::names::Names;
use super::packet::{ACK, Body, FIN, Packet, RST, SYN, parse};
use super::socket::Head;
use crate::domain::Domain;

/// Соединений в таблице; дальше новые не наблюдаются.
pub const MAX: usize = 2048;
/// Приветствий, собираемых из кусков, разом, и байт в одном.
const PARTIAL: usize = 64;
const HELLO_MAX: usize = 4096;
/// Столько тишины — уже повод.
const SILENCE: Duration = Duration::from_secs(2);
/// Отдал больше — сайт открывается: блокировка по объёму срабатывает раньше.
const SERVED: u32 = 30 * 1024;
/// За этим возрастом запись уступает место новой.
const OLD: Duration = Duration::from_secs(120);
/// Короче записи TLS бывает только проверка, жив ли собеседник: её повтор ничего не значит.
const RECORD: u32 = 6;
/// Имя, под которым Cloudflare прячет настоящий домен (ECH): сайтом оно не бывает.
const HIDDEN: &str = "cloudflare-ech.com";

/// Что случилось с соединением.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Cause {
    /// На соединение нет ответа.
    None,
    /// После приветствия TLS тишина.
    Silent,
    /// Соединение сброшено.
    Reset,
    /// Ответ начался и замер.
    Freeze,
}

/// Соединение, которое не удалось.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Suspect {
    pub domain: Domain,
    pub cause: Cause,
    pub address: IpAddr,
    pub device: Mac,
    /// Мост, за которым устройство: id NDMS.
    pub bridge: Arc<str>,
    /// Адрес устройству назвал DNS роутера.
    pub by_router: bool,
}

#[derive(PartialEq, Eq, Hash, Clone, Copy)]
struct Key {
    client: IpAddr,
    port: u16,
    server: IpAddr,
}

enum Step {
    /// Ждёт ответа на соединение.
    Opening,
    Open,
    /// Ждёт ответа на приветствие TLS.
    Greeted { at: Instant },
    /// Сервер отвечает.
    Served,
    /// Повод отдан либо сайт открылся: повторы того же соединения не считаются.
    Done,
}

struct Flow {
    born: Instant,
    step: Step,
    /// Номер первого байта клиента: у повтора SYN он тот же.
    syn: u32,
    /// С какого номера начались данные сервера.
    base: u32,
    /// Конец отправленного клиентом.
    sent: u32,
    /// Повтор, которого сервер не подтвердил: номер, подтверждение, когда замечен.
    stuck: Option<(u32, u32, Instant)>,
    hello: Vec<u8>,
    domain: Option<Domain>,
    device: Mac,
    bridge: Arc<str>,
}

#[derive(Default)]
pub struct Table {
    flows: HashMap<Key, Flow>,
    names: Names,
    /// Кого проверить и когда. Срок у всех один, поэтому очередь сама по порядку.
    due: VecDeque<(Instant, Key)>,
    /// Соединения, которым не нашлось места.
    pub missed: u64,
    /// Поводы, у которых домена не узнать.
    pub nameless: u64,
}

impl Table {
    /// Соединений и доменов в памяти.
    pub fn sizes(&self) -> (usize, usize) {
        (self.flows.len(), self.names.len())
    }

    pub fn packet(&mut self, bridge: &Arc<str>, head: Head, raw: &[u8], now: Instant) -> Option<Suspect> {
        let Packet { src, dst, sport, dport, body } = parse(raw)?;
        match body {
            Body::Udp(answer) => {
                if head.to_device && sport == 53 {
                    self.names.learn(dst, src, answer, now);
                }
                None
            }
            Body::Tcp { seq, flags, .. } if head.to_device => {
                let key = Key { client: dst, port: dport, server: src };
                if sport == 443 { self.server(key, seq, flags, now) } else { None }
            }
            Body::Tcp { seq, ack, flags, len, data } => {
                let key = Key { client: src, port: sport, server: dst };
                if dport != 443 || !is_global(dst) {
                    None
                } else if flags & SYN != 0 {
                    self.open(key, seq, head.from, bridge, now);
                    None
                } else if flags & RST != 0 {
                    self.forget(key)
                } else {
                    self.client(key, [seq, ack], len, data, flags & FIN != 0, now)
                }
            }
        }
    }

    fn open(&mut self, key: Key, syn: u32, device: Mac, bridge: &Arc<str>, now: Instant) {
        if self.flows.get(&key).is_some_and(|f| f.syn == syn) {
            return;
        }
        if self.flows.len() >= MAX {
            self.flows.retain(|_, f| now - f.born < OLD);
        }
        // Второй предел держит очередь сроков, когда соединения открывают и бросают чаще, чем те выходят.
        if self.flows.len() >= MAX || self.due.len() >= 4 * MAX {
            self.missed += 1;
            return;
        }
        let flow = Flow {
            born: now,
            step: Step::Opening,
            syn,
            base: 0,
            sent: syn.wrapping_add(1),
            stuck: None,
            hello: Vec::new(),
            domain: None,
            device,
            bridge: bridge.clone(),
        };
        self.flows.insert(key, flow);
        self.due.push_back((now + SILENCE, key));
    }

    fn server(&mut self, key: Key, seq: u32, flags: u8, now: Instant) -> Option<Suspect> {
        let flow = self.flows.get_mut(&key)?;
        if flags & RST != 0 {
            // Сброс после ответа — обычный конец соединения.
            let refused = matches!(flow.step, Step::Opening | Step::Open | Step::Greeted { .. });
            return if refused { self.report(key, Cause::Reset, now) } else { self.forget(key) };
        }
        if flags & FIN != 0 {
            return self.forget(key);
        }
        if flags & (SYN | ACK) == SYN | ACK {
            flow.base = seq.wrapping_add(1);
            if matches!(flow.step, Step::Opening) {
                flow.step = Step::Open;
            }
        } else if matches!(flow.step, Step::Open | Step::Greeted { .. }) {
            // Фильтр пропускает от сервера только начало ответа TLS.
            flow.step = Step::Served;
        }
        None
    }

    fn forget(&mut self, key: Key) -> Option<Suspect> {
        self.flows.remove(&key);
        None
    }

    fn client(&mut self, key: Key, [seq, ack]: [u32; 2], len: u32, data: &[u8], fin: bool, now: Instant) -> Option<Suspect> {
        let room = data.first() == Some(&0x16) && self.flows.values().filter(|f| !f.hello.is_empty()).count() < PARTIAL;
        let flow = self.flows.get_mut(&key)?;
        match flow.step {
            Step::Done => return None,
            // Устройство передумало, не дождавшись ответа.
            Step::Opening | Step::Open | Step::Greeted { .. } if fin => return self.forget(key),
            Step::Opening | Step::Open => {
                // Ответ на SYN мог пройти мимо: раз клиент шлёт данные, он был.
                flow.base = ack;
                flow.step = Step::Greeted { at: now };
                flow.sent = seq.wrapping_add(len);
                flow.greet(data, room);
                self.due.push_back((now + SILENCE, key));
                return None;
            }
            // Подтверждение сдвинулось — ответ пришёл, даже если модуль его не видел.
            Step::Greeted { .. } if ack != flow.base => flow.step = Step::Served,
            Step::Greeted { .. } => {
                if seq == flow.sent {
                    flow.sent = seq.wrapping_add(len);
                    flow.greet(data, true);
                }
                return None;
            }
            Step::Served => {}
        }
        if ack.wrapping_sub(flow.base) > SERVED {
            flow.step = Step::Done;
            return None;
        }
        // Конец соединения повторяют так же, как запрос: страница замерла, и её закрыли.
        if len < RECORD && !fin {
            return None;
        }
        if seq.wrapping_sub(flow.sent) as i32 >= 0 {
            flow.sent = seq.wrapping_add(len).wrapping_add(fin.into());
            return None;
        }
        match flow.stuck {
            Some((s, a, at)) if (s, a) == (seq, ack) => {
                if now - at >= SILENCE {
                    return self.report(key, Cause::Freeze, now);
                }
            }
            _ => flow.stuck = Some((seq, ack, now)),
        }
        None
    }

    /// Когда звать [`Table::overdue`]. Кого там проверять, могло уже не стать — лишний вызов безвреден.
    pub fn next(&self) -> Option<Instant> {
        self.due.front().map(|(at, _)| *at)
    }

    /// Соединения, которые не дождались ответа.
    pub fn overdue(&mut self, now: Instant) -> Vec<Suspect> {
        let mut out = Vec::new();
        while let Some((_, key)) = self.due.pop_front_if(|(at, _)| *at <= now) {
            let cause = match self.flows.get(&key) {
                Some(Flow { step: Step::Opening, born, .. }) if now - *born >= SILENCE => Cause::None,
                Some(Flow { step: Step::Greeted { at }, .. }) if now - *at >= SILENCE => Cause::Silent,
                _ => continue,
            };
            out.extend(self.report(key, cause, now));
        }
        out
    }

    fn report(&mut self, key: Key, cause: Cause, now: Instant) -> Option<Suspect> {
        let flow = self.flows.get_mut(&key)?;
        flow.step = Step::Done;
        flow.hello = Vec::new();
        let (domain, device, bridge) = (flow.domain.take(), flow.device, flow.bridge.clone());
        let named = self.names.of(key.client, key.server, now);
        let by_router = named.as_ref().is_some_and(|n| n.by_router);
        let Some(domain) = domain.or_else(|| named?.domain) else {
            self.nameless += 1;
            return None;
        };
        Some(Suspect { domain, cause, address: key.server, device, bridge, by_router })
    }
}

impl Flow {
    /// Очередной кусок приветствия. `room` — можно ли начать собирать его из кусков.
    fn greet(&mut self, data: &[u8], room: bool) {
        let found = |stream: &[u8]| match hello::read(stream) {
            Hello::Partial => None,
            Hello::Nameless => Some(None),
            Hello::Name(name) => Some(Domain::parse(name).filter(|d| d.as_str() != HIDDEN)),
        };
        if self.hello.is_empty() {
            match found(data) {
                Some(domain) => self.domain = domain.or(self.domain.take()),
                None if room => self.hello = data.to_vec(),
                None => {}
            }
            return;
        }
        self.hello.extend(data);
        if let Some(domain) = found(&self.hello) {
            self.domain = domain;
            self.hello = Vec::new();
        } else if self.hello.len() > HELLO_MAX {
            self.hello = Vec::new();
        }
    }
}

#[cfg(test)]
mod tests;
