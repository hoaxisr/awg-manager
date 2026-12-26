//! Запись туннеля в core.json (ADR-0010). Менять запись можно только функциями этого
//! файла: `Records` без `get_mut`, поля `Tunnel` приватны, а раздел `owned` пишут лишь
//! сеттеры с видимостью `tunnel/` — «каждый владелец присваивает свои поля» держит
//! компилятор (storage B3, B12).

use std::collections::BTreeMap;
use std::io::{self, Read};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use awgm_proto::check::{CheckEdit, CheckMethod, CheckSettings};
use awgm_proto::name::ModuleName;
pub use awgm_proto::tunnel::{AwgParams, Backend, TunnelId, WanRef};
use serde::{Deserialize, Serialize};
use x25519_dalek::{PublicKey, StaticSecret};

use super::link::Link;
use super::probe::effective_url;
use crate::data::CoreData;
use crate::ndms::forms;

/// Длиннее NDMS не примет описание (tunnels B2).
const NAME_MAX: usize = 256;
const MTU: std::ops::RangeInclusive<u16> = 576..=1500;
/// Проверка туннеля (pingcheck B6): период, с, — длиннее срока пробы; порог; число пропускаемых городов.
const CHECK_INTERVAL: std::ops::RangeInclusive<u32> = 10..=3600;
const CHECK_THRESHOLD: std::ops::RangeInclusive<u32> = 1..=10;
const COLOS_MAX: usize = 64;
/// Адрес хранится в записи и дважды повторяется в каждом ответе туннеля.
const CHECK_TARGET_MAX: usize = 2048;

/// Розыгрыш id из 4 байт `rand` (старшие 30 бит); занятый — новый розыгрыш.
///
/// Допущение: ADR-0010 «ID никогда не переиспользуется» держится вероятностью — сверка
/// только с живыми записями, совпадение с удалённым — 2⁻³⁰ на розыгрыш; списка
/// удалённых ID не ведём.
pub fn generate_id(rand: &mut dyn Read, taken: &dyn Fn(&TunnelId) -> bool) -> io::Result<TunnelId> {
    loop {
        let mut b = [0u8; 4];
        rand.read_exact(&mut b)?;
        let id = TunnelId::from_u30(u32::from_be_bytes(b) >> 2);
        if !taken(&id) {
            return Ok(id);
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AwgInterface {
    pub private_key: String,
    /// `адрес/префикс`: "10.0.0.2/32", "fd00::2/128".
    pub addresses: Vec<String>,
    pub mtu: u16,
    pub dns: Vec<IpAddr>,
    pub awg: AwgParams,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct AwgPeer {
    pub public_key: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub preshared_key: Option<String>,
    /// `host:port`.
    pub endpoint: String,
    pub allowed_ips: Vec<String>,
    /// "25" | "20-30"; `None` — выключен.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub persistent_keepalive: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct EndpointRoute {
    pub ip: IpAddr,
    pub dev: String,
    /// id NDMS WAN; `None` — через родителя.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub wan: Option<String>,
    pub guard: bool,
}

/// Поставленное нами в системе — пишут только сеттеры `tunnel/`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct Owned {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    link: Option<Link>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    endpoint_route: Option<EndpointRoute>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    creating: Option<String>,
    /// Серверы имён, поставленные в NDMS и ещё не снятые.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    dns: Vec<IpAddr>,
    /// Правка не применилась: в NDMS может быть прежняя (или частично новая) запись. Снимает
    /// только полное применение из записи (задача туннеля); переживает рестарт ядра.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    stale: bool,
    /// kernel: конфигурация, с которой устройство работает, пока запись от неё отличается, —
    /// нужен холодный старт (приём, `syncconf`, всего не ставит). Ставит мутатор правки;
    /// снимает удавшийся холодный старт, «Стоп» пользователя или правка, вернувшая запись к ней.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    working: Option<Box<Working>>,
}

/// Часть записи, которую kernel применяет только холодным стартом (Р14).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::tunnel) struct Working {
    interface: AwgInterface,
    peer: AwgPeer,
}

impl Owned {
    fn is_empty(&self) -> bool {
        *self == Owned::default()
    }
}

/// Сервер, интерфейс, путь и настройки проверки: проба по одной записи говорит и о другой, если они те же.
/// Запись целиком книга проверок не хранит.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Probe {
    peer: AwgPeer,
    interface: AwgInterface,
    wan: WanRef,
    check: CheckSettings,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Tunnel {
    name: String,
    enabled: bool,
    backend: Backend,
    default_route: bool,
    wan: WanRef,
    interface: AwgInterface,
    peer: AwgPeer,
    /// Настройки проверки; умолчание в файл не пишется.
    #[serde(default, skip_serializing_if = "is_default_check")]
    check: CheckSettings,
    created_at: u64,
    /// Модуль-создатель (право `tunnels.write`); `None` — создан пользователем. Ставит
    /// только `create`, правка не трогает.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_by: Option<ModuleName>,
    /// Номер правки намерения: растёт в том же мутаторе, что и `enabled`. Выключение не
    /// нами пишется, только если намерение не менялось с принятого факта (ревью I3).
    #[serde(default, skip_serializing_if = "is_zero")]
    intent_rev: u64,
    #[serde(default, skip_serializing_if = "Owned::is_empty")]
    owned: Owned,
}

fn is_zero(n: &u64) -> bool {
    *n == 0
}

fn is_default_check(c: &CheckSettings) -> bool {
    *c == CheckSettings::default()
}

impl Tunnel {
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn enabled(&self) -> bool {
        self.enabled
    }
    pub fn backend(&self) -> Backend {
        self.backend
    }
    pub fn default_route(&self) -> bool {
        self.default_route
    }
    pub fn wan(&self) -> &WanRef {
        &self.wan
    }
    pub fn interface(&self) -> &AwgInterface {
        &self.interface
    }
    pub fn peer(&self) -> &AwgPeer {
        &self.peer
    }
    pub fn check(&self) -> &CheckSettings {
        &self.check
    }
    /// Всё, от чего зависит проба этой записи.
    pub fn probe(&self) -> Probe {
        Probe { peer: self.peer.clone(), interface: self.interface.clone(), wan: self.wan.clone(), check: self.check.clone() }
    }
    pub fn created_by(&self) -> Option<&ModuleName> {
        self.created_by.as_ref()
    }
    pub fn intent_rev(&self) -> u64 {
        self.intent_rev
    }
    pub fn link(&self) -> Option<&Link> {
        self.owned.link.as_ref()
    }
    pub fn endpoint_route(&self) -> Option<&EndpointRoute> {
        self.owned.endpoint_route.as_ref()
    }
    pub fn creating(&self) -> Option<&str> {
        self.owned.creating.as_deref()
    }
    pub fn dns_set(&self) -> &[IpAddr] {
        &self.owned.dns
    }
    pub fn stale(&self) -> bool {
        self.owned.stale
    }
    /// Включённый kernel работает не с конфигурацией записи: правка ждёт холодного старта.
    pub fn restart_pending(&self) -> bool {
        self.enabled && self.owned.working.is_some()
    }
    /// Пир, с которым работает устройство, если запись от него отличается.
    pub fn working_peer(&self) -> Option<&AwgPeer> {
        self.owned.working.as_ref().map(|w| &w.peer)
    }
    pub(in crate::tunnel) fn config(&self) -> Working {
        Working { interface: self.interface.clone(), peer: self.peer.clone() }
    }
}

/// Все записи. Внутренность приватна и `get_mut` нет: изменить запись можно только
/// функциями этого файла.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(transparent)]
pub struct Records(BTreeMap<TunnelId, Tunnel>);

impl Records {
    pub fn get(&self, id: &TunnelId) -> Option<&Tunnel> {
        self.0.get(id)
    }
    pub fn iter(&self) -> impl Iterator<Item = (&TunnelId, &Tunnel)> {
        self.0.iter()
    }
    pub fn len(&self) -> usize {
        self.0.len()
    }
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelCreate {
    pub name: String,
    /// Сразу включить (R038); нет поля — выключен.
    #[serde(default)]
    pub enabled: bool,
    pub backend: Backend,
    pub default_route: bool,
    pub wan: WanRef,
    pub interface: AwgInterface,
    pub peer: AwgPeer,
    /// Поверх умолчаний.
    pub check: Option<CheckEdit>,
}

/// Тело `PUT` (Р21): нет поля — прежнее значение; `Option` без поля — `None`.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct TunnelEdit {
    pub name: Option<String>,
    pub default_route: Option<bool>,
    pub wan: Option<WanRef>,
    pub interface: Option<InterfaceEdit>,
    pub peer: Option<PeerEdit>,
    /// Правится по полям: окно настроек и модуль ведут разные поля и друг друга не затирают.
    pub check: Option<CheckEdit>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct InterfaceEdit {
    /// `None` — оставить прежний (Р21).
    pub private_key: Option<String>,
    pub addresses: Vec<String>,
    pub mtu: u16,
    pub dns: Vec<IpAddr>,
    pub awg: AwgParams,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PeerEdit {
    pub public_key: String,
    /// `None` — оставить прежний; `Some("")` — снять (Р21).
    pub preshared_key: Option<String>,
    pub endpoint: String,
    pub allowed_ips: Vec<String>,
    pub persistent_keepalive: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecordError {
    #[error("туннель {0} уже есть")]
    Exists(TunnelId),
    #[error("туннеля {0} нет")]
    NotFound(TunnelId),
    #[error("туннель {id} — родитель для {children:?}: сначала удалить их")]
    HasChildren { id: TunnelId, children: Vec<TunnelId> },
    #[error("родительского туннеля {0} нет")]
    UnknownParent(TunnelId),
    #[error("туннель {0}: цикл через родителей")]
    Cycle(TunnelId),
    #[error("неверное значение: {0}")]
    Invalid(String),
    #[error("туннель {0} создан не этим модулем")]
    NotOwned(TunnelId),
}

/// Доказательство «туннель включён» на момент проверки (Р5).
#[derive(Debug)]
pub struct EnabledProof(());

pub fn enabled_proof(d: &CoreData, id: &TunnelId) -> Option<EnabledProof> {
    d.tunnels.get(id).filter(|t| t.enabled).map(|_| EnabledProof(()))
}

/// `by` — модуль-создатель (`None` — пользователь).
pub fn create(d: &mut CoreData, id: TunnelId, c: TunnelCreate, by: Option<ModuleName>, now: u64) -> Result<(), RecordError> {
    if d.tunnels.0.contains_key(&id) {
        return Err(RecordError::Exists(id));
    }
    let TunnelCreate { name, enabled, backend, default_route, wan, interface, mut peer, check: e_check } = c;
    peer.allowed_ips = networks(&peer.allowed_ips);
    let t = Tunnel {
        name: name.trim().to_owned(),
        enabled,
        backend,
        default_route,
        wan,
        interface,
        peer,
        check: checked(CheckSettings::default(), e_check.as_ref()),
        created_at: now,
        created_by: by,
        intent_rev: 0,
        owned: Owned::default(),
    };
    check(&t)?;
    check_parent(&d.tunnels, &id, &t.wan)?;
    check_parent_owner(&d.tunnels, &t.wan, t.created_by.as_ref())?;
    d.tunnels.0.insert(id, t);
    Ok(())
}

/// Запись с применённой правкой, без сохранения. Разбор без `..`: новое поле не
/// компилируется, пока его не отнесли к правимым или защищённым (storage B12).
/// Защищены: `enabled`, `backend`, `created_at`, `created_by`, `intent_rev`, `owned` (кроме
/// `working`: правка kernel запоминает, с чем настроено его устройство, — и у выключенного:
/// выключенный из веб-морды оставляет устройство живым, Р25).
pub fn edited(t: &Tunnel, e: &TunnelEdit) -> Result<Tunnel, RecordError> {
    let Tunnel { name, enabled, backend, default_route, wan, interface, peer, check: settings, created_at, created_by, intent_rev, owned } =
        t.clone();
    let TunnelEdit {
        name: e_name,
        default_route: e_default_route,
        wan: e_wan,
        interface: e_interface,
        peer: e_peer,
        check: e_check,
    } = e;
    let interface = match e_interface {
        None => interface,
        Some(InterfaceEdit { private_key, addresses, mtu, dns, awg }) => AwgInterface {
            private_key: private_key.clone().unwrap_or(interface.private_key),
            addresses: addresses.clone(),
            mtu: *mtu,
            dns: dns.clone(),
            awg: awg.clone(),
        },
    };
    let peer = match e_peer {
        None => peer,
        Some(PeerEdit { public_key, preshared_key, endpoint, allowed_ips, persistent_keepalive }) => AwgPeer {
            public_key: public_key.clone(),
            preshared_key: match preshared_key.as_deref() {
                None => peer.preshared_key,
                Some("") => None,
                Some(k) => Some(k.to_owned()),
            },
            endpoint: endpoint.clone(),
            allowed_ips: networks(allowed_ips),
            persistent_keepalive: persistent_keepalive.clone(),
        },
    };
    let working = t.owned.working.as_deref().cloned();
    let working = working.or_else(|| (backend == Backend::Kernel && t.link().is_some()).then(|| t.config()));
    let mut t = Tunnel {
        name: e_name.as_deref().map_or(name, |n| n.trim().to_owned()),
        enabled,
        backend,
        default_route: e_default_route.unwrap_or(default_route),
        wan: e_wan.clone().unwrap_or(wan),
        interface,
        peer,
        check: checked(settings, e_check.as_ref()),
        created_at,
        created_by,
        intent_rev,
        owned,
    };
    check(&t)?;
    let now = t.config();
    t.owned.working = working.filter(|w| *w != now).map(Box::new);
    Ok(t)
}

/// Настройки проверки с правкой: нет поля — прежнее значение.
fn checked(s: CheckSettings, e: Option<&CheckEdit>) -> CheckSettings {
    let Some(e) = e else { return s };
    let CheckSettings { enabled, method, target, interval_sec, fail_threshold, exclude_colos } = s;
    let CheckEdit {
        enabled: e_enabled,
        method: e_method,
        target: e_target,
        interval_sec: e_interval_sec,
        fail_threshold: e_fail_threshold,
        exclude_colos: e_exclude_colos,
    } = e;
    CheckSettings {
        enabled: e_enabled.unwrap_or(enabled),
        method: e_method.unwrap_or(method),
        target: e_target.as_deref().map_or(target, |t| t.trim().to_owned()),
        interval_sec: e_interval_sec.unwrap_or(interval_sec),
        fail_threshold: e_fail_threshold.unwrap_or(fail_threshold),
        exclude_colos: e_exclude_colos.clone().unwrap_or(exclude_colos),
    }
}

/// `by` — правящий модуль: правит только созданное им (`NotOwned`, запись не меняется);
/// `None` — пользователь, правит любой. Владение сверяется с записью, которую меняет правка:
/// функция зовётся в мутаторе хранилища — снимок до него не участвует.
pub fn edit(d: &mut CoreData, id: &TunnelId, e: TunnelEdit, by: Option<&ModuleName>) -> Result<(), RecordError> {
    let cur = record(&d.tunnels, id)?;
    if by.is_some_and(|m| cur.created_by.as_ref() != Some(m)) {
        return Err(RecordError::NotOwned(id.clone()));
    }
    let next = edited(cur, &e)?;
    check_parent(&d.tunnels, id, &next.wan)?;
    // Только выставляемый правкой родитель: прежний, поставленный пользователем, правке
    // модуля не мешает.
    if let Some(w) = &e.wan {
        check_parent_owner(&d.tunnels, w, by)?;
    }
    *record_mut(d, id)? = next;
    Ok(())
}

pub fn set_enabled(d: &mut CoreData, id: &TunnelId, on: bool) -> Result<(), RecordError> {
    let t = record_mut(d, id)?;
    t.enabled = on;
    t.intent_rev = t.intent_rev.wrapping_add(1);
    Ok(())
}

/// Выключение не нами (Р25): намерение снимается, только если оно включено и не менялось
/// с `rev` — иначе правки нет (`Changed::Unchanged`): «Включить» между фактом и записью
/// не затирается (ревью I3).
pub fn disable_external(d: &mut CoreData, id: &TunnelId, rev: u64) -> Result<(), RecordError> {
    let t = record(&d.tunnels, id)?;
    if !t.enabled || t.intent_rev != rev {
        return Ok(());
    }
    set_enabled(d, id, false)
}

/// Включение не нами (решение владельца 21.12, симметрично `disable_external`): намерение
/// ставится, только если оно выключено и не менялось с `rev`.
pub fn enable_external(d: &mut CoreData, id: &TunnelId, rev: u64) -> Result<(), RecordError> {
    let t = record(&d.tunnels, id)?;
    if t.enabled || t.intent_rev != rev {
        return Ok(());
    }
    set_enabled(d, id, true)
}

/// Единственный отказ удаления — дети (ADR-0010).
pub fn remove(d: &mut CoreData, id: &TunnelId) -> Result<(), RecordError> {
    record(&d.tunnels, id)?;
    let children: Vec<TunnelId> =
        d.tunnels.iter().filter(|(_, t)| t.wan == WanRef::Tunnel(id.clone())).map(|(c, _)| c.clone()).collect();
    if !children.is_empty() {
        return Err(RecordError::HasChildren { id: id.clone(), children });
    }
    d.tunnels.0.remove(id);
    Ok(())
}

/// Ссылка на систему появилась — создание закончено, `creating` больше не нужен.
pub(in crate::tunnel) fn set_link(d: &mut CoreData, id: &TunnelId, l: Option<Link>) -> Result<(), RecordError> {
    let o = &mut record_mut(d, id)?.owned;
    o.link = l;
    o.creating = None;
    Ok(())
}

pub(in crate::tunnel) fn set_creating(d: &mut CoreData, id: &TunnelId, name: Option<String>) -> Result<(), RecordError> {
    record_mut(d, id)?.owned.creating = name;
    Ok(())
}

pub(in crate::tunnel) fn set_endpoint_route(
    d: &mut CoreData,
    id: &TunnelId,
    r: Option<EndpointRoute>,
) -> Result<(), RecordError> {
    record_mut(d, id)?.owned.endpoint_route = r;
    Ok(())
}

pub(in crate::tunnel) fn set_stale(d: &mut CoreData, id: &TunnelId, stale: bool) -> Result<(), RecordError> {
    record_mut(d, id)?.owned.stale = stale;
    Ok(())
}

/// Устройство kernel настроено с `w` (`None` — устройства нет). Запись могли сменить за время
/// старта — тогда правка ждёт.
pub(in crate::tunnel) fn set_working(d: &mut CoreData, id: &TunnelId, w: Option<Working>) -> Result<(), RecordError> {
    let t = record_mut(d, id)?;
    let now = t.config();
    t.owned.working = w.filter(|w| *w != now).map(Box::new);
    Ok(())
}

pub(in crate::tunnel) fn set_dns(d: &mut CoreData, id: &TunnelId, set: Vec<IpAddr>) -> Result<(), RecordError> {
    record_mut(d, id)?.owned.dns = set;
    Ok(())
}

fn record<'a>(r: &'a Records, id: &TunnelId) -> Result<&'a Tunnel, RecordError> {
    r.0.get(id).ok_or_else(|| RecordError::NotFound(id.clone()))
}

fn record_mut<'a>(d: &'a mut CoreData, id: &TunnelId) -> Result<&'a mut Tunnel, RecordError> {
    d.tunnels.0.get_mut(id).ok_or_else(|| RecordError::NotFound(id.clone()))
}

/// Проверки значений записи — общие для `create` и `edit`.
fn check(t: &Tunnel) -> Result<(), RecordError> {
    // Только имя поля: по ошибке в нём бывает ключ, а отказ уходит вызывающему.
    let bad = |what: &str| Err(RecordError::Invalid(what.to_owned()));
    if t.name.is_empty() || t.name.len() > NAME_MAX {
        return bad("имя: не пустое и не длиннее 256 байт");
    }
    if !MTU.contains(&t.interface.mtu) {
        return bad("mtu 576…1500");
    }
    if !is_key(&t.interface.private_key) {
        return bad("privateKey");
    }
    if !is_key(&t.peer.public_key) {
        return bad("publicKey");
    }
    if t.peer.preshared_key.as_deref().is_some_and(|k| !is_key(k)) {
        return bad("presharedKey");
    }
    // Без адреса интерфейс не работает (Go 2.x требует Address).
    if t.interface.addresses.is_empty() {
        return bad("адрес интерфейса");
    }
    if !t.interface.addresses.iter().all(|a| is_prefix(a)) {
        return bad("адрес интерфейса");
    }
    if !t.peer.allowed_ips.iter().all(|a| is_prefix(a)) {
        return bad("allowedIps");
    }
    if !is_endpoint(&t.peer.endpoint) {
        return bad("endpoint host:port");
    }
    // Выключенный keepalive — только `None`: "0" и "" не значат «выкл.» неявно.
    if t.peer.persistent_keepalive.as_deref().is_some_and(|k| !is_keepalive(k)) {
        return bad("persistentKeepalive N | A-B, 1…65535");
    }
    if let WanRef::Iface(i) = &t.wan
        && (i.is_empty() || i.trim() != i)
    {
        return bad("wan: id интерфейса пустой или с пробелами");
    }
    // NativeWG через другой туннель не ходит (Р26).
    if t.backend == Backend::NativeWg && matches!(t.wan, WanRef::Tunnel(_)) {
        return bad("nativewg через туннель");
    }
    // Маршрут по умолчанию через nativewg бэкенд не ставит и не снимает (R4): флаг молча
    // ничего бы не делал.
    if t.backend == Backend::NativeWg && t.default_route {
        return bad("маршрут по умолчанию у nativewg не поддерживается");
    }
    let c = &t.check;
    if !CHECK_INTERVAL.contains(&c.interval_sec) {
        return bad("check.intervalSec 10…3600");
    }
    if !CHECK_THRESHOLD.contains(&c.fail_threshold) {
        return bad("check.failThreshold 1…10");
    }
    if c.target.len() > CHECK_TARGET_MAX {
        return bad("check.target: не длиннее 2048 байт");
    }
    // Адрес способа `warp` постоянный: заданный молча ничего бы не делал.
    if c.method == CheckMethod::Warp && !c.target.is_empty() {
        return bad("check.target: у способа warp не задаётся");
    }
    if !is_check_url(&effective_url(c)) {
        return bad("check.target: адрес http://узел[:порт][/путь], только IPv4 или имя; https не проверяется");
    }
    if c.exclude_colos.len() > COLOS_MAX {
        return bad("check.excludeColos: не больше 64");
    }
    if !c.exclude_colos.iter().all(|k| is_colo(k)) {
        return bad("check.excludeColos: код города [A-Z0-9]{1,7}");
    }
    Ok(())
}

/// Родитель существует, не сам туннель, цепочка родителей не возвращается к `id` (Q12).
fn check_parent(r: &Records, id: &TunnelId, wan: &WanRef) -> Result<(), RecordError> {
    let WanRef::Tunnel(p) = wan else { return Ok(()) };
    if p == id {
        return Err(RecordError::Cycle(id.clone()));
    }
    let mut cur = record(r, p).map_err(|_| RecordError::UnknownParent(p.clone()))?;
    // Цепочка длиннее числа записей — сама замкнута (файл правили руками): тоже цикл.
    for _ in 0..r.len() {
        match &cur.wan {
            WanRef::Tunnel(next) if next == id => return Err(RecordError::Cycle(id.clone())),
            WanRef::Tunnel(next) => match r.0.get(next) {
                Some(t) => cur = t,
                None => return Ok(()),
            },
            _ => return Ok(()),
        }
    }
    Err(RecordError::Cycle(id.clone()))
}

/// Модуль (`by`) ведёт туннель только через свой туннель: родитель, созданный пользователем
/// или другим модулем, — `NotOwned(родитель)`. Пользователь (`None`) — через любой. Зовётся
/// после `check_parent`: родитель существует.
fn check_parent_owner(r: &Records, wan: &WanRef, by: Option<&ModuleName>) -> Result<(), RecordError> {
    match (wan, by) {
        (WanRef::Tunnel(p), Some(m)) if record(r, p)?.created_by.as_ref() != Some(m) => Err(RecordError::NotOwned(p.clone())),
        _ => Ok(()),
    }
}

/// Ключ WireGuard: каноничный base64 от 32 байт (43 символа и `=`; в последнем символе
/// данных младшие 2 бита — заполнение, нули).
pub(in crate::tunnel) fn is_key(s: &str) -> bool {
    key_bytes(s).is_some()
}

fn key_bytes(s: &str) -> Option<[u8; 32]> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let b: &[u8; 44] = s.as_bytes().try_into().ok()?;
    let (mut key, mut n, mut acc, mut bits) = ([0; 32], 0, 0u32, 0);
    for &c in &b[..43] {
        acc = acc << 6 | u32::from(val(c)?);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            key[n] = (acc >> bits) as u8;
            n += 1;
        }
    }
    // 43 знака — 258 бит: последние два — нули.
    (b[43] == b'=' && acc & 3 == 0).then_some(key)
}

/// Открытый ключ интерфейса (R036). Запись проверена (`check`): `None` — только у правленной
/// руками.
pub fn public_key(i: &AwgInterface) -> Option<String> {
    let secret = StaticSecret::from(key_bytes(&i.private_key)?);
    Some(forms::base64(PublicKey::from(&secret).as_bytes()))
}

/// Десятичное число без ведущих нулей ("0" — можно).
fn number(s: &str) -> Option<u32> {
    let canon = !s.is_empty() && s.bytes().all(|c| c.is_ascii_digit()) && (s == "0" || !s.starts_with('0'));
    canon.then(|| s.parse().ok()).flatten()
}

/// `N` или `A-B`, 1 ≤ A ≤ B ≤ 65535.
pub(in crate::tunnel) fn is_keepalive(s: &str) -> bool {
    let secs = |v: &str| number(v).filter(|n| (1..=65535).contains(n));
    match s.split_once('-') {
        None => secs(s).is_some(),
        Some((a, b)) => matches!((secs(a), secs(b)), (Some(a), Some(b)) if a <= b),
    }
}

/// Имя хоста LDH: метки 1…63 из `[A-Za-z0-9-]`, не с `-` по краям, всё ≤ 253; последняя
/// метка не из одних цифр (RFC 3696 §2: такое — испорченный IPv4, а не имя).
fn is_hostname(s: &str) -> bool {
    s.len() <= 253
        && !s.rsplit('.').next().is_some_and(|l| l.bytes().all(|c| c.is_ascii_digit()))
        && s.split('.').all(|l| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

/// `адрес/префикс`.
/// allowedIps — адресом сети, IPv6 — каноничным текстом (ревью приёмки задачи 17): NDMS
/// и дамп ядра держат сеть, и запись сравнивается с ними без лишних снятий. Не префикс —
/// как есть: отвергнет `check`.
fn networks(list: &[String]) -> Vec<String> {
    list.iter()
        .map(|s| {
            let net = s.split_once('/').filter(|_| is_prefix(s)).and_then(|(a, p)| {
                let p: u32 = p.parse().ok()?;
                let ip = match a.parse::<IpAddr>().ok()? {
                    IpAddr::V4(v) => IpAddr::V4(Ipv4Addr::from(u32::from(v) & u32::MAX.checked_shl(32 - p).unwrap_or(0))),
                    IpAddr::V6(v) => IpAddr::V6(Ipv6Addr::from(u128::from(v) & u128::MAX.checked_shl(128 - p).unwrap_or(0))),
                };
                Some(format!("{ip}/{p}"))
            });
            net.unwrap_or_else(|| s.clone())
        })
        .collect()
}

pub(in crate::tunnel) fn is_prefix(s: &str) -> bool {
    let Some((a, p)) = s.split_once('/') else { return false };
    let max = match a.parse::<IpAddr>() {
        Ok(IpAddr::V4(_)) => 32,
        Ok(IpAddr::V6(_)) => 128,
        Err(_) => return false,
    };
    number(p).is_some_and(|p| p <= max)
}

/// `host:port`: имя LDH, IPv4 или IPv6 в скобках; порт 1…65535.
pub(in crate::tunnel) fn is_endpoint(s: &str) -> bool {
    let Some((host, port)) = s.rsplit_once(':') else { return false };
    let host_ok = match host.strip_prefix('[').and_then(|h| h.strip_suffix(']')) {
        Some(v6) => v6.parse::<Ipv6Addr>().is_ok(),
        // `_` бывает в именах серверов и резолверу годится; NDMS имени не видит — только адрес.
        None => host.parse::<Ipv4Addr>().is_ok() || is_hostname(&host.replace('_', "a")),
    };
    host_ok && number(port).is_some_and(|p| (1..=65535).contains(&p))
}

/// Адрес проверки: `http`, IPv4 или имя, порт 1…65535. Логин с паролем не принимаются: адрес виден в ответах.
fn is_check_url(s: &str) -> bool {
    let Ok(u) = s.parse::<hyper::Uri>() else { return false };
    let (Some(a), Some(host)) = (u.authority(), u.host()) else { return false };
    let port = a.as_str().strip_prefix(host);
    u.scheme_str() == Some("http")
        && (host.parse::<Ipv4Addr>().is_ok() || is_hostname(host))
        && port.is_some_and(|p| p.is_empty() || p.strip_prefix(':').and_then(number).is_some_and(|p| (1..=65535).contains(&p)))
}

/// Код города Cloudflare; проба сравнивает его с ответом в верхнем регистре.
fn is_colo(s: &str) -> bool {
    (1..=7).contains(&s.len()) && s.bytes().all(|c| c.is_ascii_uppercase() || c.is_ascii_digit())
}

/// Годная заготовка туннеля для тестов соседних модулей `tunnel/`.
#[cfg(test)]
pub(in crate::tunnel) fn sample(name: &str) -> TunnelCreate {
    let key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    TunnelCreate {
        name: name.into(),
        enabled: false,
        backend: Backend::Kernel,
        default_route: false,
        wan: WanRef::Auto,
        interface: AwgInterface {
            private_key: key.into(),
            addresses: vec!["10.0.0.2/32".into()],
            mtu: 1420,
            dns: vec![],
            awg: AwgParams::default(),
        },
        peer: AwgPeer {
            public_key: key.into(),
            preshared_key: None,
            endpoint: "192.0.2.1:51820".into(),
            allowed_ips: vec!["0.0.0.0/0".into()],
            persistent_keepalive: None,
        },
        check: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data::CORE_SCHEMA;
    use crate::store::{self, StoreError, UpdateError};
    use crate::testutil::TmpDir;

    const KEY_A: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
    const KEY_B: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    const KEY_C: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=";

    fn id(s: &str) -> TunnelId {
        s.parse().unwrap()
    }

    fn new(name: &str) -> TunnelCreate {
        TunnelCreate {
            name: name.into(),
            enabled: false,
            backend: Backend::Kernel,
            default_route: false,
            wan: WanRef::Auto,
            interface: AwgInterface {
                private_key: KEY_A.into(),
                addresses: vec!["10.0.0.2/32".into(), "fd00::2/128".into()],
                mtu: 1420,
                dns: vec!["1.1.1.1".parse().unwrap()],
                awg: AwgParams { jc: 4, h1: "1".into(), i1: "<b 0x01>".into(), ..AwgParams::default() },
            },
            peer: AwgPeer {
                public_key: KEY_B.into(),
                preshared_key: Some(KEY_C.into()),
                endpoint: "vpn.example.net:51820".into(),
                allowed_ips: vec!["0.0.0.0/0".into(), "::/0".into()],
                persistent_keepalive: Some("25".into()),
            },
            check: None,
        }
    }

    fn with(ids: &[&str]) -> CoreData {
        let mut d = CoreData::default();
        for (n, i) in ids.iter().enumerate() {
            create(&mut d, id(i), new(&format!("tun{n}")), None, 1_700_000_000 + n as u64).unwrap();
        }
        d
    }

    fn child(name: &str, parent: &str) -> TunnelCreate {
        TunnelCreate { wan: WanRef::Tunnel(id(parent)), ..new(name) }
    }

    fn link() -> Link {
        Link::from_system(Backend::Kernel, "OpkgTun3".into(), "opkgtun3".into())
    }

    fn route() -> EndpointRoute {
        EndpointRoute { ip: "203.0.113.5".parse().unwrap(), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: true }
    }

    fn full_edit() -> TunnelEdit {
        TunnelEdit {
            name: Some("renamed".into()),
            default_route: Some(true),
            wan: Some(WanRef::Iface("PPPoE0".into())),
            interface: Some(InterfaceEdit {
                private_key: Some(KEY_C.into()),
                addresses: vec!["10.9.9.2/24".into()],
                mtu: 1280,
                dns: vec![],
                awg: AwgParams::default(),
            }),
            peer: Some(PeerEdit {
                public_key: KEY_A.into(),
                preshared_key: Some(KEY_B.into()),
                endpoint: "[2001:db8::1]:443".into(),
                allowed_ips: vec!["10.0.0.0/8".into()],
                persistent_keepalive: None,
            }),
            check: Some(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() }),
        }
    }

    fn json(d: &CoreData) -> Vec<u8> {
        serde_json::to_vec_pretty(d).unwrap()
    }

    // Мутация: без проверки занятости → вторая create затирает первую, красный.
    #[tokio::test]
    async fn storage_b5_create_refuses_existing_id() {
        let dir = TmpDir::new("t3-b5");
        let p = dir.join("core.json");
        let h = store::load::<CoreData>(p.clone(), CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
        h.update(|d| create(d, id("t-aaaaaa"), new("first"), None, 1)).await.unwrap();
        let before = std::fs::read(&p).unwrap();
        let r = h.update(|d| create(d, id("t-aaaaaa"), new("second"), None, 2)).await;
        assert!(matches!(r, Err(UpdateError::Rejected(RecordError::Exists(ref i))) if *i == id("t-aaaaaa")), "{r:?}");
        assert_eq!(std::fs::read(&p).unwrap(), before);
        assert_eq!(h.get().tunnels.get(&id("t-aaaaaa")).unwrap().name(), "first");
    }

    fn owned_all(d: &mut CoreData, i: &TunnelId) {
        set_enabled(d, i, true).unwrap();
        set_link(d, i, Some(link())).unwrap();
        set_endpoint_route(d, i, Some(route())).unwrap();
        set_creating(d, i, Some("OpkgTun4".into())).unwrap();
        set_dns(d, i, vec!["10.0.0.1".parse().unwrap()]).unwrap();
        set_stale(d, i, true).unwrap();
    }

    // Приёмка задачи 17: allowedIps — адрес сети и каноничный IPv6 при приёме записи
    // (создание и правка): запись, NDMS и дамп ядра сравниваются равными. Мутация: без
    // нормализации → красный.
    #[test]
    fn tunnels_record_allowed_ips_normalised() {
        let i = id("t-aaaaaa");
        let mut d = CoreData::default();
        let mut c = new("x");
        c.peer.allowed_ips = vec!["10.0.0.2/24".into(), "fd00:0250::1/64".into(), "0.0.0.0/0".into()];
        create(&mut d, i.clone(), c, None, 7).unwrap();
        assert_eq!(d.tunnels.get(&i).unwrap().peer().allowed_ips, ["10.0.0.0/24", "fd00:250::/64", "0.0.0.0/0"]);
        let p = d.tunnels.get(&i).unwrap().peer().clone();
        let pe = PeerEdit {
            public_key: p.public_key,
            preshared_key: None,
            endpoint: p.endpoint,
            allowed_ips: vec!["192.168.77.1/16".into(), "fd00:0250::/64".into(), "10.1.2.3/32".into()],
            persistent_keepalive: None,
        };
        edit(&mut d, &i, TunnelEdit { peer: Some(pe), ..TunnelEdit::default() }, None).unwrap();
        assert_eq!(d.tunnels.get(&i).unwrap().peer().allowed_ips, ["192.168.0.0/16", "fd00:250::/64", "10.1.2.3/32"]);
    }

    // Мутация: edited сбрасывает `owned`/`enabled` → красный.
    #[test]
    fn storage_b12_edit_touches_only_editable() {
        let i = id("t-aaaaaa");
        let mut d = CoreData::default();
        // NativeWg — не значение по умолчанию: подмена `backend` в правке видна.
        create(&mut d, i.clone(), TunnelCreate { backend: Backend::NativeWg, ..new("x") }, None, 7).unwrap();
        owned_all(&mut d, &i);
        let before = d.tunnels.get(&i).unwrap().clone();
        // `default_route` у nativewg запрещён (R4); его правка — в tunnels_r4_….
        edit(&mut d, &i, TunnelEdit { default_route: None, ..full_edit() }, None).unwrap();
        let t = d.tunnels.get(&i).unwrap();
        assert!(t.enabled());
        assert_eq!(t.link().map(|l| (l.backend(), l.ndms(), l.kernel())), Some((Backend::Kernel, "OpkgTun3", "opkgtun3")));
        assert_eq!(t.endpoint_route(), Some(&route()));
        assert_eq!(t.creating(), Some("OpkgTun4"));
        assert_eq!(t.dns_set(), before.dns_set());
        assert!(t.stale());
        assert_eq!(t.backend(), before.backend());
        assert_eq!(t.created_at, before.created_at);
        // Правимые — новые.
        assert_eq!(t.name(), "renamed");
        assert_eq!(t.wan(), &WanRef::Iface("PPPoE0".into()));
        assert_eq!(t.interface().mtu, 1280);
        assert_eq!(t.interface().private_key, KEY_C);
        assert_eq!(t.peer().endpoint, "[2001:db8::1]:443");
        assert_eq!(t.peer().persistent_keepalive, None);
        assert_eq!(t.check(), &CheckSettings { interval_sec: 60, ..CheckSettings::default() });
    }

    // Р14: правка kernel помнит, с чем устройство работает: первую из двух подряд; вернулась к ней —
    // забыто. nativewg и туннелю без записи помнить нечего; имя и WAN перезапуска не просят.
    // Мутация: помнится последняя / у nativewg тоже / у выключенного нет → красный.
    #[test]
    fn tunnels_r14_edit_remembers_working_config() {
        let i = id("t-aaaaaa");
        let mtu = |d: &CoreData, mtu| {
            let i = d.tunnels.get(&i).unwrap().interface().clone();
            let e = InterfaceEdit { private_key: None, addresses: i.addresses, mtu, dns: i.dns, awg: i.awg };
            TunnelEdit { interface: Some(e), ..TunnelEdit::default() }
        };
        for (backend, linked) in [(Backend::Kernel, true), (Backend::Kernel, false), (Backend::NativeWg, true)] {
            let mut d = CoreData::default();
            create(&mut d, i.clone(), TunnelCreate { backend, ..new("x") }, None, 7).unwrap();
            if linked {
                set_link(&mut d, &i, Some(link())).unwrap();
            }
            let was = d.tunnels.get(&i).unwrap().config();
            let rest = TunnelEdit { name: Some("renamed".into()), wan: Some(WanRef::Iface("PPPoE0".into())), ..TunnelEdit::default() };
            edit(&mut d, &i, rest, None).unwrap();
            assert_eq!(d.tunnels.get(&i).unwrap().owned.working, None);
            for m in [1300, 1290] {
                let e = mtu(&d, m);
                edit(&mut d, &i, e, None).unwrap();
            }
            let want = (backend == Backend::Kernel && linked).then(|| Box::new(was));
            let t = d.tunnels.get(&i).unwrap();
            assert_eq!((&t.owned.working, t.restart_pending()), (&want, false));
            set_enabled(&mut d, &i, true).unwrap();
            assert_eq!(d.tunnels.get(&i).unwrap().restart_pending(), want.is_some());
            let e = mtu(&d, 1420);
            edit(&mut d, &i, e, None).unwrap();
            assert_eq!(d.tunnels.get(&i).unwrap().owned.working, None);
        }
    }

    // Мутация: edit заменяет запись целиком (owned из правки, а не из текущей) → красный.
    #[tokio::test]
    async fn storage_b3_edit_keeps_owned_set_between_read_and_write() {
        for link_first in [true, false] {
            let dir = TmpDir::new("t3-b3");
            let p = dir.join("core.json");
            let h = store::load::<CoreData>(p.clone(), CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
            let i = id("t-aaaaaa");
            h.update(move |d| create(d, i, new("x"), None, 1)).await.unwrap();
            let i = id("t-aaaaaa");
            let set = {
                let i = i.clone();
                move |d: &mut CoreData| set_link(d, &i, Some(link()))
            };
            let ed = {
                let i = i.clone();
                move |d: &mut CoreData| edit(d, &i, full_edit(), None)
            };
            if link_first {
                h.update(set).await.unwrap();
                h.update(ed).await.unwrap();
            } else {
                h.update(ed).await.unwrap();
                h.update(set).await.unwrap();
            }
            let on_disk: CoreData = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
            let t = on_disk.tunnels.get(&i).unwrap();
            assert_eq!(t.link(), Some(&link()), "link_first={link_first}");
            assert_eq!(t.name(), "renamed", "link_first={link_first}");
        }
    }

    #[test]
    fn storage_b11_remove_refuses_parent_with_children() {
        let mut d = with(&["t-aaaaaa"]);
        create(&mut d, id("t-bbbbbb"), child("b", "t-aaaaaa"), None, 2).unwrap();
        create(&mut d, id("t-cccccc"), child("c", "t-aaaaaa"), None, 3).unwrap();
        let r = remove(&mut d, &id("t-aaaaaa"));
        assert_eq!(
            r,
            Err(RecordError::HasChildren { id: id("t-aaaaaa"), children: vec![id("t-bbbbbb"), id("t-cccccc")] })
        );
        assert_eq!(d.tunnels.len(), 3);
        remove(&mut d, &id("t-bbbbbb")).unwrap();
        remove(&mut d, &id("t-cccccc")).unwrap();
        remove(&mut d, &id("t-aaaaaa")).unwrap();
        assert_eq!(d.tunnels.len(), 0);
    }

    #[tokio::test]
    async fn storage_core_json_with_tunnels_roundtrip() {
        let dir = TmpDir::new("t3-rt");
        let p = dir.join("core.json");
        let mut d = with(&["t-aaaaaa", "t-bbbbbb"]);
        owned_all(&mut d, &id("t-bbbbbb"));
        std::fs::write(&p, json(&d)).unwrap();
        let h = store::load::<CoreData>(p.clone(), CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
        assert_eq!(*h.get(), d);
        // Пустой `owned` не пишется; заполненный — пишется.
        let v: serde_json::Value = serde_json::from_slice(&json(&d)).unwrap();
        assert!(v["tunnels"]["t-aaaaaa"].get("owned").is_none(), "{v}");
        assert_eq!(v["tunnels"]["t-bbbbbb"]["owned"]["link"]["ndms"], "OpkgTun3");
        assert_eq!(v["tunnels"]["t-aaaaaa"]["wan"], "auto");
        assert_eq!(v["tunnels"]["t-aaaaaa"]["backend"], "kernel");

        let mut v = v;
        v["tunnels"]["t-aaaaaa"]["bogusField"] = serde_json::json!(1);
        std::fs::write(&p, serde_json::to_vec_pretty(&v).unwrap()).unwrap();
        let r = store::load::<CoreData>(p.clone(), CORE_SCHEMA, |m| crate::log::warn(m));
        assert!(matches!(&r, Err(StoreError::Parse { msg, .. }) if msg.contains("bogusField")), "{:?}", r.err());
    }

    #[test]
    fn storage_record_not_found_for_missing_id() {
        let mut d = with(&["t-aaaaaa"]);
        let before = d.clone();
        let m = id("t-zzzzzz");
        let nf = Err(RecordError::NotFound(m.clone()));
        assert_eq!(edit(&mut d, &m, full_edit(), None), nf);
        assert_eq!(set_enabled(&mut d, &m, true), nf);
        assert_eq!(remove(&mut d, &m), nf);
        assert_eq!(set_link(&mut d, &m, Some(link())), nf);
        assert_eq!(set_creating(&mut d, &m, Some("OpkgTun4".into())), nf);
        assert_eq!(set_endpoint_route(&mut d, &m, Some(route())), nf);
        assert_eq!(set_dns(&mut d, &m, vec!["10.0.0.1".parse().unwrap()]), nf);
        assert_eq!(d, before);
    }

    // Мутация: отсутствующий ключ затирается пустым → красный.
    #[test]
    fn storage_r21_edit_without_keys_keeps_them() {
        let i = id("t-aaaaaa");
        let mut d = with(&["t-aaaaaa"]);
        let mut e = full_edit();
        e.interface.as_mut().unwrap().private_key = None;
        e.peer.as_mut().unwrap().preshared_key = None;
        edit(&mut d, &i, e, None).unwrap();
        let t = d.tunnels.get(&i).unwrap();
        assert_eq!(t.interface().mtu, 1280);
        assert_eq!(t.interface().private_key, KEY_A);
        assert_eq!(t.peer().preshared_key.as_deref(), Some(KEY_C));
        let mut e = full_edit();
        e.peer.as_mut().unwrap().preshared_key = Some(String::new());
        edit(&mut d, &i, e, None).unwrap();
        assert_eq!(d.tunnels.get(&i).unwrap().peer().preshared_key, None);
    }

    #[test]
    fn tunnels_b2_name_empty_or_over_256_bytes_rejected() {
        for n in [String::new(), "  ".into(), "a".repeat(257)] {
            let mut d = CoreData::default();
            let r = create(&mut d, id("t-aaaaaa"), new(&n), None, 1);
            assert!(matches!(r, Err(RecordError::Invalid(_))), "{n:?}: {r:?}");
            assert_eq!(d.tunnels.len(), 0);
        }
        let mut d = with(&["t-aaaaaa"]);
        let i = id("t-aaaaaa");
        let r = edit(&mut d, &i, TunnelEdit { name: Some(" ".into()), ..TunnelEdit::default() }, None);
        assert!(matches!(r, Err(RecordError::Invalid(_))), "{r:?}");
        create(&mut d, id("t-bbbbbb"), new(&"a".repeat(256)), None, 1).unwrap();
        // Хранится обрезанное имя.
        create(&mut d, id("t-cccccc"), new(" x "), None, 1).unwrap();
        assert_eq!(d.tunnels.get(&id("t-cccccc")).unwrap().name(), "x");
        edit(&mut d, &i, TunnelEdit { name: Some(" y ".into()), ..TunnelEdit::default() }, None).unwrap();
        assert_eq!(d.tunnels.get(&i).unwrap().name(), "y");
    }

    // Ожидаемые ключи посчитаны openssl.
    #[test]
    fn tunnels_r036_public_key_of_interface() {
        let of = |k: &str| public_key(&AwgInterface { private_key: k.into(), ..new("x").interface });
        assert_eq!(of("dwdtCnMYpX08FsFyUbJmRd9ML5LrwJkqwXf7pR25LCo=").as_deref(), Some("+KlTWi0v9gXo4UTVT071xiMTogVduyH93T/ZwpnrAV0="));
        assert_eq!(of("BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=").as_deref(), Some("fE/wdxzl0klVp/IR8UcaoGUMjqaWi3jAd7KzHKFS6Ds="));
        assert_eq!(of("x"), None);
    }

    #[test]
    fn tunnels_record_values_checked() {
        type Spoil = fn(&mut TunnelCreate);
        let bad: Vec<(&str, Spoil)> = vec![
            ("mtu 575", |c| c.interface.mtu = 575),
            ("mtu 1501", |c| c.interface.mtu = 1501),
            ("ключ короче", |c| c.interface.private_key = KEY_A[1..].into()),
            ("ключ без =", |c| c.interface.private_key = "A".repeat(44)),
            ("ключ не каноничен", |c| c.peer.public_key = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAB=".into()),
            ("psk мусор", |c| c.peer.preshared_key = Some("x".into())),
            ("адрес без префикса", |c| c.interface.addresses = vec!["10.0.0.2".into()]),
            ("префикс > 32", |c| c.peer.allowed_ips = vec!["10.0.0.0/33".into()]),
            ("порт 0", |c| c.peer.endpoint = "1.2.3.4:0".into()),
            ("порт 65536", |c| c.peer.endpoint = "1.2.3.4:65536".into()),
            ("без порта", |c| c.peer.endpoint = "1.2.3.4".into()),
            ("v6 без скобок", |c| c.peer.endpoint = "2001:db8::1:443".into()),
            ("порт с ведущим нулём", |c| c.peer.endpoint = "1.2.3.4:0443".into()),
            ("пустой хост", |c| c.peer.endpoint = ":443".into()),
            ("пустая метка", |c| c.peer.endpoint = "a..b:443".into()),
            ("метка с -", |c| c.peer.endpoint = "-a.b:443".into()),
            ("метка на -", |c| c.peer.endpoint = "a-.b:443".into()),
            ("метка 64", |c| c.peer.endpoint = format!("{}.b:443", "a".repeat(64))),
            ("имя > 253", |c| c.peer.endpoint = format!("{}:443", vec!["a".repeat(63); 4].join("."))),
            ("символ вне LDH и `_`", |c| c.peer.endpoint = "a!b.c:443".into()),
            ("пробел", |c| c.peer.endpoint = "a b:443".into()),
            ("нет адресов", |c| c.interface.addresses = vec![]),
            ("префикс /032", |c| c.interface.addresses = vec!["10.0.0.2/032".into()]),
            ("allowedIps /00", |c| c.peer.allowed_ips = vec!["0.0.0.0/00".into()]),
            ("пустой wan iface", |c| c.wan = WanRef::Iface(String::new())),
            ("wan iface из пробелов", |c| c.wan = WanRef::Iface(" ".into())),
            ("wan iface с пробелами", |c| c.wan = WanRef::Iface(" PPPoE0 ".into())),
            ("числовая последняя метка", |c| c.peer.endpoint = "1.2.3:443".into()),
            ("испорченный v4", |c| c.peer.endpoint = "999.1.1.1:443".into()),
            ("v4 с ведущим нулём", |c| c.peer.endpoint = "01.2.3.4:443".into()),
            ("число", |c| c.peer.endpoint = "123:443".into()),
        ];
        for (what, f) in bad {
            let mut c = new("x");
            f(&mut c);
            let r = create(&mut CoreData::default(), id("t-aaaaaa"), c, None, 1);
            assert!(matches!(r, Err(RecordError::Invalid(_))), "{what}: {r:?}");
        }
        let mut c = new("x");
        c.interface.mtu = 576;
        c.peer.endpoint = "[2001:db8::1]:65535".into();
        c.peer.preshared_key = None;
        create(&mut CoreData::default(), id("t-aaaaaa"), c, None, 1).unwrap();
        let ok = ["1.2.3.4:1", "vpn-1.Example.net:51820", "x:443", "1.2.3.example:443", "a.b2:443", &format!("{}.b:443", "a".repeat(63))];
        for ep in ok {
            let mut c = new("x");
            c.peer.endpoint = ep.to_owned();
            c.wan = WanRef::Iface("PPPoE0".into());
            create(&mut CoreData::default(), id("t-aaaaaa"), c, None, 1).unwrap_or_else(|e| panic!("{ep}: {e}"));
        }
    }

    // Мутация: без проверки keepalive / без порядка A ≤ B → красный.
    #[test]
    fn tunnels_keepalive_forms_checked() {
        let with_ka = |k: &str| {
            let mut c = new("x");
            c.peer.persistent_keepalive = Some(k.into());
            create(&mut CoreData::default(), id("t-aaaaaa"), c, None, 1)
        };
        for k in ["0", "", "x", "25s", "30-20", "1-65536", "65536", "0-5", "-5", "5-", "025", "1-2-3", " 25"] {
            assert!(matches!(with_ka(k), Err(RecordError::Invalid(_))), "{k:?}");
        }
        for k in ["25", "20-30", "1", "65535", "7-7"] {
            with_ka(k).unwrap_or_else(|e| panic!("{k:?}: {e}"));
        }
        let mut c = new("x");
        c.peer.persistent_keepalive = None;
        create(&mut CoreData::default(), id("t-aaaaaa"), c, None, 1).unwrap();
    }

    #[test]
    fn tunnels_id_format_and_generate() {
        let mut zero: &[u8] = &[0, 0, 0, 0];
        assert_eq!(generate_id(&mut zero, &|_| false).unwrap(), id("t-aaaaaa"));
        let mut two: &[u8] = &[0, 0, 0, 0, 0, 0, 0, 4];
        let g = generate_id(&mut two, &|t| *t == id("t-aaaaaa")).unwrap();
        assert_eq!(g, id("t-aaaaab"));
        let mut ones: &[u8] = &[0xff; 4];
        assert_eq!(generate_id(&mut ones, &|_| false).unwrap().to_string(), "t-777777");
        // Байты кончились — ошибка чтения, а не зацикливание.
        let mut short: &[u8] = &[0, 0, 0, 0];
        assert!(generate_id(&mut short, &|_| true).is_err());
        for s in ["awg0", "t-AAAAAA", "t-aaaaa", "t-aaaaaaa", "t-aaaaa1", "x-aaaaaa", ""] {
            assert!(s.parse::<TunnelId>().is_err(), "{s:?}");
        }
        assert!(serde_json::from_str::<TunnelId>("\"t-AAAAAA\"").is_err());
        assert_eq!(serde_json::to_string(&id("t-abc234")).unwrap(), "\"t-abc234\"");
    }

    #[test]
    fn tunnels_q12_wan_cycle_and_unknown_parent_rejected() {
        let mut d = with(&["t-aaaaaa"]);
        create(&mut d, id("t-bbbbbb"), child("b", "t-aaaaaa"), None, 2).unwrap();
        create(&mut d, id("t-cccccc"), child("c", "t-bbbbbb"), None, 3).unwrap();
        let before = d.clone();
        let via = |p: &str| TunnelEdit { wan: Some(WanRef::Tunnel(id(p))), ..TunnelEdit::default() };
        let a = id("t-aaaaaa");
        assert_eq!(edit(&mut d, &a, via("t-cccccc"), None), Err(RecordError::Cycle(a.clone())));
        assert_eq!(edit(&mut d, &a, via("t-aaaaaa"), None), Err(RecordError::Cycle(a.clone())));
        assert_eq!(edit(&mut d, &a, via("t-zzzzzz"), None), Err(RecordError::UnknownParent(id("t-zzzzzz"))));
        assert_eq!(
            create(&mut d, id("t-dddddd"), child("d", "t-zzzzzz"), None, 4),
            Err(RecordError::UnknownParent(id("t-zzzzzz")))
        );
        assert_eq!(
            create(&mut d, id("t-dddddd"), child("d", "t-dddddd"), None, 4),
            Err(RecordError::Cycle(id("t-dddddd")))
        );
        assert_eq!(d, before);
        // Перевесить внука на корень — не цикл.
        edit(&mut d, &id("t-cccccc"), via("t-aaaaaa"), None).unwrap();
    }

    #[test]
    fn tunnels_r26_nativewg_via_tunnel_rejected() {
        let mut d = with(&["t-aaaaaa"]);
        let c = TunnelCreate { backend: Backend::NativeWg, ..child("n", "t-aaaaaa") };
        assert!(matches!(create(&mut d, id("t-bbbbbb"), c, None, 2), Err(RecordError::Invalid(_))));
        let c = TunnelCreate { backend: Backend::NativeWg, ..new("n") };
        create(&mut d, id("t-bbbbbb"), c, None, 2).unwrap();
        let e = TunnelEdit { wan: Some(WanRef::Tunnel(id("t-aaaaaa"))), ..TunnelEdit::default() };
        assert!(matches!(edit(&mut d, &id("t-bbbbbb"), e, None), Err(RecordError::Invalid(_))));
        assert_eq!(d.tunnels.get(&id("t-bbbbbb")).unwrap().wan(), &WanRef::Auto);
    }

    // Мутация: без проверки default_route у nativewg → красный.
    #[test]
    fn tunnels_r4_nativewg_default_route_rejected() {
        let mut d = with(&[]);
        let c = TunnelCreate { backend: Backend::NativeWg, default_route: true, ..new("n") };
        assert!(matches!(create(&mut d, id("t-bbbbbb"), c, None, 2), Err(RecordError::Invalid(_))));
        let c = TunnelCreate { backend: Backend::NativeWg, ..new("n") };
        create(&mut d, id("t-bbbbbb"), c, None, 2).unwrap();
        let e = TunnelEdit { default_route: Some(true), ..TunnelEdit::default() };
        assert!(matches!(edit(&mut d, &id("t-bbbbbb"), e, None), Err(RecordError::Invalid(_))));
        assert!(!d.tunnels.get(&id("t-bbbbbb")).unwrap().default_route());
        // kernel — можно, и правка флага применяется.
        create(&mut d, id("t-cccccc"), new("k"), None, 2).unwrap();
        let e = TunnelEdit { default_route: Some(true), ..TunnelEdit::default() };
        edit(&mut d, &id("t-cccccc"), e, None).unwrap();
        assert!(d.tunnels.get(&id("t-cccccc")).unwrap().default_route());
    }

    #[test]
    fn tunnels_f1023_enabled_proof_only_when_enabled() {
        let i = id("t-aaaaaa");
        let mut d = with(&["t-aaaaaa"]);
        assert!(enabled_proof(&d, &i).is_none());
        set_enabled(&mut d, &i, true).unwrap();
        assert!(enabled_proof(&d, &i).is_some());
        set_enabled(&mut d, &i, false).unwrap();
        assert!(enabled_proof(&d, &i).is_none());
        assert!(enabled_proof(&d, &id("t-zzzzzz")).is_none());
    }

    fn module(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    // Задача 8а, F12: владение проверяется в `edit` — по записи, которую правка меняет (под
    // мутатором хранилища), а не по снимку до него. Мутация: снять проверку в `edit` →
    // чужая и пользовательская записи правятся, красный.
    #[test]
    fn record_edit_ownership_checked_under_mutator() {
        let (mine, theirs, user) = (id("t-aaaaaa"), id("t-bbbbbb"), id("t-cccccc"));
        let mut d = CoreData::default();
        create(&mut d, mine.clone(), new("mine"), Some(module("hello")), 1).unwrap();
        create(&mut d, theirs.clone(), new("theirs"), Some(module("other")), 1).unwrap();
        create(&mut d, user.clone(), new("user"), None, 1).unwrap();
        let before = d.clone();
        let hello = module("hello");
        for i in [&theirs, &user] {
            assert_eq!(edit(&mut d, i, full_edit(), Some(&hello)), Err(RecordError::NotOwned(i.clone())), "{i}");
        }
        assert_eq!(d, before);
        // Нет записи — `NotFound`, а не `NotOwned`.
        let z = id("t-zzzzzz");
        assert_eq!(edit(&mut d, &z, full_edit(), Some(&hello)), Err(RecordError::NotFound(z)));
        // Своя — правится; правка (модулем и пользователем) создателя не трогает.
        edit(&mut d, &mine, full_edit(), Some(&hello)).unwrap();
        assert_eq!(d.tunnels.get(&mine).unwrap().name(), "renamed");
        edit(&mut d, &theirs, TunnelEdit { name: Some("u".into()), ..TunnelEdit::default() }, None).unwrap();
        assert_eq!(d.tunnels.get(&mine).unwrap().created_by(), Some(&hello));
        assert_eq!(d.tunnels.get(&theirs).unwrap().created_by(), Some(&module("other")));
        assert_eq!(d.tunnels.get(&user).unwrap().created_by(), None);
        // В `core.json` — ключ `createdBy` только у модульных записей.
        let v: serde_json::Value = serde_json::from_slice(&json(&d)).unwrap();
        assert_eq!(v["tunnels"]["t-aaaaaa"]["createdBy"], "hello");
        assert!(v["tunnels"]["t-cccccc"].get("createdBy").is_none(), "{v}");
    }

    // Решение ревью 8а: модуль ведёт туннель только через свой туннель (создание и правка
    // `wan`); пользователь — через любой. Мутация: снять `check_parent_owner` → красный.
    #[test]
    fn record_module_parent_must_be_own() {
        let (mine, theirs, user) = (id("t-aaaaaa"), id("t-bbbbbb"), id("t-cccccc"));
        let hello = module("hello");
        let mut d = CoreData::default();
        create(&mut d, mine.clone(), new("mine"), Some(hello.clone()), 1).unwrap();
        create(&mut d, theirs.clone(), new("theirs"), Some(module("other")), 1).unwrap();
        create(&mut d, user.clone(), new("user"), None, 1).unwrap();
        let before = d.clone();
        let via = |p: &TunnelId| TunnelEdit { wan: Some(WanRef::Tunnel(p.clone())), ..TunnelEdit::default() };
        for p in [&theirs, &user] {
            let c = TunnelCreate { wan: WanRef::Tunnel(p.clone()), ..new("c") };
            assert_eq!(create(&mut d, id("t-dddddd"), c, Some(hello.clone()), 1), Err(RecordError::NotOwned(p.clone())), "{p}");
            assert_eq!(edit(&mut d, &mine, via(p), Some(&hello)), Err(RecordError::NotOwned(p.clone())), "{p}");
        }
        assert_eq!(d, before);
        // Свой родитель — можно; пользователь — через любой, в том числе модульный.
        let c = TunnelCreate { wan: WanRef::Tunnel(mine.clone()), ..new("c") };
        create(&mut d, id("t-dddddd"), c, Some(hello.clone()), 1).unwrap();
        edit(&mut d, &id("t-dddddd"), via(&mine), Some(&hello)).unwrap();
        edit(&mut d, &user, via(&theirs), None).unwrap();
        let c = TunnelCreate { wan: WanRef::Tunnel(theirs.clone()), ..new("u") };
        create(&mut d, id("t-eeeeee"), c, None, 1).unwrap();
        // Прежний родитель-чужой (поставил пользователь) правке модуля других полей не мешает.
        edit(&mut d, &mine, via(&user), None).unwrap();
        edit(&mut d, &mine, TunnelEdit { name: Some("n".into()), ..TunnelEdit::default() }, Some(&hello)).unwrap();
    }

    // `core.json`, записанный тестом `http_tunnels_crud_roundtrip` до переезда типов в
    // awgm-proto (после PUT, до DELETE): разбирается и сериализуется теми же байтами (F11).
    // Мутация: сменить `rename_all` у `WanRef` → отказ загрузки, красный.
    #[tokio::test]
    async fn core_json_bytes_unchanged_after_type_move() {
        const P3: &[u8] = include_bytes!("testdata/core-p3.json");
        let dir = TmpDir::new("t4-p3");
        let p = dir.join("core.json");
        std::fs::write(&p, P3).unwrap();
        let h = store::load::<CoreData>(p, CORE_SCHEMA, |m| crate::log::warn(m)).unwrap();
        assert_eq!(serde_json::to_vec_pretty(&*h.get()).unwrap(), P3);
    }

    fn set_check(d: &mut CoreData, e: &str) -> Result<(), RecordError> {
        let e: TunnelEdit = serde_json::from_str(&format!(r#"{{"check":{e}}}"#)).unwrap();
        edit(d, &id("t-aaaaaa"), e, None)
    }

    // pingcheck B6: блок пишется, только если отличается от умолчания, — прежний файл разбирается и
    // сохраняется теми же байтами. Мутация: писать блок всегда → красный.
    #[test]
    fn core_json_bytes_unchanged_with_default_check() {
        const P3: &[u8] = include_bytes!("testdata/core-p3.json");
        let mut d: CoreData = serde_json::from_slice(P3).unwrap();
        assert_eq!(json(&d), P3);
        let i = d.tunnels.iter().next().unwrap().0.clone();
        assert_eq!(d.tunnels.get(&i).unwrap().check(), &CheckSettings::default());
        let on = |v: bool| TunnelEdit { check: Some(CheckEdit { enabled: Some(v), ..CheckEdit::default() }), ..TunnelEdit::default() };
        edit(&mut d, &i, on(false), None).unwrap();
        assert_eq!(serde_json::to_value(&d).unwrap()["tunnels"][i.to_string()]["check"]["enabled"], false);
        assert_eq!(serde_json::from_slice::<CoreData>(&json(&d)).unwrap(), d);
        edit(&mut d, &i, on(true), None).unwrap();
        assert_eq!(json(&d), P3);
    }

    // П11. Мутация: блок заменяется целиком → красный.
    #[test]
    fn check_edit_keeps_absent_fields() {
        let mut d = CoreData::default();
        let c: CheckEdit = serde_json::from_str(r#"{"method":"warp","excludeColos":["DME"]}"#).unwrap();
        create(&mut d, id("t-aaaaaa"), TunnelCreate { check: Some(c), ..new("x") }, None, 1).unwrap();
        let mut want = CheckSettings { method: CheckMethod::Warp, exclude_colos: vec!["DME".into()], ..CheckSettings::default() };
        let got = |d: &CoreData| d.tunnels.get(&id("t-aaaaaa")).unwrap().check().clone();
        assert_eq!(got(&d), want);
        set_check(&mut d, r#"{"intervalSec":30}"#).unwrap();
        want.interval_sec = 30;
        assert_eq!(got(&d), want);
        set_check(&mut d, r#"{"enabled":false,"failThreshold":5,"excludeColos":[]}"#).unwrap();
        want = CheckSettings { enabled: false, fail_threshold: 5, exclude_colos: vec![], ..want };
        assert_eq!(got(&d), want);
        set_check(&mut d, r#"{"method":"http","target":" example.com/x "}"#).unwrap();
        want = CheckSettings { method: CheckMethod::Http, target: "example.com/x".into(), ..want };
        assert_eq!(got(&d), want);
        // Правка без блока его не трогает.
        edit(&mut d, &id("t-aaaaaa"), TunnelEdit { name: Some("y".into()), ..TunnelEdit::default() }, None).unwrap();
        assert_eq!(got(&d), want);
    }

    // Мутации: границы шире; `https` принят; `target` при `warp` принят → красный.
    #[test]
    fn check_edit_rejects_bad_values() {
        let mut d = with(&["t-aaaaaa"]);
        let before = d.clone();
        let many = format!(r#"{{"excludeColos":[{}]}}"#, vec![r#""DME""#; 65].join(","));
        let long = |n| format!(r#"{{"target":"http://a/{}"}}"#, "x".repeat(n - "http://a/".len()));
        for bad in [
            r#"{"intervalSec":9}"#,
            r#"{"intervalSec":3601}"#,
            r#"{"failThreshold":0}"#,
            r#"{"failThreshold":11}"#,
            r#"{"target":"https://example.com/"}"#,
            r#"{"target":"HTTPS://example.com/"}"#,
            r#"{"target":"ftp://example.com/"}"#,
            r#"{"target":"http://"}"#,
            r#"{"target":"http://u:p@example.com/"}"#,
            r#"{"target":"http://[2001:db8::1]/"}"#,
            r#"{"target":"example.com:0/"}"#,
            r#"{"target":"example.com:65536/"}"#,
            r#"{"target":"a b"}"#,
            r#"{"method":"warp","target":"example.com"}"#,
            r#"{"excludeColos":["dme"]}"#,
            r#"{"excludeColos":[""]}"#,
            r#"{"excludeColos":["ABCDEFGH"]}"#,
            &many,
            &long(2049),
        ] {
            let r = set_check(&mut d, bad);
            assert!(matches!(r, Err(RecordError::Invalid(_))), "{bad}: {r:?}");
        }
        assert_eq!(d, before);
        for good in [
            r#"{"intervalSec":10,"failThreshold":1}"#,
            r#"{"intervalSec":3600,"failThreshold":10,"excludeColos":["A","ABCDEF7"]}"#,
            r#"{"target":"http://Example.com:8080/x?y=1"}"#,
            r#"{"target":"8.8.8.8"}"#,
            r#"{"target":"192.0.2.1:80/x"}"#,
            &long(2048),
            r#"{"target":"","method":"warp"}"#,
        ] {
            set_check(&mut d, good).unwrap_or_else(|e| panic!("{good}: {e}"));
        }
    }

    // `_` — только в имени сервера endpoint; адресу проверки он по-прежнему не годен.
    #[test]
    fn record_underscore_only_in_endpoint_host() {
        assert!(is_endpoint("my_host.example.com:51820"));
        assert!(!is_endpoint("my host:51820"));
        assert!(!is_check_url("http://my_host/x"));
    }

    // Значения полей в тексте отказа нет: по ошибке там бывает ключ.
    #[test]
    fn record_refusals_carry_no_value() {
        const S: &str = "SECRETsecretSECRETsecretSECRETsecretSECRET1=";
        type Case = (&'static str, fn(&mut TunnelCreate));
        let cases: &[Case] = &[
            ("name", |c| c.name = S.repeat(7)),
            ("privateKey", |c| c.interface.private_key = S[1..].into()),
            ("publicKey", |c| c.peer.public_key = S[1..].into()),
            ("psk", |c| c.peer.preshared_key = Some(S[1..].into())),
            ("address", |c| c.interface.addresses = vec![S.into()]),
            ("allowed", |c| c.peer.allowed_ips = vec![S.into()]),
            ("endpoint", |c| c.peer.endpoint = S.into()),
            ("keepalive", |c| c.peer.persistent_keepalive = Some(S.into())),
            ("wan", |c| c.wan = WanRef::Iface(format!(" {S}"))),
            ("nativewg-name", |c| {
                c.name = S.into();
                c.backend = Backend::NativeWg;
                c.default_route = true;
            }),
            ("target", |c| c.check = Some(CheckEdit { target: Some(S.into()), ..Default::default() })),
            ("colo", |c| c.check = Some(CheckEdit { exclude_colos: Some(vec![S.into()]), ..Default::default() })),
        ];
        for (what, f) in cases {
            let mut c = sample("t");
            f(&mut c);
            let e = create(&mut CoreData::default(), "t-aaaaaa".parse().unwrap(), c, None, 1).unwrap_err();
            assert!(matches!(e, RecordError::Invalid(_)), "{what}: {e}");
            assert!(!e.to_string().contains("SECRET"), "{what}: {e}");
        }
    }
}
