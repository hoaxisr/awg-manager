//! Фасад записи и запуск канала к NDMS (rci B2, B13; ADR-0012). Запись в NDMS у ядра —
//! только `Ndms::write`/`write_batch` (каждая заказывает сохранение) и `write_unsaved` (не заказывает).

mod create;
mod guest_ops;
mod router_reads;
mod startup;
mod wireguard;

use guest_ops::*;
#[cfg(test)]
use router_reads::*;
#[cfg(test)]
use startup::*;

use awgm_proto::name::{ModuleName, OwnId};
use awgm_proto::ndms::answer::{accepted, status_errors};
use awgm_proto::ndms::{BUILTIN_SERVER, IfaceClass, described, described_plain, owner_of};
use awgm_proto::whole::Lost;
use serde_json::Value;
use std::collections::HashSet;
use std::io;
use std::net::{IpAddr, Ipv4Addr, UdpSocket};
use std::path::PathBuf;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;
use tokio::sync::{Notify, OwnedMutexGuard, mpsc, watch};

use super::bus;
use super::forms;
use super::guest;
use super::hooks::{self, Hook, HookKind, SpoolLock, SpoolReader};
use super::ifaces::{self, Iface, Ifaces, ListHold};
use super::save::{self, RemovalHold, SaveError, Saver};
use super::transport::{self, Rci, RciConfig, RciError, Stage};
use super::write::{self, Tolerate, WriteError, post_batch_checked, post_checked, tolerate_none};
use crate::data::CoreData;
use crate::grant::{Granted, NdmsRead, NdmsWrite};
use crate::store::StoreHandle;
use crate::tunnel::link;

pub(crate) use guest_ops::{guest_rci, guest_write};
pub use router_reads::Lockout;
pub use startup::{NdmsConfig, connect, start};
pub use wireguard::WgConf;

/// Граница ожидания сохранения при остановке. `flush` ждёт живые удержания сноса без
/// предела (RemovalHold, задача 7): забытое удержание не должно вешать остановку навсегда.
/// 60 с покрывают паузу после сноса (5 с) и полёт до потолка события (30 с) с запасом на
/// медленный ответ POST; дольше — NDMS не отвечает, и сохранение всё равно не состоится.
/// Потолок `create_guest` в полёте — до ≈380–560 с (5–7 запросов RCI по 45+30 с) только при
/// мёртвом NDMS; граница его не ждёт, остановка уходит без `flush` (решение 21.12).
pub const SHUTDOWN_FLUSH_BOUND: Duration = Duration::from_secs(60);

/// Срок ожидания хука `ifcreated` созданной записи (rci B6). Вышел — один полный список,
/// серии пауз нет (ADR-0012).
pub const CREATE_CONFIRM: Duration = Duration::from_secs(5);

#[derive(Clone)]
pub struct Ndms {
    pub(super) rci: Rci,
    pub(super) ifaces: Ifaces,
    saver: Saver,
    watchers: Watchers,
    /// Замок «создание в полёте» (В3): один на ядро.
    flight: Arc<tokio::sync::Mutex<()>>,
    /// Записи в полёте и закрытие приёма (R001): одним значением — проверка закрытия и учёт
    /// записи атомарны относительно `shutdown`.
    inflight: Arc<watch::Sender<Inflight>>,
    /// В проде — `/sys/class/net`: устройства `opkgtun<N>` при выборе номера модулю.
    sysfs: Arc<PathBuf>,
    /// `core.json`: принятые интерфейсы ([`super::adopt`]).
    pub(super) store: StoreHandle<CoreData>,
    /// Клон внутри единицы «в полёте» `create_guest` (ревью I2): его записи закрытие приёма
    /// не отклоняет — остановка и так ждёт конца единицы.
    held: bool,
}

#[derive(Default)]
struct Inflight {
    closed: bool,
    n: usize,
}

/// Удержание замка «создание в полёте» (`Ndms::creation_flight`): создать интерфейс без него
/// не даёт компилятор (`create`, `import_wireguard` требуют ссылку). Под `ListHold` не брать:
/// свежий список под замком создания ждал бы удержание — взаимоблокировка.
pub struct Flight {
    _guard: OwnedMutexGuard<()>,
}

/// Наблюдатели `ifcreated`: id (`None` — все) и копия хука. Брошенный приёмник убирается
/// насосом. Хук наблюдатель не поглощает: оригинал идёт дальше в приёмник `start` (Р10).
type Watchers = Arc<Mutex<Watch>>;

/// Имя, которое может дать импорт (`import_wireguard`).
type OwnName = fn(&str) -> bool;

#[derive(Default)]
struct Watch {
    /// (id, чьё имя импорт может засчитать себе — `None` после первого засчитанного, приёмник).
    list: Vec<(Option<String>, Option<OwnName>, mpsc::UnboundedSender<Hook>)>,
    /// Записи, чей `ifcreated` пришёл в полёте импорта (`None`-наблюдатель, первый хук на
    /// импорт): свои до `set_link` (П5). Снимает `ifdestroyed`. Цена: чужая запись,
    /// созданная в тот же миг раньше своей, сочтётся своей — WAN без неё до следующего списка.
    imported: HashSet<String>,
}

/// Запись NDMS, создание которой подтверждено; строится только фасадом.
#[derive(Debug)]
pub struct Created {
    id: String,
    kernel: String,
}

impl Created {
    pub fn id(&self) -> &str {
        &self.id
    }

    pub fn kernel(&self) -> &str {
        &self.kernel
    }
}

#[derive(Debug, thiserror::Error)]
pub enum CreateError {
    #[error(transparent)]
    Write(WriteError),
    /// Нет признака создания: ни одной команды больше — запись могла быть чужой (B6).
    #[error("ndms: запись не создана: {}", messages.join("; "))]
    NotCreated { messages: Vec<String> },
    /// Создана, но не подтверждена (нет записи или устройства ядра). `removed` — снос
    /// принят NDMS; `false` — POST сноса упал или отвергнут (W в журнале): запись осталась.
    #[error("ndms: создание {id} не подтверждено (снесена: {removed})")]
    Unconfirmed { id: String, removed: bool },
    /// `index N is too large` (В3): номер за пределом прошивки — следующий не пробуется.
    #[error("нет свободного номера")]
    NoFreeIndex,
}

#[derive(Debug, PartialEq, Eq)]
pub enum GuestRemoved {
    Gone,
    Absent,
}

/// Отказ ручки NDMS модуля; коды — у core.sock (задача 8).
#[derive(Debug, PartialEq, Eq)]
pub enum GuestError {
    /// 400 `invalid_body`.
    Invalid(String),
    /// 403 `not_owned`.
    NotOwned,
    /// 502 `ndms_rejected`: (индекс команды, текст без ключей — `write::redact_keys`).
    Rejected(Vec<(usize, String)>),
    /// 504 `ndms_timeout`: ответа нет, запись могла примениться.
    Timeout,
    /// 503 `unavailable`: не отправлено — нет связи, ядро останавливается, нет свободного номера.
    Unavailable(String),
    /// 500 `internal`: ответ NDMS не разобран.
    Internal(String),
    /// 409 `conflict`: интерфейс с меткой этого модуля и `ownId` уже есть (повтор создания
    /// после обрыва) — его id.
    Exists(String),
    /// 409 `conflict`: с этой записью так нельзя — она уже чья-то, клиентская или встроенная.
    Taken(String),
    /// 403 `not_owned`: список привязан и к чужому интерфейсу — текст говорит, к какому.
    SharedList(String),
    /// 404 `not_found`: интерфейса нет в NDMS (список доступа на него не поставить).
    Unknown(String),
}

impl From<Lost> for GuestError {
    fn from(lost: Lost) -> GuestError {
        GuestError::Internal(lost.to_string())
    }
}

#[derive(Debug, PartialEq, Eq)]
pub enum Removed {
    Gone,
    /// `unable to find interface` — записи уже не было (B9).
    AlreadyAbsent,
}

impl Ndms {
    pub fn ifaces(&self) -> &Ifaces {
        &self.ifaces
    }

    pub fn saver(&self) -> &Saver {
        &self.saver
    }

    /// Единственный путь записи в NDMS для ядра (`post_checked` вне `ndms/` — только CLI).
    pub async fn write(&self, body: &Value, tolerate: Tolerate) -> Result<Value, WriteError> {
        self.send(body, tolerate, write::post_line(std::slice::from_ref(body)), true).await
    }

    /// Запись без заказа сохранения: изменение живёт до перезагрузки роутера, флеш не
    /// пишется. Остановка ядра ждёт и такую запись.
    pub async fn write_unsaved(&self, body: &Value, tolerate: Tolerate) -> Result<Value, WriteError> {
        self.send(body, tolerate, write::post_line(std::slice::from_ref(body)), false).await
    }

    pub async fn write_batch(&self, cmds: &[Value], tolerate: Tolerate) -> Result<Vec<Value>, WriteError> {
        crate::log::info(write::post_line(cmds));
        let _changed = self.changed()?;
        warn_rejected(post_batch_checked(&self.rci, cmds, tolerate).await)
    }

    /// Строка журнала — до отправки: отменённая запись тоже могла уйти.
    async fn send(&self, body: &Value, tolerate: Tolerate, line: String, save: bool) -> Result<Value, WriteError> {
        crate::log::info(line);
        let mut changed = self.changed()?;
        changed.save = save;
        warn_rejected(post_checked(&self.rci, body, tolerate).await)
    }

    /// Учёт записи в полёте (R001); приём закрыт остановкой — `Closed`, запись не уходит.
    pub(super) fn changed(&self) -> Result<Changed<'_>, WriteError> {
        let opened = self.inflight.send_if_modified(|s| {
            if s.closed && !self.held {
                return false;
            }
            s.n += 1;
            true
        });
        if opened { Ok(Changed { ndms: self, save: true }) } else { Err(WriteError::Closed) }
    }

    /// Адрес сервера, который NDMS отдал ядру роутера для пира `key` записи `id`: `0.0.0.0` или
    /// пира нет — ещё не отдал. В карте интерфейсов пиров нет. Чтение по имени (F546) — только
    /// записи, на команду которой NDMS только что ответил: отсутствующая дала бы E в его журнале.
    /// Цена чтения для NDMS — как у всего списка (F546).
    pub async fn peer_remote(&self, id: &str, key: &str) -> Result<Option<IpAddr>, RciError> {
        let peers = self.rci.get(&format!("show/interface/{id}/wireguard/peer")).await?;
        let peer = peers.as_array().into_iter().flatten().find(|p| p["public-key"] == key);
        Ok(peer.and_then(|p| p["remote-endpoint-address"].as_str()?.parse().ok()))
    }

    /// Чтение настроек с разбором `f`. Отказ внутри ответа 200 — «не прочитано», до разбора он не доходит.
    pub(super) async fn rc<T>(&self, path: &str, f: impl FnOnce(Value) -> Result<T, String>) -> Result<T, RciError> {
        let v = self.rci.get(path).await?;
        let read = accepted(&v).map(drop).and_then(|()| f(v));
        read.map_err(|msg| RciError::Body { op: format!("GET /rci/{path}"), msg })
    }

    /// Настройки всех интерфейсов — всем деревом, как `acl_lists`, а не по имени (F546).
    async fn rc_interfaces(&self) -> Result<Value, RciError> {
        self.rc("show/rc/interface/", Ok).await
    }

    /// Ключи пиров записи `id` в настройках NDMS — и у лежащей.
    /// Незнакомая форма — ошибка: «пиров нет» скрыло бы лишнего.
    pub async fn peer_keys(&self, id: &str) -> Result<Vec<String>, RciError> {
        let rc = self.rc_interfaces().await?;
        let body = |msg: &str| RciError::Body { op: format!("пиры {id}"), msg: msg.into() };
        let record = rc.get(id).ok_or_else(|| body("записи нет в настройках роутера"))?;
        let peers = &accepted(record).map_err(|why| body(&why))?["wireguard"]["peer"];
        if peers.is_null() {
            return Ok(Vec::new());
        }
        let keys = peers.as_array().and_then(|a| a.iter().map(|p| Some(p["key"].as_str()?.to_owned())).collect());
        keys.ok_or_else(|| body("форма списка пиров незнакома"))
    }
}

/// Интерфейс, который не снят; `id` нет — не прочитан сам список.
#[derive(Debug, PartialEq)]
pub(crate) struct Unremoved {
    pub id: Option<String>,
    pub why: GuestError,
}

/// Учёт записи и заказ сохранения (если `save`) на любом исходе (rci B2, F1018): отказ NDMS, таймаут и обрыв
/// (`Lost`) не значат «не применено». Через `Drop`, чтобы покрыть и отменённый вызов:
/// брошенный future мог уже отправить POST. Цена: запись, отменённая до отправки, тоже
/// заказывает сохранение — одна запись флеша без изменений.
///
/// Отступление от B2 («сброс кэшей»), решение владельца 21.12 (П1): своя запись карту
/// интерфейсов грязной не делает — её ведут хуки (уровни, адреса; появление и снос — через
/// `ifcreated`/`ifdestroyed`), а решения о записи берут свежий список (`confirm`, B12).
/// Цена: поле без хука (описание) в карте устаревает до следующего списка.
pub(super) struct Changed<'a> {
    ndms: &'a Ndms,
    save: bool,
}

impl Drop for Changed<'_> {
    fn drop(&mut self) {
        // Заказ — до снятия учёта: остановка, дождавшаяся нуля, увидит его во `flush`.
        if self.save {
            self.ndms.saver.request();
        }
        self.ndms.inflight.send_modify(|s| s.n -= 1);
    }
}

#[cfg(test)]
mod tests;
