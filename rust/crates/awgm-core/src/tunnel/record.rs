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

use super::link::Link;
use super::probe::{DEFAULT_URL, effective_target};
use crate::data::CoreData;
use crate::ndms::write::escape;

mod adopt;
mod backup;
mod convert;
mod edit;
mod relay;
mod restore;
mod validate;

pub use adopt::{adopt, forget, forget_all};
pub use backup::TunnelBackup;
pub(in crate::tunnel) use convert::{convert, converted};
pub use restore::{Merged, doom, merge};
pub use edit::{EnabledProof, create, disable_external, edit, enable_external, enabled_proof, remove, set_enabled};
pub(in crate::tunnel) use edit::{checked, goes_via, release, set_creating, set_dns, set_endpoint_route, set_holds, set_link, set_stale, set_working};
pub use validate::public_key;
pub(in crate::tunnel) use validate::{V6_VIA_TUNNEL, check_settings, is_check_url, is_endpoint, is_keepalive, is_prefix, is_server};

/// Длиннее NDMS не примет описание (tunnels B2).
const NAME_MAX: usize = 256;
const MTU: std::ops::RangeInclusive<u16> = 576..=1500;
/// Проверка туннеля (pingcheck B6): период, с, — длиннее срока пробы; порог; число пропускаемых городов.
const CHECK_INTERVAL: std::ops::RangeInclusive<u32> = 10..=3600;
const CHECK_THRESHOLD: std::ops::RangeInclusive<u32> = 1..=10;
const CHECK_LATENCY: std::ops::RangeInclusive<u32> = 50..=2000;
const COLOS_MAX: usize = 64;
/// Адрес хранится в записи и дважды повторяется в каждом ответе туннеля.
pub(in crate::tunnel) const CHECK_TARGET_MAX: usize = 2048;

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
    /// Чьё устройство `dev`: родитель бывает пересоздан под другим именем.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub parent: Option<TunnelId>,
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
    /// Конфигурация, с которой туннель работает, пока запись от неё отличается; снимает её правка,
    /// вернувшая запись к ней. Ставит мутатор правки. kernel: нужен холодный старт (приём, `syncconf`,
    /// всего не ставит); снимает удавшийся старт или «Стоп» пользователя. nativewg (R092): роутер мог
    /// правку отвергнуть, а ядро — упасть до её разбора; снимает применённая. «Стоп» не снимает: пир
    /// прежнего сервера остаётся в NDMS, и убрать его можно только по этой записи.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    working: Option<Box<Working>>,
    /// Политики доступа, из которых туннель убран, пока нет связи. Переживают перезапуск ядра: иначе
    /// вернуть разрешение некому. Пропадают вместе с интерфейсом (`set_link`).
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    holds: Vec<PolicyHold>,
}

/// Снятое разрешение: политика (`Policy<N>`), её описание на миг снятия — для показа — и место туннеля в ней.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::tunnel) struct PolicyHold {
    pub policy: String,
    pub name: String,
    pub order: u32,
}

/// Хвост строки журнала: запись NDMS уже не наша, вернуть разрешения может только человек.
pub(in crate::tunnel) fn not_returned<'a>(holds: impl IntoIterator<Item = &'a PolicyHold>) -> String {
    let names: Vec<String> = holds.into_iter().map(|h| format!("«{}»", escape(&h.name))).collect();
    format!("разрешение в политиках доступа {} не возвращено, верните вручную", names.join(", "))
}

/// Часть записи, которую kernel применяет только холодным стартом (Р14), а nativewg — целиком или никак.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(in crate::tunnel) struct Working {
    interface: AwgInterface,
    peer: AwgPeer,
    /// Только nativewg: у kernel привязка меняется без перезапуска.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    wan: Option<WanRef>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay_port: Option<u16>,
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
    relay_port: Option<u16>,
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
    /// Порт локального реле (B30); ставит только модуль.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    relay_port: Option<u16>,
    /// Настройки проверки; умолчание в файл не пишется.
    #[serde(default, skip_serializing_if = "is_default_check")]
    check: CheckSettings,
    created_at: u64,
    /// Модуль-создатель (право `tunnels.write`); `None` — создан пользователем. Ставит
    /// только `create`, правка не трогает.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    created_by: Option<ModuleName>,
    /// Модуль, принявший туннель пользователя (`record/adopt.rs`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    adopted_by: Option<ModuleName>,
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
    pub(in crate::tunnel) fn holds(&self) -> &[PolicyHold] {
        &self.owned.holds
    }
    /// Всё, от чего зависит проба этой записи.
    pub fn probe(&self) -> Probe {
        let relay_port = self.relay_port;
        Probe { peer: self.peer.clone(), interface: self.interface.clone(), wan: self.wan.clone(), relay_port, check: self.check.clone() }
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
    /// Включённый туннель работает не с конфигурацией записи: правка ждёт холодного старта (kernel) либо
    /// разбора или повтора после отказа роутера (nativewg).
    pub fn restart_pending(&self) -> bool {
        self.enabled && self.owned.working.is_some()
    }
    /// Пир, с которым работает устройство, если запись от него отличается.
    pub fn working_peer(&self) -> Option<&AwgPeer> {
        self.owned.working.as_ref().map(|w| &w.peer)
    }
    pub(in crate::tunnel) fn config(&self) -> Working {
        let wan = (self.backend == Backend::NativeWg).then(|| self.wan.clone());
        Working { interface: self.interface.clone(), peer: self.peer.clone(), wan, relay_port: self.relay_port }
    }
    /// nativewg, чья правка ещё не применена или отвергнута: запись, какой её держит роутер. Есть и у
    /// выключенного.
    pub(in crate::tunnel) fn on_router(&self) -> Option<Tunnel> {
        self.owned.working.as_deref().filter(|_| self.backend == Backend::NativeWg).map(|w| self.with(w))
    }
    /// Эта запись с конфигурацией `w`.
    pub(in crate::tunnel) fn with(&self, w: &Working) -> Tunnel {
        let mut t = self.clone();
        let Working { interface, peer, wan, relay_port } = w.clone();
        (t.interface, t.peer, t.relay_port, t.owned.working) = (interface, peer, relay_port, None);
        t.wan = wan.unwrap_or(t.wan);
        t
    }

    /// Эта запись с другим MTU.
    pub(in crate::tunnel) fn with_mtu(mut self, mtu: u16) -> Tunnel {
        self.interface.mtu = mtu;
        self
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
    pub relay_port: Option<u16>,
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
    /// Снять нельзя: `None` — прежний (B40).
    pub relay_port: Option<u16>,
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

fn quoted(names: &[String]) -> String {
    names.iter().map(|n| format!("«{n}»")).collect::<Vec<_>>().join(", ")
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
pub enum RecordError {
    #[error("туннель {0} уже есть")]
    Exists(TunnelId),
    #[error("туннеля {0} нет")]
    NotFound(TunnelId),
    /// Названия, а не id: текст читает человек.
    #[error("туннель «{name}» — родитель для {}: сначала удалите их или уведите к другому; если правка уже ждёт нового родителя — дождитесь её или выключите туннель", quoted(children))]
    HasChildren { name: String, children: Vec<String> },
    #[error("родительского туннеля {0} нет")]
    UnknownParent(TunnelId),
    #[error("туннель {0}: цикл через родителей")]
    Cycle(TunnelId),
    #[error("неверное значение: {0}")]
    Invalid(String),
    /// Туннель не переводится на средства Keenetic: почему (B52).
    #[error("{0}")]
    NoConvert(String),
    #[error("туннель {0} не принадлежит модулю")]
    NotOwned(TunnelId),
    /// Человеку о стороннем обещано, что он меняет только свои туннели.
    #[error("принимать туннели могут только компоненты каталога")]
    ThirdParty,
    #[error("туннель {id} уже ведёт компонент {holder}")]
    Taken { id: TunnelId, holder: ModuleName },
    #[error("relayPort {0} занят другим туннелем")]
    RelayTaken(u16),
    #[error("туннель {0} работает через реле: настройки сервера — у компонента")]
    Relayed(TunnelId),
}

/// Годная заготовка туннеля для тестов других модулей.
#[cfg(test)]
pub(crate) fn sample(name: &str) -> TunnelCreate {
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
        relay_port: None,
        check: None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    mod harness;
    mod adopt;
    mod edit;
    mod values;
    mod parents;
    mod relay;
    mod check_edit;
    mod hold;
    mod convert;
    mod restore;

    use harness::*;
    use crate::data::CORE_SCHEMA;
    use crate::store::{self, StoreError, UpdateError};
    use crate::testutil::TmpDir;
}
