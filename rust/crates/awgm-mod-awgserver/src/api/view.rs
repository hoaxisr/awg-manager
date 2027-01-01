//! Ответы о серверах: из записи — всё, кроме ключей (B7); состояние — с роутера (B25).

use std::net::Ipv4Addr;

use awgm_proto::name::OwnId;
use awgm_proto::tunnel::{AwgParams, TunnelLink};
use serde::Serialize;

use crate::data::{Data, Mode, Nat, Peer, Server};
use crate::live::{Stat, Stats};
use crate::observe::{Listed, Status, status};
use crate::ops::St;

/// Строка списка (B44): без пиров.
#[derive(Serialize)]
pub struct ServerRow {
    id: OwnId,
    name: String,
    mode: Mode,
    port: u16,
    address: Ipv4Addr,
    prefix: u8,
    peers: usize,
    #[serde(skip_serializing_if = "Option::is_none")]
    restorable: Option<bool>,
    /// Клиентов на связи; нет — прочитать не удалось.
    #[serde(skip_serializing_if = "Option::is_none")]
    online: Option<usize>,
    #[serde(flatten)]
    status: Status,
    /// Как в [`ServerView::endpoint`].
    #[serde(skip_serializing_if = "Option::is_none")]
    endpoint: Option<String>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerView {
    id: OwnId,
    name: String,
    mode: Mode,
    address: Ipv4Addr,
    prefix: u8,
    port: u16,
    mtu: u16,
    public_key: String,
    asc: Masking,
    /// Заданный человеком.
    #[serde(skip_serializing_if = "Option::is_none")]
    endpoint_host: Option<String>,
    dns: Vec<String>,
    nat: Nat,
    lan_segments: Vec<String>,
    clients_access: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    policy: Option<String>,
    /// Списки доступа, привязанные к интерфейсу человеком (B24); нет — не прочитались.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub foreign_acl: Option<Vec<String>>,
    /// Принят из Keenetic (B33).
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    adopted: bool,
    /// Чем принятый в Keenetic отличается от записи; пусто — ничем, нет поля — не принят или не прочитан.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drift: Option<Vec<String>>,
    #[serde(skip_serializing_if = "Option::is_none")]
    link: Option<TunnelLink>,
    #[serde(flatten)]
    status: Status,
    /// Адрес с портом, который уйдёт в `.conf` (B21); нет — не определился.
    #[serde(skip_serializing_if = "Option::is_none")]
    endpoint: Option<String>,
    peers: Vec<PeerView>,
    /// `false` — «Восстановить» нечем (B26); иначе поля нет.
    #[serde(skip_serializing_if = "Option::is_none")]
    restorable: Option<bool>,
}

/// Маскировка без ключа защиты заголовков.
#[derive(Serialize)]
struct Masking(AwgParams);

impl Masking {
    fn of(asc: &AwgParams) -> Masking {
        Masking(AwgParams { header_protection_key: String::new(), ..asc.clone() })
    }
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PeerView {
    id: String,
    name: String,
    public_key: String,
    address: Ipv4Addr,
    enabled: bool,
    has_secret: bool,
    dns: Vec<String>,
    allowed_ips: Vec<String>,
    remote_subnets: Vec<String>,
    /// Связь и трафик (B29, B30); нет — прочитать не удалось.
    #[serde(flatten)]
    live: Option<Stat>,
}

/// Без ключа сервера создавать интерфейс нечем: выданные файлы не заработали бы.
fn restorable(s: &Server) -> Option<bool> {
    s.private_key.is_empty().then_some(false)
}

impl ServerRow {
    pub fn new(st: &St, data: &Data, list: &Listed, s: &Server, endpoint: Option<String>, live: Option<&Stats>) -> ServerRow {
        ServerRow {
            id: s.id.clone(),
            name: s.name.clone(),
            mode: s.mode,
            port: s.port,
            address: s.address,
            prefix: s.prefix,
            peers: s.peers.len(),
            restorable: restorable(s),
            online: live.map(|l| l.values().filter(|p| p.online).count()),
            status: status(list, data, &s.id, st.is_mismatched(&s.id)),
            endpoint,
        }
    }
}

impl ServerView {
    pub fn new(st: &St, data: &Data, list: &Listed, s: &Server, endpoint: Option<String>, mut live: Option<Stats>) -> ServerView {
        ServerView {
            id: s.id.clone(),
            name: s.name.clone(),
            mode: s.mode,
            address: s.address,
            prefix: s.prefix,
            port: s.port,
            mtu: s.mtu,
            public_key: s.public_key.clone(),
            asc: Masking::of(&s.asc),
            endpoint_host: s.endpoint_host.clone(),
            dns: s.dns.clone(),
            nat: s.nat,
            lan_segments: s.lan_segments.clone(),
            clients_access: s.clients_access,
            policy: s.policy.clone(),
            foreign_acl: None,
            adopted: data.is_adopted(&s.id),
            drift: None,
            link: data.owned.get(&s.id).map(|o| o.link.clone()),
            status: status(list, data, &s.id, st.is_mismatched(&s.id)),
            endpoint,
            peers: s.peers.iter().map(|p| PeerView::new(p, live.as_mut().and_then(|l| l.remove(&p.id)))).collect(),
            restorable: restorable(s),
        }
    }
}

impl PeerView {
    fn new(p: &Peer, live: Option<Stat>) -> PeerView {
        PeerView {
            id: p.id.clone(),
            name: p.name.clone(),
            public_key: p.public_key.clone(),
            address: p.address,
            enabled: p.enabled,
            has_secret: p.private_key.is_some(),
            dns: p.dns.clone(),
            allowed_ips: p.allowed_ips.clone(),
            remote_subnets: p.remote_subnets.clone(),
            live,
        }
    }
}
