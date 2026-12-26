//! Смена адреса панели (B7–B13): новые адреса открываются рядом с прежними, а остаются, только если за срок их
//! подтвердили соединением на один из них. До подтверждения в файле — прежний выбор: перезапуск его и вернёт.

use std::collections::{BTreeMap, BTreeSet};
use std::convert::Infallible;
use std::fmt;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::time::Duration;

use awgm_proto::publications::Target;
use serde::Serialize;
use subtle::ConstantTimeEq;
use tokio::time::Instant;

use super::{Cmd, Listen, Owner, address, resolve};
use crate::auth::session::secret;
use crate::bus::{Event, Resource};
use crate::ndms::ifaces::{Iface, Map};
use crate::sys::accept::Acceptor;
use crate::{data, ingress, log};

pub const CONFIRM_WAIT: Duration = Duration::from_secs(60);

#[derive(Debug, PartialEq, Eq)]
pub enum Refusal {
    /// Адрес задан флагом `--listen`.
    Fixed,
    Pending,
    Empty,
    Unknown(String),
    /// Выход в интернет или внешняя сеть: пароль роутера шёл бы там открытым текстом.
    External(String),
    NoAddress(String),
    PortBusy(SocketAddrV4),
    /// Адрес не занят по другой причине: нет дескрипторов, нет права на порт.
    Bind(SocketAddrV4, String),
    PublicationTarget,
    IngressPort,
    Store(String),
}

impl Refusal {
    pub fn reason(&self) -> &'static str {
        match self {
            Refusal::Fixed => "fixed",
            Refusal::Pending => "pending",
            Refusal::Empty => "interfaces_empty",
            Refusal::Unknown(_) => "interface_unknown",
            Refusal::External(_) => "interface_external",
            Refusal::NoAddress(_) => "interface_no_address",
            Refusal::PortBusy(_) => "port_busy",
            Refusal::Bind(..) => "bind",
            Refusal::PublicationTarget => "publication_target",
            Refusal::IngressPort => "ingress_port",
            Refusal::Store(_) => "store",
        }
    }
}

/// Подтверждает одну смену. В `Debug` не печатается.
#[derive(Clone)]
pub struct Token(String);

impl Token {
    pub fn as_str(&self) -> &str {
        &self.0
    }

    fn is(&self, got: &str) -> bool {
        self.0.as_bytes().ct_eq(got.as_bytes()).into()
    }
}

impl fmt::Debug for Token {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Token")
    }
}

#[derive(Debug)]
pub enum Changed {
    Same,
    /// `stays` — адрес, с которого просили, есть и в новом наборе.
    Pending { token: Token, left: Duration, addresses: Vec<SocketAddrV4>, stays: bool },
}

#[derive(Debug)]
pub struct View {
    pub choice: data::Listen,
    pub addresses: Vec<SocketAddrV4>,
    /// Сколько осталось ждать подтверждения.
    pub pending: Option<Duration>,
    pub choices: Vec<Choice>,
    pub fixed: bool,
}

/// Интерфейс, который можно выбрать.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub address: Ipv4Addr,
}

/// Смена, ждущая подтверждения.
pub(super) struct Trial {
    pub to: data::Listen,
    token: Token,
    until: Instant,
}

impl Listen {
    /// `at` — местный адрес соединения, с которого просят.
    pub async fn change(&self, to: data::Listen, at: SocketAddr) -> Result<Changed, Refusal> {
        self.ask(|r| Cmd::Change(to, at, r)).await.unwrap_or_else(|| Err(stopped()))
    }

    /// `false` — подтверждать нечего, токен не тот или соединение не на новом адресе. Отказ — только `Store`.
    pub async fn confirm(&self, token: &str, at: SocketAddr) -> Result<bool, Refusal> {
        self.ask(|r| Cmd::Confirm(token.to_owned(), at, r)).await.unwrap_or_else(|| Err(stopped()))
    }

    /// `None` — ядро останавливается.
    pub async fn view(&self) -> Option<View> {
        self.ask(Cmd::View).await
    }
}

fn stopped() -> Refusal {
    Refusal::Store("ядро останавливается".to_owned())
}

impl Owner {
    pub(super) async fn change(&mut self, mut to: data::Listen, at: SocketAddr) -> Result<Changed, Refusal> {
        if self.fixed {
            return Err(Refusal::Fixed);
        }
        if self.trial.is_some() {
            return Err(Refusal::Pending);
        }
        let mut seen = BTreeSet::new();
        to.interfaces.retain(|id| seen.insert(id.clone()));
        if to.interfaces.is_empty() {
            return Err(Refusal::Empty);
        }
        let map = self.map().await;
        for id in &to.interfaces {
            selectable(map.get(id).ok_or_else(|| Refusal::Unknown(id.clone()))?)?;
        }
        let now = self.store.get();
        if now.publications.claims.values().flat_map(BTreeMap::values).flatten().any(|r| r.target == Target::Port(to.port)) {
            return Err(Refusal::PublicationTarget);
        }
        if to.port.get() == ingress::ADDR.port() {
            return Err(Refusal::IngressPort);
        }
        if to.port == now.listen.port && seen == now.listen.interfaces.iter().cloned().collect() {
            self.settle(&map).await;
            return Ok(Changed::Same);
        }
        let (want, _) = resolve(&to, &map);
        let mut fresh = Vec::new();
        for &addr in want.iter().filter(|a| !self.open.contains_key(a)) {
            match Acceptor::bind(addr.into()) {
                Ok(at) => fresh.push((addr, at)),
                Err(e) => {
                    log::warn(format_args!("адрес панели: {addr}: {e}"));
                    let busy = e.kind() == ErrorKind::AddrInUse;
                    return Err(if busy { Refusal::PortBusy(addr) } else { Refusal::Bind(addr, e.to_string()) });
                }
            }
        }
        // Приём — только когда заняты все.
        for (addr, at) in fresh {
            self.open.insert(addr, self.conns.accept(at));
        }
        let token = Token(secret(&self.urandom));
        self.trial = Some(Trial { to, token: token.clone(), until: Instant::now() + CONFIRM_WAIT });
        log::info(format_args!("адрес панели: смена на {} — ждёт подтверждения {} с", list(&want), CONFIRM_WAIT.as_secs()));
        self.trim(&map).await;
        self.changed("pending");
        Ok(Changed::Pending { token, left: CONFIRM_WAIT, stays: on(at, &want), addresses: want.into_iter().collect() })
    }

    pub(super) async fn confirm(&mut self, token: &str, at: SocketAddr) -> Result<bool, Refusal> {
        let map = self.map().await;
        let Some(trial) = &self.trial else { return Ok(false) };
        let (want, _) = resolve(&trial.to, &map);
        if !trial.token.is(token) || !on(at, &want) {
            return Ok(false);
        }
        let to = trial.to.clone();
        // Сначала запись: не вышла — ждут оба набора, до срока можно подтвердить ещё раз.
        let write = self.store.update(move |c| {
            c.listen = to;
            Ok::<(), Infallible>(())
        });
        write.await.map_err(|e| Refusal::Store(e.to_string()))?;
        self.trial = None;
        log::info(format_args!("адрес панели: смена на {} подтверждена", list(&want)));
        self.trim(&map).await;
        self.changed("confirmed");
        Ok(true)
    }

    /// Срок вышел. Незанятые адреса прежнего выбора ждут своего события, как и ждали.
    pub(super) async fn expire(&mut self) {
        let map = self.map().await;
        let Some(trial) = self.trial.take() else { return };
        let (tried, _) = resolve(&trial.to, &map);
        self.trim(&map).await;
        log::info(format_args!("адрес панели: смена на {} не подтверждена — возврат к {}", list(&tried), list(self.open.keys())));
        self.changed("reverted");
    }

    pub(super) fn view(&self, map: &Map) -> View {
        let choice = |i: &Iface| {
            let label = if i.description.is_empty() { &i.id } else { &i.description };
            Some(Choice { id: i.id.clone(), label: label.clone(), address: selectable(i).ok()? })
        };
        View {
            choice: self.store.get().listen.clone(),
            addresses: self.open.keys().copied().collect(),
            pending: self.trial.as_ref().map(|t| t.until.saturating_duration_since(Instant::now())),
            choices: map.values().filter_map(choice).collect(),
            fixed: self.fixed,
        }
    }

    fn changed(&self, reason: &str) {
        self.bus.publish(Event::Invalidated { resource: Resource::Listen.into(), reason: reason.to_owned() });
    }
}

/// Кончился срок подтверждения.
pub(super) async fn expired(trial: Option<&Trial>) {
    match trial {
        Some(t) => tokio::time::sleep_until(t.until).await,
        None => std::future::pending().await,
    }
}

fn selectable(i: &Iface) -> Result<Ipv4Addr, Refusal> {
    if i.global || i.security_level == "public" {
        return Err(Refusal::External(i.id.clone()));
    }
    address(i).ok_or_else(|| Refusal::NoAddress(i.id.clone()))
}

fn on(at: SocketAddr, set: &BTreeSet<SocketAddrV4>) -> bool {
    matches!(at, SocketAddr::V4(at) if set.contains(&at))
}

/// Адреса — в строку журнала.
pub(super) fn list<'a>(set: impl IntoIterator<Item = &'a SocketAddrV4>) -> String {
    set.into_iter().map(ToString::to_string).collect::<Vec<_>>().join(", ")
}

#[cfg(test)]
#[path = "change_tests.rs"]
mod tests;
