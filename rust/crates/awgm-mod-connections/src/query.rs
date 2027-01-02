//! Запрос к снимку: отбор, порядок, страница, группы. Снимок не меняется: порядок — у номеров записей.

use std::borrow::Cow;
use std::cmp::Ordering;
use std::collections::HashMap;
use std::fmt::Write;
use std::net::{IpAddr, SocketAddr};

use awgm_proto::card::Text;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::net::is_global;
use percent_encoding::percent_decode_str;
use serde::Serialize;

use crate::flows::Exit;
use crate::proc::{Mac, STATES, mac};
use crate::rules::Hit;
use crate::snapshot::{Addr, Client, ICMP, ICMPV6, Rec, Snapshot, TCP, UDP};

const PAGE: usize = 50;
const PAGE_MAX: usize = 200;

/// Кто открыл соединение: устройство с именем — по MAC, остальные — по адресу. Он же ключ группы.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
enum Who {
    Device(Mac),
    At(Addr),
}

impl Who {
    fn of(snap: &Snapshot, r: &Rec) -> Who {
        snap.client(r).and_then(|c| c.mac).map_or(Who::At(r.src), Who::Device)
    }

    fn key(self) -> String {
        match self {
            Who::Device(mac) => mac_text(mac),
            Who::At(ip) => ip.ip().to_string(),
        }
    }
}

fn mac_text(m: Mac) -> String {
    let [a, b, c, d, e, f] = m;
    format!("{a:02x}:{b:02x}:{c:02x}:{d:02x}:{e:02x}:{f:02x}")
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Sort {
    Bytes,
    Src,
    Dst,
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum By {
    Client,
    Dst,
}

/// Разобранная строка запроса; пустое значение — то же, что его нет.
#[derive(Default)]
pub struct Query {
    route: Option<String>,
    proto: Option<&'static [u8]>,
    state: Option<&'static str>,
    /// В нижнем регистре.
    text: Option<String>,
    client: Option<Who>,
    dst: Option<Addr>,
    sort: Option<Sort>,
    desc: Option<bool>,
    by: Option<By>,
    offset: usize,
    limit: Option<usize>,
}

impl Query {
    /// Строка запроса списка соединений.
    pub fn rows(raw: &str) -> Result<Query, Fail> {
        let q = Query::parse(raw)?;
        if q.by.is_some() { Err(bad("by")) } else { Ok(q) }
    }

    /// Строка запроса групп.
    pub fn groups(raw: &str) -> Result<(Query, By), Fail> {
        let q = Query::parse(raw)?;
        if q.sort.is_some() || q.desc.is_some() {
            return Err(bad("sort, dir"));
        }
        let by = q.by.ok_or_else(|| bad("by"))?;
        Ok((q, by))
    }

    fn parse(raw: &str) -> Result<Query, Fail> {
        let mut q = Query::default();
        for pair in pairs(raw) {
            let (key, value) = pair?;
            // Имя сверяется и у пустого: опечатка в нём иначе молча дала бы неотобранный список.
            let set = !value.is_empty();
            match key {
                "route" => q.route = set.then(|| value.clone()),
                "proto" => q.proto = given(key, &value, |v| match v {
                    "tcp" => Some(&[TCP][..]),
                    "udp" => Some(&[UDP]),
                    "icmp" => Some(&[ICMP, ICMPV6]),
                    _ => None,
                })?,
                "state" => q.state = given(key, &value, |v| STATES.into_iter().find(|s| *s == v))?,
                "q" => q.text = set.then(|| value.trim().to_lowercase()),
                "client" => q.client = given(key, &value, |v| mac(v).map(Who::Device).or_else(|| address(v).map(Who::At)))?,
                "dst" => q.dst = given(key, &value, address)?,
                "sort" => q.sort = given(key, &value, |v| match v {
                    "bytes" => Some(Sort::Bytes),
                    "src" => Some(Sort::Src),
                    "dst" => Some(Sort::Dst),
                    _ => None,
                })?,
                "dir" => q.desc = given(key, &value, |v| match v {
                    "asc" => Some(false),
                    "desc" => Some(true),
                    _ => None,
                })?,
                "by" => q.by = given(key, &value, |v| match v {
                    "client" => Some(By::Client),
                    "dst" => Some(By::Dst),
                    _ => None,
                })?,
                "offset" => q.offset = given(key, &value, |v| v.parse().ok())?.unwrap_or(0),
                "limit" => q.limit = given(key, &value, |v| v.parse().ok())?,
                unknown => return Err(bad(unknown)),
            }
        }
        Ok(q)
    }

    /// Номера отобранных записей, в порядке таблицы.
    fn select(&self, snap: &Snapshot) -> Vec<u32> {
        let names: Vec<String> = if self.text.is_some() { snap.clients.iter().map(|c| c.name.to_lowercase()).collect() } else { Vec::new() };
        let mut buf = String::new();
        let mut keep = |r: &Rec| {
            self.route.as_ref().is_none_or(|k| snap.route(r).key == *k)
                && self.proto.is_none_or(|p| p.contains(&r.proto))
                && self.state.is_none_or(|s| r.state() == Some(s))
                && self.dst.is_none_or(|d| r.dst == d)
                && self.client.is_none_or(|c| Who::of(snap, r) == c)
                && self.text.as_ref().is_none_or(|t| {
                    buf.clear();
                    let name = names.get(usize::from(r.client)).map_or("", String::as_str);
                    // В строку пишется всегда.
                    let _ = write!(buf, "{}:{} {}:{} {name}", r.src.ip(), r.sport, r.dst.ip(), r.dport);
                    if let Some(host) = host(snap, r) {
                        let _ = write!(buf, " {}", host.to_lowercase());
                    }
                    buf.contains(t.as_str())
                })
        };
        snap.recs.iter().zip(0..).filter(|(r, _)| keep(r)).map(|(_, n)| n).collect()
    }

    fn page<T>(&self, all: &[T]) -> (usize, usize) {
        let from = self.offset.min(all.len());
        (from, from.saturating_add(self.limit.unwrap_or(PAGE).clamp(1, PAGE_MAX)).min(all.len()))
    }

    /// Страница соединений; по умолчанию — сначала с большим трафиком.
    pub fn list<'a>(&self, snap: &'a Snapshot) -> Rows<'a> {
        let mut found = self.select(snap);
        let at = |n: &u32| &snap.recs[*n as usize];
        let sort = self.sort.unwrap_or(Sort::Bytes);
        let order = |a: &Rec, b: &Rec| match sort {
            Sort::Bytes => a.bytes().cmp(&b.bytes()),
            Sort::Src => (a.src.order(), a.sport).cmp(&(b.src.order(), b.sport)),
            Sort::Dst => (a.dst.order(), a.dport).cmp(&(b.dst.order(), b.dport)),
        };
        let desc = self.desc.unwrap_or(sort == Sort::Bytes);
        // Сортировка устойчива: равные остаются в порядке таблицы в обе стороны.
        found.sort_by(|a, b| if desc { order(at(b), at(a)) } else { order(at(a), at(b)) });
        let (from, to) = self.page(&found);
        Rows { total: found.len(), offset: from, rows: found[from..to].iter().map(|n| Row::new(snap, at(n))).collect() }
    }

    /// Страница групп по всему отобранному, сначала — с большим трафиком.
    pub fn grouped<'a>(&self, snap: &'a Snapshot, by: By) -> Groups<'a> {
        let (mut list, mut seen) = (Vec::<Sum>::new(), HashMap::new());
        for n in self.select(snap) {
            let r = &snap.recs[n as usize];
            let (who, addr) = match by {
                By::Client => (Who::of(snap, r), r.src),
                By::Dst => (Who::At(r.dst), r.dst),
            };
            let at = *seen.entry(who).or_insert_with(|| {
                list.push(Sum { who, addr, first: r, count: 0, bytes_in: 0, bytes_out: 0 });
                list.len() - 1
            });
            let sum = &mut list[at];
            sum.count += 1;
            sum.bytes_in = sum.bytes_in.saturating_add(r.bytes_in);
            sum.bytes_out = sum.bytes_out.saturating_add(r.bytes_out);
            // У устройства адресов несколько; подпись от порядка таблицы не зависит.
            sum.addr = std::cmp::min_by_key(sum.addr, addr, |a| a.order());
        }
        list.sort_by(Sum::order);
        let (from, to) = self.page(&list);
        let groups = list[from..to].iter().map(|s| s.group(snap, by)).collect();
        Groups { total: list.len(), groups }
    }
}

struct Sum<'a> {
    who: Who,
    addr: Addr,
    first: &'a Rec,
    count: usize,
    bytes_in: u64,
    bytes_out: u64,
}

impl<'a> Sum<'a> {
    fn order(a: &Sum, b: &Sum) -> Ordering {
        let bytes = |s: &Sum| s.bytes_in.saturating_add(s.bytes_out);
        bytes(b).cmp(&bytes(a)).then(b.count.cmp(&a.count)).then_with(|| a.addr.order().cmp(&b.addr.order()))
    }

    fn group(&self, snap: &'a Snapshot, by: By) -> Group<'a> {
        let name = match by {
            By::Client => snap.client(self.first).map(|c| c.name.as_str()),
            By::Dst => host(snap, self.first),
        };
        let addr = self.addr.ip().to_string();
        let (name, sub) = match name {
            Some(name) => (name.into(), Some(addr)),
            None => (addr.into(), None),
        };
        Group { key: self.who.key(), name, sub, count: self.count, bytes_in: self.bytes_in, bytes_out: self.bytes_out }
    }
}

/// Имена и значения строки запроса; значения раскодированы.
pub fn pairs(raw: &str) -> impl Iterator<Item = Result<(&str, String), Fail>> {
    raw.split('&').filter(|p| !p.is_empty()).map(|p| {
        let (key, value) = p.split_once('=').unwrap_or((p, ""));
        let value = value.replace('+', " ");
        let value = percent_decode_str(&value).decode_utf8().map_err(|_| bad(key))?;
        Ok((key, value.into_owned()))
    })
}

/// Имя узла: его знает движок, у остальных — первое из групп роутера.
fn host<'a>(snap: &'a Snapshot, r: &Rec) -> Option<&'a str> {
    snap.site(r).or_else(|| snap.hits(r)?.first().map(|h| h.host.as_str()))
}

fn address(text: &str) -> Option<Addr> {
    text.parse::<IpAddr>().ok().map(Addr::from)
}

/// Пусто — `None`; не разобралось — отказ.
fn given<T>(key: &str, value: &str, parse: impl FnOnce(&str) -> Option<T>) -> Result<Option<T>, Fail> {
    if value.is_empty() { Ok(None) } else { parse(value).map(Some).ok_or_else(|| bad(key)) }
}

pub fn bad(key: &str) -> Fail {
    Fail::common(Code::InvalidBody, format!("параметр запроса {key}: незнакомое имя или негодное значение"))
}

#[derive(Serialize)]
pub struct Rows<'a> {
    total: usize,
    offset: usize,
    rows: Vec<Row<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Row<'a> {
    proto: Cow<'static, str>,
    src: IpAddr,
    src_port: u16,
    dst: IpAddr,
    dst_port: u16,
    /// `dst` — адрес в интернете: о нём можно спросить `whois`.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    public: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    state: Option<&'static str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    ttl: Option<u32>,
    bytes_in: u64,
    bytes_out: u64,
    packets: u64,
    route: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    client: Option<Named<'a>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    host: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    rules: Option<&'a [Hit]>,
    #[serde(skip_serializing_if = "Option::is_none")]
    engine_group: Option<&'a str>,
    #[serde(skip_serializing_if = "Option::is_none")]
    engine_rule: Option<&'a Text>,
    #[serde(skip_serializing_if = "Option::is_none")]
    engine_exit: Option<&'a Exit>,
    /// Соединение через Shoes: там его знают с этим адресом источника, разрывать надо и там.
    #[serde(skip_serializing_if = "Option::is_none")]
    shoes_src: Option<SocketAddr>,
}

/// Имя протокола; без имени — его номером.
fn proto(number: u8) -> Cow<'static, str> {
    match number {
        TCP => "tcp".into(),
        UDP => "udp".into(),
        ICMP => "icmp".into(),
        ICMPV6 => "icmpv6".into(),
        47 => "gre".into(),
        50 => "esp".into(),
        other => other.to_string().into(),
    }
}

#[derive(Serialize)]
struct Named<'a> {
    name: &'a str,
    #[serde(skip_serializing_if = "Option::is_none")]
    mac: Option<String>,
}

impl<'a> Row<'a> {
    fn new(snap: &'a Snapshot, r: &'a Rec) -> Row<'a> {
        Row {
            proto: proto(r.proto),
            src: r.src.ip(),
            src_port: r.sport,
            dst: r.dst.ip(),
            dst_port: r.dport,
            public: is_global(r.dst.ip()),
            state: r.state(),
            ttl: r.ttl(),
            bytes_in: r.bytes_in,
            bytes_out: r.bytes_out,
            packets: r.packets,
            route: &snap.route(r).key,
            client: snap.client(r).map(|Client { name, mac }| Named { name, mac: mac.map(mac_text) }),
            host: host(snap, r),
            rules: snap.hits(r),
            engine_group: snap.group(r),
            engine_rule: snap.engine_rule(r),
            engine_exit: snap.engine_exit(r),
            shoes_src: snap.entry(r),
        }
    }
}

#[derive(Serialize)]
pub struct Groups<'a> {
    total: usize,
    groups: Vec<Group<'a>>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Group<'a> {
    key: String,
    name: Cow<'a, str>,
    /// Адрес, когда в `name` не он.
    #[serde(skip_serializing_if = "Option::is_none")]
    sub: Option<String>,
    count: usize,
    bytes_in: u64,
    bytes_out: u64,
}

#[cfg(test)]
mod tests;
