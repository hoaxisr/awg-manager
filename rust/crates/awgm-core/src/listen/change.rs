//! Смена адреса панели (B7–B13): новые адреса открываются рядом с прежними, а остаются, только если за срок их
//! подтвердили соединением на один из них. До подтверждения в файле — прежний выбор: перезапуск его и вернёт.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io::ErrorKind;
use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4};
use std::num::NonZeroU16;
use std::time::Duration;

use awgm_proto::ports::Proto;
use awgm_proto::publications::Target;
use serde::Serialize;
use subtle::ConstantTimeEq;
use tokio::time::Instant;

use super::plan::{Shut, address, resolve};
use super::{Cmd, Listen, Owner};
use crate::auth::session::secret;
use crate::bus::{Event, Resource};
use crate::data::CoreData;
use crate::module::ports::PortKey;
use crate::ndms::ifaces::{Iface, Ifaces, Map};
use crate::ndms::transport::RciError;
use crate::store::UpdateError;
use crate::sys::accept::Acceptor;
use crate::{data, ingress, log};

pub const CONFIRM_WAIT: Duration = Duration::from_secs(60);
/// Раздел панели открывается и при молчащем роутере.
pub const SHOW_WAIT: Duration = Duration::from_secs(5);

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
    /// Запись есть, но внешняя ли сеть, ещё неизвестно: её не видел ни один список.
    Unread(String),
    PortBusy(SocketAddrV4),
    /// Адрес не занят по другой причине: нет дескрипторов, нет права на порт.
    Bind(SocketAddrV4, String),
    PublicationTarget,
    /// Порт открыл на WAN модуль.
    ModulePort,
    IngressPort,
    /// Роутер не отдал список интерфейсов.
    Router(String),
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
            Refusal::Unread(_) => "interface_unread",
            Refusal::PortBusy(_) => "port_busy",
            Refusal::Bind(..) => "bind",
            Refusal::PublicationTarget => "publication_target",
            Refusal::ModulePort => "module_port",
            Refusal::IngressPort => "ingress_port",
            Refusal::Router(_) => "router",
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

/// Строка выбора. Без адреса — только сеть, у которой его сейчас нет, и уже выбранный интерфейс: с него снимают
/// отметку.
#[derive(Debug, PartialEq, Eq, Serialize)]
pub struct Choice {
    pub id: String,
    pub label: String,
    pub address: Option<Ipv4Addr>,
}

/// Смена, ждущая подтверждения.
pub(super) struct Trial {
    pub to: data::Listen,
    token: Token,
    until: Instant,
}

impl Listen {
    /// `at` — местный адрес соединения, с которого просят.
    pub async fn change(&self, mut to: data::Listen, at: SocketAddr) -> Result<Changed, Refusal> {
        let mut seen = BTreeSet::new();
        to.interfaces.retain(|id| seen.insert(id.clone()));
        let router = |e: RciError| Refusal::Router(e.to_string());
        // Ждёт роутер вызывающий, а не владелец: тот нужен остановке.
        let (ifaces, same) = self.ask(|r| Cmd::Begin(to.clone(), r)).await.unwrap_or_else(|| Err(stopped()))?;
        if same {
            // Недостающие адреса пробуются ещё раз — и по карте, которую до сих пор не прочитали.
            let read = ifaces.snapshot(Duration::MAX).await;
            self.ask(Cmd::Settle).await.ok_or_else(stopped)?;
            return read.map(|_| Changed::Same).map_err(router);
        }
        // `ip global` и уровень хуки не несут.
        ifaces.confirm_all().await.map_err(router)?;
        self.ask(|r| Cmd::Change(to, at, r)).await.unwrap_or_else(|| Err(stopped()))
    }

    /// `false` — подтверждать нечего, токен не тот или соединение не на новом адресе. Отказ — запись не
    /// вышла или порт за это время занял модуль.
    pub async fn confirm(&self, token: &str, at: SocketAddr) -> Result<bool, Refusal> {
        self.ask(|r| Cmd::Confirm(token.to_owned(), at, r)).await.unwrap_or_else(|| Err(stopped()))
    }

    /// Свежий список — перед показом выбора: адрес сети, включённой после прошлого списка, хуки не несут, а без адреса
    /// её не выбрать. Роутер не ответил за [`SHOW_WAIT`] — показ по известному.
    pub async fn refresh(&self) {
        let Some(ifaces) = self.ask(Cmd::Ifaces).await.flatten() else { return };
        match tokio::time::timeout(SHOW_WAIT, ifaces.confirm_all()).await {
            Ok(Ok(_)) => {}
            Ok(Err(e)) => log::warn(format_args!("адрес панели: список интерфейсов: {e}")),
            Err(_) => log::warn(format_args!("адрес панели: роутер не отдал список интерфейсов за {SHOW_WAIT:?}")),
        }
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
    /// Проверки, которым список не нужен; второе — прежний ли это выбор.
    pub(super) fn begin(&self, to: &data::Listen) -> Result<(Ifaces, bool), Refusal> {
        if self.fixed {
            return Err(Refusal::Fixed);
        }
        if self.trial.is_some() {
            return Err(Refusal::Pending);
        }
        if to.interfaces.is_empty() {
            return Err(Refusal::Empty);
        }
        let now = self.store.get();
        let set = |l: &data::Listen| l.interfaces.iter().cloned().collect::<BTreeSet<_>>();
        let same = to.port == now.listen.port && set(to) == set(&now.listen);
        if !same {
            claims(&now, to.port)?;
        }
        let ifaces = self.ifaces().ok_or_else(|| Refusal::Router("карты интерфейсов ещё нет".to_owned()))?;
        Ok((ifaces, same))
    }

    /// Список к этому времени свежий.
    pub(super) async fn change(&mut self, to: data::Listen, at: SocketAddr) -> Result<Changed, Refusal> {
        // Ещё раз: пока читался список, владелец отвечал другим.
        let (_, same) = self.begin(&to)?;
        let map = self.map().await;
        if same {
            self.settle(&map).await;
            return Ok(Changed::Same);
        }
        let now = self.store.get();
        for id in &to.interfaces {
            selectable(map.get(id).ok_or_else(|| Refusal::Unknown(id.clone()))?, &now.listen)?;
        }
        let (want, _) = resolve(&to, &map);
        let mut fresh = Vec::new();
        for &addr in want.iter().filter(|a| !self.open.contains_key(a)) {
            match Acceptor::bind_ahead(addr.into()) {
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
        // Срок мог выйти, а `expire` — ещё не сработать.
        if Instant::now() >= trial.until || !trial.token.is(token) || !on(at, &want) {
            return Ok(false);
        }
        let to = trial.to.clone();
        // Сначала запись: не вышла — ждут оба набора, до срока можно подтвердить ещё раз. Заявку модуль мог сделать
        // за время ожидания.
        let write = self.store.update(move |c| {
            claims(c, to.port)?;
            c.listen = to;
            Ok(())
        });
        write.await.map_err(|e| match e {
            UpdateError::Rejected(r) => r,
            UpdateError::Io(e) => Refusal::Store(e.to_string()),
            UpdateError::Closed => stopped(),
        })?;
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
        let now = self.store.get();
        let choice = |i: &Iface| {
            let chosen = now.listen.interfaces.contains(&i.id);
            let address = match selectable(i, &now.listen) {
                Ok(ip) => Some(ip),
                Err(Refusal::NoAddress(_)) if chosen || i.kind == "Bridge" => None,
                Err(Refusal::Unread(_)) if chosen => None,
                Err(_) => return None,
            };
            let label = if i.description.is_empty() { &i.id } else { &i.description };
            Some(Choice { id: i.id.clone(), label: label.clone(), address })
        };
        View {
            choice: now.listen.clone(),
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

/// Порт занят или назван другим: вход публикаций, цель публикации, порт модуля. Порты UDP не мешают.
fn claims(c: &CoreData, port: NonZeroU16) -> Result<(), Refusal> {
    if port.get() == ingress::ADDR.port() {
        return Err(Refusal::IngressPort);
    }
    if c.publications.claims.values().flat_map(BTreeMap::values).flatten().any(|r| r.target == Target::Port(port)) {
        return Err(Refusal::PublicationTarget);
    }
    if c.ports.contains_key(&PortKey { proto: Proto::Tcp, port }) {
        return Err(Refusal::ModulePort);
    }
    Ok(())
}

/// Можно ли выбрать (Q1). Уже выбранному `ip global` не мешает.
fn selectable(i: &Iface, now: &data::Listen) -> Result<Ipv4Addr, Refusal> {
    if i.global && !now.interfaces.contains(&i.id) {
        return Err(Refusal::External(i.id.clone()));
    }
    address(i).map_err(|why| match why {
        Shut::NoAddress => Refusal::NoAddress(i.id.clone()),
        Shut::External => Refusal::External(i.id.clone()),
        Shut::Unread => Refusal::Unread(i.id.clone()),
    })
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
pub(crate) mod tests;
