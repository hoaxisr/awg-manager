//! Фасад записи и запуск канала к NDMS (rci B2, B13; ADR-0012). Запись в NDMS у ядра —
//! только `Ndms::write`/`write_batch`: каждая заказывает сохранение и метит карту «грязной».

use awgm_proto::name::{ModuleName, OwnId};
use awgm_proto::ndms::{DESCRIPTION_MAX, IfaceClass, LABEL_OPEN, labeled, owner_of};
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
use crate::grant::{Granted, NdmsRead, NdmsWrite};
use crate::tunnel::link;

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
    /// 403 `not_owned`: список привязан и к чужому интерфейсу — текст говорит, к какому.
    SharedList(String),
    /// 404 `not_found`: интерфейса нет в NDMS (список доступа на него не поставить).
    Unknown(String),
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
        self.send(body, tolerate, write::post_line(std::slice::from_ref(body))).await
    }

    pub async fn write_batch(&self, cmds: &[Value], tolerate: Tolerate) -> Result<Vec<Value>, WriteError> {
        crate::log::info(write::post_line(cmds));
        let _changed = self.changed()?;
        warn_rejected(post_batch_checked(&self.rci, cmds, tolerate).await)
    }

    /// Строка журнала — до отправки: отменённая запись тоже могла уйти.
    async fn send(&self, body: &Value, tolerate: Tolerate, line: String) -> Result<Value, WriteError> {
        crate::log::info(line);
        let _changed = self.changed()?;
        warn_rejected(post_checked(&self.rci, body, tolerate).await)
    }

    /// Учёт записи в полёте (R001); приём закрыт остановкой — `Closed`, запись не уходит.
    fn changed(&self) -> Result<Changed<'_>, WriteError> {
        let opened = self.inflight.send_if_modified(|s| {
            if s.closed && !self.held {
                return false;
            }
            s.n += 1;
            true
        });
        if opened { Ok(Changed(self)) } else { Err(WriteError::Closed) }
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

    /// Замок «создание в полёте» (В3) — один на все создания интерфейсов: kernel-туннель,
    /// импорт nativewg, модуль. Свежий список и выбор номера — под ним. Под `ListHold` не
    /// брать; под ним не звать то, что ждёт приёмник хуков вызывающего (контракт `create`).
    pub async fn creation_flight(&self) -> Flight {
        Flight { _guard: self.flight.clone().lock_owned().await }
    }

    /// См. `Ifaces::hold_lists`: пока жив `ListHold`, не звать `create`/`import_wireguard`/
    /// `snapshot`/`confirm` — они ждут список, который удержание не даёт начать (взаимоблокировка).
    pub async fn hold_lists(&self) -> ListHold {
        self.ifaces.hold_lists().await
    }

    /// Создание записи `name` (rci B6): фраза в ответе → хук `ifcreated` (имя ядра) не
    /// дольше `CREATE_CONFIRM` → иначе один полный список; не подтвердилась — снос.
    ///
    /// Не звать из задачи, читающей приёмник хуков: подтверждение ждёт хук, который насос
    /// отдаст только через этот приёмник. Не отменять после POST (не класть в `select!`):
    /// брошенный вызов оставит созданную запись без подтверждения и без сноса.
    /// То же — у `import_wireguard`.
    pub async fn create(&self, name: &str, _flight: &Flight) -> Result<Created, CreateError> {
        let hooks = self.post_create(name).await?;
        match self.confirmed(name, hooks).await {
            Some(kernel) => Ok(Created { id: name.to_owned(), kernel }),
            None => Err(self.remove_unconfirmed(name).await),
        }
    }

    /// POST создания и фраза в ответе; приёмник `ifcreated` записи — для `confirmed`.
    async fn post_create(&self, name: &str) -> Result<mpsc::UnboundedReceiver<Hook>, CreateError> {
        // До POST: хук может прийти раньше ответа.
        let hooks = self.watch_created(Some(name), None);
        let resp = match self.write(&forms::create(name), tolerate_none).await {
            Ok(r) => r,
            Err(WriteError::Status { failures, .. }) if failures.iter().any(|m| forms::index_too_large(m)) => {
                return Err(CreateError::NoFreeIndex);
            }
            Err(e) => return Err(CreateError::Write(e)),
        };
        if !write::created(&resp, name) {
            return Err(CreateError::NotCreated { messages: write::messages(&resp) });
        }
        Ok(hooks)
    }

    /// Импорт `.conf` (rci B7): имя записи выбирает NDMS (`created` ответа), дальше — как
    /// `create`. В журнал — только путь: в теле приватный ключ. `own` — имя, которое может
    /// дать импорт (ADR-0010: разбор имён — у `tunnel::link`): чужой тип в полёте импорта
    /// своим не засчитывается.
    pub async fn import_wireguard(&self, conf: &[u8], filename: &str, own: OwnName, _flight: &Flight) -> Result<Created, CreateError> {
        let hooks = self.watch_created(None, Some(own));
        let body = forms::import(&forms::base64(conf), filename);
        let resp = self
            .send(&body, tolerate_none, "ndms: POST interface.wireguard.import".to_owned())
            .await
            .map_err(CreateError::Write)?;
        let imp = &resp["interface"]["wireguard"]["import"];
        let name = imp["created"].as_str().unwrap_or_default();
        if name.is_empty() {
            return Err(CreateError::NotCreated { messages: write::messages(&resp) });
        }
        if let Some(other) = imp["intersects"].as_str().filter(|s| !s.is_empty()) {
            crate::log::warn(format_args!("ndms: импорт {name} пересекается с {other}"));
        }
        match self.confirmed(name, hooks).await {
            Some(kernel) => Ok(Created { id: name.to_owned(), kernel }),
            None => Err(self.remove_unconfirmed(name).await),
        }
    }

    /// Снос записи (rci B9). `hold` — удержание сохранения, взятое вызывающим после последней
    /// проверки, которая может отказать без команд; ссылка доказывает, что оно живо.
    pub async fn remove(&self, name: &str, _hold: &RemovalHold) -> Result<Removed, WriteError> {
        let r = self.write(&forms::remove(name), forms::tolerate_missing_interface).await?;
        // Терпимый отказ — единственный `status: error`, доходящий сюда как `Ok`.
        Ok(if write::status_errors(&r).is_empty() { Removed::Gone } else { Removed::AlreadyAbsent })
    }

    /// `ifcreated` записи `id` пришёл в полёте импорта (см. `Watch::imported`).
    pub fn imported(&self, id: &str) -> bool {
        self.watchers.lock().unwrap_or_else(PoisonError::into_inner).imported.contains(id)
    }

    fn watch_created(&self, id: Option<&str>, own: Option<OwnName>) -> mpsc::UnboundedReceiver<Hook> {
        let (tx, rx) = mpsc::unbounded_channel();
        let mut w = self.watchers.lock().unwrap_or_else(PoisonError::into_inner);
        w.list.retain(|(_, _, tx)| !tx.is_closed());
        w.list.push((id.map(str::to_owned), own, tx));
        rx
    }

    /// Подтверждение созданной записи: хук `ifcreated` (имя ядра) не дольше `CREATE_CONFIRM`,
    /// иначе один полный список, без повторов; `None` — не подтверждена.
    async fn confirmed(&self, name: &str, mut hooks: mpsc::UnboundedReceiver<Hook>) -> Option<String> {
        let hooked = tokio::time::timeout(CREATE_CONFIRM, async {
            while let Some(h) = hooks.recv().await {
                if h.id == name
                    && let Some(k) = ifaces::valid_kernel_name(name, &h.system_name)
                {
                    return Some(k.to_owned());
                }
            }
            None
        })
        .await;
        if let Ok(Some(kernel)) = hooked {
            return Some(kernel);
        }
        // Отказ списка — тоже «не подтверждено».
        match self.ifaces.confirm(name).await {
            Ok(Some(i)) => self.ifaces.kernel_name(&i),
            Ok(None) => None,
            Err(e) => {
                crate::log::warn(format_args!("ndms: подтверждение {name}: {e}"));
                None
            }
        }
    }

    /// Снос неподтверждённой записи ядра: создана нами (фраза), оставить её висеть хуже, чем
    /// снести.
    async fn remove_unconfirmed(&self, name: &str) -> CreateError {
        let hold = self.saver.hold_for_removal().await;
        let removed = match self.remove(name, &hold).await {
            Ok(_) => true,
            // Отказ NDMS уже в журнале (`warn_rejected`).
            Err(WriteError::Status { .. } | WriteError::Batch { .. }) => false,
            Err(e) => {
                crate::log::warn(format_args!("ndms: снос неподтверждённой {name}: {}", write::escape(&e.to_string())));
                false
            }
        };
        CreateError::Unconfirmed { id: name.to_owned(), removed }
    }
}

/// Ручки NDMS модулей (MODULES.md §1 «NDMS»): право — `Granted`, проверки payload'а — до
/// отправки (`guest`).
impl Ndms {
    /// `POST /ndms/write`: один cmd — одиночный POST (объект), несколько — батч (массив).
    /// Отказ терпим, если в его тексте есть подстрока из `tolerate` (без учёта регистра);
    /// ответ терпим, только если терпим каждый отказ, — иначе в `Rejected` все отказы, и
    /// терпимые: их команда тоже не применилась.
    pub async fn write_guest(&self, _g: &Granted<NdmsWrite>, module: &ModuleName, cmds: &[Value], tolerate: &[String]) -> Result<Vec<Value>, GuestError> {
        if cmds.is_empty() {
            return Err(GuestError::Invalid("cmds: пусто".to_owned()));
        }
        // Пустая подстрока терпела бы любой отказ.
        if tolerate.iter().any(String::is_empty) {
            return Err(GuestError::Invalid("tolerate: пустая строка".to_owned()));
        }
        if let Some(why) = guest::refuse(cmds) {
            return Err(GuestError::Invalid(why));
        }
        self.own_only(module, &guest::interfaces_addressed(cmds)).await?;
        let tolerate: Vec<String> = tolerate.iter().map(|t| t.to_lowercase()).collect();
        let tol = |m: &str| {
            let m = m.to_lowercase();
            tolerate.iter().any(|t| m.contains(t.as_str()))
        };
        crate::log::info(format_args!("[{module}] {}", write::post_line(cmds)));
        let _changed = self.changed().map_err(guest_write)?;
        let r = match cmds {
            [one] => post_checked(&self.rci, one, tolerate_none).await.map(|v| vec![v]),
            _ => post_batch_checked(&self.rci, cmds, tolerate_none).await,
        };
        // Терпимость модуля — после отказов NDMS (тексты уже без ключей): терпимый ответ
        // целиком — `Ok`, без W в журнале.
        let r = match r {
            Err(WriteError::Status { failures, response }) if failures.iter().all(|m| tol(m)) => Ok(vec![response]),
            Err(WriteError::Batch { failures, results }) if failures.iter().all(|(_, m)| tol(m)) => Ok(results),
            r => r,
        };
        warn_rejected(r).map_err(guest_write)
    }

    /// `POST /ndms/interfaces`: младший свободный номер класса по свежему списку под замком
    /// создания (В3), создание, метка модуля (П8: не легла — созданное сносится). `taken` —
    /// id, занятые `link`/`creating` туннелей ядра (считает вызывающий по снимку хранилища).
    /// Номер нигде не сохраняется: следующий выбор увидит запись в списке.
    pub async fn create_guest(
        &self,
        _g: &Granted<NdmsWrite>,
        module: &ModuleName,
        class: IfaceClass,
        own: &OwnId,
        description: &str,
        taken: &(dyn Fn(&str) -> bool + Sync),
    ) -> Result<Created, GuestError> {
        // Метку и строку журнала задаёт ядро: в тексте модуля их не подделать (раунд 5).
        if description.contains(LABEL_OPEN) || description.chars().any(char::is_control) {
            return Err(GuestError::Invalid("описание: управляющие символы и «[awgm:» запрещены".to_owned()));
        }
        let label = labeled(description, module, own)
            .ok_or_else(|| GuestError::Invalid(format!("описание с меткой длиннее {DESCRIPTION_MAX} байт")))?;
        let _flight = self.creation_flight().await;
        // Одна единица «в полёте» на всё создание — POST, подтверждение, метка (ревью I2):
        // остановка ждёт её конца, и закрытие приёма не оставит запись без метки.
        let _unit = self.changed().map_err(guest_write)?;
        let n = Ndms { held: true, ..self.clone() };
        let listed = n.ifaces.confirm_all().await.map_err(guest_rci)?;
        // Повтор после обрыва: созданный прошлым запросом интерфейс модуль узнаёт из отказа,
        // а не получает второй с той же меткой.
        if let Some(i) = listed.values().find(|i| owner_of(&i.description).is_some_and(|(m, o)| m == *module && o == *own)) {
            return Err(GuestError::Exists(i.id.clone()));
        }
        let devs = crate::sys::netdev::names(&self.sysfs).map_err(|e| GuestError::Internal(format!("{}: {e}", self.sysfs.display())))?;
        let id = link::guest_free(class, &listed, taken, &|d| devs.iter().any(|x| x == d));
        let hooks = n.post_create(&id).await.map_err(|e| match e {
            CreateError::Write(e) => guest_write(e),
            CreateError::NotCreated { messages } => GuestError::Rejected(messages.into_iter().map(|m| (0, m)).collect()),
            CreateError::NoFreeIndex => GuestError::Unavailable(e.to_string()),
            // `post_create` подтверждения не ждёт.
            e @ CreateError::Unconfirmed { .. } => GuestError::Internal(e.to_string()),
        })?;
        // Не подтвердилась — снос (ревью, minor 5): запись создана нами (фраза), без метки
        // модуль её не снимет; отсутствующая терпится.
        let Some(kernel) = n.confirmed(&id, hooks).await else {
            n.discard_guest(module, &id).await;
            return Err(GuestError::Timeout);
        };
        if let Err(e) = n.write(&forms::describe(&id, &label), tolerate_none).await {
            n.discard_guest(module, &id).await;
            return Err(guest_write(e));
        }
        Ok(Created { id, kernel })
    }

    /// Модуль пишет и читает конфигурацию только своих интерфейсов — с меткой
    /// ` [awgm:<модуль>/…]` (решение владельца 21.12; как own-only у `tunnels.write`).
    /// Отсутствующий — Invalid (В5: запись могла бы его создать, rci B8), чужой или без
    /// метки — NotOwned. Сначала карта как есть; отказ — только по свежему списку (rci
    /// B12): метку пишет `create_guest`, хука на смену описания нет, и карта может её не
    /// знать. Разрешение по карте без списка: снятую в веб-морде метку карта узнает со
    /// следующим списком — принято, как и В5 по той же карте.
    async fn own_only(&self, module: &ModuleName, ids: &[String]) -> Result<(), GuestError> {
        let foreign = |map: &ifaces::Map| {
            ids.iter().find(|id| map.get(id.as_str()).is_none_or(|i| owner_of(&i.description).is_none_or(|(m, _)| m != *module))).cloned()
        };
        if ids.is_empty() || foreign(&self.ifaces.snapshot(Duration::MAX).await.map_err(guest_rci)?).is_none() {
            return Ok(());
        }
        let map = self.ifaces.confirm_all().await.map_err(guest_rci)?;
        match foreign(&map) {
            None => Ok(()),
            Some(id) if !map.contains_key(&id) => Err(GuestError::Invalid(format!("интерфейса {id:?} нет"))),
            Some(_) => Err(GuestError::NotOwned),
        }
    }

    /// Снос записи модуля, созданной без метки (П8, ревью I2): под удержанием сохранения.
    async fn discard_guest(&self, module: &ModuleName, id: &str) {
        let hold = self.saver.hold_for_removal().await;
        if let Err(r) = self.remove(id, &hold).await {
            crate::log::warn(format_args!("[{module}] {id} без метки не снесена: {}", write::escape(&r.to_string())));
        }
    }

    /// `DELETE /ndms/interfaces/{id}`: владелец — по метке в свежем списке.
    pub async fn remove_guest(&self, _g: &Granted<NdmsWrite>, module: &ModuleName, id: &str) -> Result<GuestRemoved, GuestError> {
        // Тот же замок, что у `create_guest` и `set_acl`: правка списка доступа не должна застать
        // интерфейс снятым (привязка списка создала бы его заново).
        let _flight = self.creation_flight().await;
        let Some(i) = self.ifaces.confirm(id).await.map_err(guest_rci)? else {
            // Прошлое снятие могло оборваться на строках: повтор их доводит.
            self.acl_leftovers(module, id).await.map_err(guest_write)?;
            return Ok(GuestRemoved::Absent);
        };
        if owner_of(&i.description).is_none_or(|(m, _)| m != *module) {
            return Err(GuestError::NotOwned);
        }
        let hold = self.saver.hold_for_removal().await;
        let removed = self.remove(id, &hold).await.map_err(guest_write)?;
        // Оставшиеся строки — до отпускания удержания: сохранение заказано одно на всё снятие.
        self.acl_leftovers(module, id).await.map_err(guest_write)?;
        Ok(match removed {
            Removed::Gone => GuestRemoved::Gone,
            Removed::AlreadyAbsent => GuestRemoved::Absent,
        })
    }

    /// Снос всех интерфейсов модуля при его удалении (Q3), без имени — любого модуля (`cleanup`):
    /// владелец — по метке в свежем списке, как в `remove_guest`. Процесса модуля уже нет, но
    /// начатое им создание идёт до конца и метку ставит последней — список читается после него,
    /// под замком создания. Возврат — снятые id. Отказ NDMS по одному интерфейсу остальные не
    /// держит, возвращаются все; нет ответа или связи — дальше не идём.
    pub(crate) async fn remove_labeled(&self, module: Option<&ModuleName>) -> Result<Vec<String>, Vec<Unremoved>> {
        // Замок до конца: `set_acl`, вставший в очередь, увидит интерфейс снятым, а не привяжет список заново.
        let _flight = self.creation_flight().await;
        let map = self.ifaces.confirm_all().await.map_err(|e| vec![Unremoved { id: None, why: guest_rci(e) }])?;
        let ours = |i: &Iface| owner_of(&i.description).is_some_and(|(m, _)| module.is_none_or(|n| *n == m));
        let own: Vec<&str> = map.values().filter(|i| ours(i)).map(|i| i.id.as_str()).collect();
        if own.is_empty() {
            return Ok(Vec::new());
        }
        let hold = self.saver.hold_for_removal().await;
        let (mut gone, mut left) = (Vec::new(), Vec::new());
        for id in own {
            match self.remove(id, &hold).await.map_err(guest_write) {
                Ok(Removed::Gone) => gone.push(id.to_owned()),
                Ok(Removed::AlreadyAbsent) => {}
                Err(why) => {
                    let rejected = matches!(why, GuestError::Rejected(_));
                    left.push(Unremoved { id: Some(id.to_owned()), why });
                    if !rejected {
                        break;
                    }
                }
            }
        }
        if left.is_empty() { Ok(gone) } else { Err(left) }
    }

    /// `GET /ndms/rci/<path>` (В4): путь — белым списком, тело как есть, без кэша.
    pub async fn read_guest(&self, _g: &Granted<NdmsRead>, module: &ModuleName, path: &str) -> Result<Value, GuestError> {
        let ids: Vec<String> = guest::read_allowed(path).map_err(GuestError::Invalid)?.into_iter().map(str::to_owned).collect();
        self.own_only(module, &ids).await?;
        self.rci.get(path).await.map_err(guest_rci)
    }
}

/// Веб-сервер роутера: где спрашивать `/auth` и сколько отказов он терпит.
#[derive(Debug, PartialEq, Eq)]
pub struct HttpConfig {
    pub port: u16,
    pub lockout: Lockout,
}

/// `ip http lockout-policy`: `threshold` отказов за скользящее `window` — бан адреса.
#[derive(Debug, PartialEq, Eq)]
pub struct Lockout {
    /// `u32::MAX` — политика выключена.
    pub threshold: u32,
    pub window: Duration,
}

/// Чтения для входа паролем роутера (П6).
impl Ndms {
    /// Смещение пояса роутера от UTC сейчас, секунды к востоку. NDMS не ответил или форма иная — `None`.
    pub async fn utc_offset(&self) -> Option<i64> {
        let v = self.rci.get("show/clock/date").await.ok()?;
        let tz = v.get("tz")?.get(0)?;
        let dst = match v.get("dst")?.as_str()? {
            "active" => tz.get("dstoffset")?.as_i64()?,
            "inactive" => 0,
            _ => return None,
        };
        tz.get("stdoffset")?.as_i64()?.checked_add(dst)
    }

    /// На каждую попытку, без кэша.
    pub async fn http_config(&self) -> Result<HttpConfig, RciError> {
        const PATH: &str = "show/rc/ip/http";
        let v = self.rci.get(PATH).await?;
        http_config(&v).ok_or_else(|| RciError::Body { op: format!("GET /rci/{PATH}"), msg: "порт или lockout-policy не разобраны".into() })
    }

    /// Адрес `Bridge0` из карты как есть: её ведут хуки, а список на каждую попытку входа держал бы очередь RCI и
    /// ждал бы `ListHold`. Годного адреса в карте нет (первый список не прочитан, запись снята, адрес уже не наш) —
    /// свежий список: записи или адреса нет и в нём — `None`, не разобран или не на этом роутере — ошибка.
    pub async fn lan_address(&self) -> Result<Option<Ipv4Addr>, RciError> {
        let known = self.ifaces.current().await?.get("Bridge0").and_then(|i| i.address.parse().ok());
        if let Some(ip) = known.filter(|ip| own_address(*ip).is_ok()) {
            return Ok(Some(ip));
        }
        let Some(i) = self.ifaces.confirm("Bridge0").await?.filter(|i| !i.address.is_empty()) else { return Ok(None) };
        let bad = |msg| RciError::Body { op: "адрес Bridge0".into(), msg };
        let ip = i.address.parse().map_err(|_| bad(format!("не IPv4: {:?}", i.address)))?;
        own_address(ip).map_err(|e| bad(format!("{ip} не на этом роутере: {e}")))?;
        Ok(Some(ip))
    }
}

/// Адрес — этого роутера: чужой ядро ОС привязать не даёт (`EADDRNOTAVAIL`), пакетов нет. Годится, пока
/// `net.ipv4.ip_nonlocal_bind` = 0, как на Keenetic. Адрес из карты бывает прежним, а пароль проверяет только сам
/// роутер.
fn own_address(ip: Ipv4Addr) -> io::Result<()> {
    UdpSocket::bind((ip, 0)).map(drop)
}

/// Числа приходят и числом, и строкой — зависит от прошивки. Порта нет — 80; политики нет — пороги
/// прошивки, 5 за 3 минуты. Есть, но не разобрано — `None`, а не догадка: порог, угаданный выше
/// настоящего, — бан. Ноль смысла не имеет нигде: ни порта, ни порога, ни окна такого нет.
fn http_config(v: &Value) -> Option<HttpConfig> {
    let number = |v: &Value| v.as_u64().or_else(|| v.as_str()?.parse().ok()).filter(|n| *n != 0);
    let http = v.as_object()?;
    let port = http.get("port").map_or(Some(80), |p| number(p)?.try_into().ok())?;
    let mut lockout = Lockout { threshold: 5, window: Duration::from_secs(3 * 60) };
    match http.get("lockout-policy") {
        None => {}
        Some(p) if p["enable"] == false => lockout.threshold = u32::MAX,
        Some(p) => {
            lockout = Lockout {
                threshold: number(&p["threshold"])?.try_into().ok()?,
                window: Duration::from_secs(number(&p["observation-window"])?.checked_mul(60)?),
            };
        }
    }
    Some(HttpConfig { port, lockout })
}

/// Интерфейс, который не снят; `id` нет — не прочитан сам список.
#[derive(Debug, PartialEq)]
pub(crate) struct Unremoved {
    pub id: Option<String>,
    pub why: GuestError,
}

/// Отказ транспорта модулю: не отправлено — `Unavailable`; отправлено без ответа — `Timeout`.
pub(crate) fn guest_rci(e: RciError) -> GuestError {
    match e {
        RciError::Connect { .. } | RciError::Closed | RciError::Timeout { stage: Stage::Queue, .. } => GuestError::Unavailable(e.to_string()),
        RciError::Lost { .. } | RciError::Timeout { stage: Stage::Reply, .. } => GuestError::Timeout,
        RciError::Http { .. } => GuestError::Rejected(vec![(0, write::redact_keys(&e.to_string()))]),
        RciError::BadPath { .. } => GuestError::Invalid(e.to_string()),
        RciError::Body { .. } => GuestError::Internal(e.to_string()),
    }
}

pub(crate) fn guest_write(e: WriteError) -> GuestError {
    match e {
        WriteError::Transport(e) => guest_rci(e),
        WriteError::Status { failures, .. } => GuestError::Rejected(failures.into_iter().map(|m| (0, m)).collect()),
        WriteError::Batch { failures, .. } => GuestError::Rejected(failures),
        WriteError::Shape { .. } => GuestError::Internal(e.to_string()),
        WriteError::Closed => GuestError::Unavailable("ядро останавливается".to_owned()),
    }
}

/// Отказ NDMS (нетерпимый `status: error`) — одна W-строка с текстом NDMS (решение владельца
/// 20.12): вызывающий может ошибку проглотить, а журнал роутера её уже записал. Терпимые
/// отказы до сюда не доходят (`Ok`), сбой транспорта — не отказ NDMS.
fn warn_rejected<T>(r: Result<T, WriteError>) -> Result<T, WriteError> {
    if let Err(e @ (WriteError::Status { .. } | WriteError::Batch { .. })) = &r {
        // Текст NDMS может повторить присланное модулем — без управляющих символов.
        crate::log::warn(format_args!("запись отклонена: {}", write::escape(&e.to_string())));
    }
    r
}

/// Заказ сохранения на любом исходе записи (rci B2, F1018): отказ NDMS, таймаут и обрыв
/// (`Lost`) не значат «не применено». Через `Drop`, чтобы покрыть и отменённый вызов:
/// брошенный future мог уже отправить POST. Цена: запись, отменённая до отправки, тоже
/// заказывает сохранение — одна запись флеша без изменений.
///
/// Отступление от B2 («сброс кэшей»), решение владельца 21.12 (П1): своя запись карту
/// интерфейсов грязной не делает — её ведут хуки (уровни, адреса; появление и снос — через
/// `ifcreated`/`ifdestroyed`), а решения о записи берут свежий список (`confirm`, B12).
/// Цена: поле без хука (описание) в карте устаревает до следующего списка.
struct Changed<'a>(&'a Ndms);

impl Drop for Changed<'_> {
    fn drop(&mut self) {
        // Заказ — до снятия учёта: остановка, дождавшаяся нуля, увидит его во `flush`.
        self.0.saver.request();
        self.0.inflight.send_modify(|s| s.n -= 1);
    }
}

pub struct NdmsConfig {
    pub rci: RciConfig,
    pub bus_socket: PathBuf,
    /// Замок процесса; `start` отдаёт его читателю spool, `connect` — отпускает.
    pub spool: Arc<SpoolLock>,
    pub ndm_dir: PathBuf,
    pub sysfs: PathBuf,
    pub uptime: fn() -> Option<f64>,
}

#[derive(Debug, thiserror::Error)]
pub enum StartError {
    #[error("хуки ndm: spool: {0}")]
    Spool(io::Error),
    #[error("хуки ndm: установка скриптов: {0}")]
    Hooks(io::Error),
}

pub struct Running {
    pub ndms: Ndms,
    reader: SpoolReader,
    /// Насос хуков кончился: читатель spool остановился (сам или по `shutdown`).
    reader_end: Arc<Notify>,
}

/// Канал без хуков (`cleanup`): ни читателя spool, ни скриптов. Карта интерфейсов обновляется только
/// списком — снос идёт по свежему.
pub fn connect(cfg: NdmsConfig) -> Ndms {
    let rci = transport::spawn(cfg.rci);
    let bus = bus::spawn(cfg.bus_socket);
    let saver = save::spawn(rci.clone(), bus, cfg.uptime);
    let ifaces = ifaces::spawn(rci.clone(), cfg.sysfs.clone());
    Ndms::new(rci, ifaces, saver, Watchers::default(), cfg.sysfs)
}

/// Порядок (rci B13): читатель spool → насос хуков в карту → первый полный список →
/// скрипты хуков. Читатель до списка: событие между списком и чтением не теряется;
/// скрипты после: до каталога spool они пишут в никуда.
///
/// Приёмник хуков (Р23, потолок `HOOKS_CAP`): каждый хук — после применения к карте, в
/// порядке spool (Q2). Полон — насос ждёт, строки остаются в файле spool. Брошен — насос
/// ведёт карту дальше, наружу ничего.
///
/// Контракт потребителя: приёмник читает отдельная задача, которая сама не ждёт вызовов
/// NDMS (`create`, `hold_lists`, `snapshot`…) — их она передаёт другим задачам. Медленный
/// читатель останавливает и карту: насос, ждущий место в приёмнике, хуки не применяет.
pub async fn start(cfg: NdmsConfig) -> Result<(Running, mpsc::Receiver<Hook>), StartError> {
    let (spool, ndm_dir) = (cfg.spool.clone(), cfg.ndm_dir.clone());
    let spool_file = spool.spool_dir().join(hooks::SPOOL_FILE);
    let ndms = connect(cfg);
    // Каталог и файл spool — tmpfs, не флеш: синхронно.
    let (reader, mut rx) = hooks::spawn_reader(spool).map_err(StartError::Spool)?;
    let (out_tx, out_rx) = mpsc::channel(hooks::HOOKS_CAP);
    let (pump, pump_watchers) = (ndms.ifaces.clone(), ndms.watchers.clone());
    let reader_end = Arc::new(Notify::new());
    let pump_end = reader_end.clone();
    // Насос кончается вместе с читателем: тот при остановке или своём конце закрывает канал.
    tokio::spawn(async move {
        let mut out = Some(out_tx);
        while let Some(h) = rx.recv().await {
            // «После применения»: команды владельцу карты идут одной очередью — вызов
            // карты, сделанный получившим хук, встаёт за этим хуком.
            match h.kind {
                HookKind::IfCreated => {
                    let mut w = pump_watchers.lock().unwrap_or_else(PoisonError::into_inner);
                    w.list.retain(|(_, _, tx)| !tx.is_closed());
                    if let Some((_, own, _)) = w.list.iter_mut().find(|(_, own, _)| own.is_some_and(|f| f(&h.id))) {
                        *own = None;
                        w.imported.insert(h.id.clone());
                        pump.apply_imported(h.clone());
                    } else {
                        pump.apply(h.clone());
                    }
                    for (_, _, tx) in w.list.iter().filter(|(id, _, _)| id.as_ref().is_none_or(|id| *id == h.id)) {
                        let _ = tx.send(h.clone());
                    }
                }
                HookKind::IfDestroyed => {
                    pump.apply(h.clone());
                    pump_watchers.lock().unwrap_or_else(PoisonError::into_inner).imported.remove(&h.id);
                }
                HookKind::IfLayerChanged | HookKind::IfIpChanged => pump.apply(h.clone()),
                // Не об интерфейсе: карте не нужен.
                HookKind::Time => {}
            }
            if let Some(tx) = &out
                && tx.send(h).await.is_err()
            {
                out = None;
            }
        }
        // notify_one хранит разрешение: ждущий, пришедший позже, его получит.
        pump_end.notify_one();
    });
    // Р6: ndm мог ещё грузиться — карта остаётся «грязной», следующий snapshot спросит снова.
    if let Err(e) = ndms.ifaces.snapshot(Duration::ZERO).await {
        crate::log::warn(format_args!("ndms: первый список интерфейсов: {e}"));
    }
    // Скрипты лежат на флеше: запись — не на потоке рантайма.
    let installed = tokio::task::spawn_blocking(move || hooks::install(&ndm_dir, &spool_file))
        .await
        .unwrap_or_else(|e| Err(io::Error::other(e)));
    if let Err(e) = installed {
        // Р6: без скриптов карта молча устаревает — канал не стартует.
        reader.stop().await;
        return Err(StartError::Hooks(e));
    }
    Ok((Running { ndms, reader, reader_end }, out_rx))
}

impl Ndms {
    fn new(rci: Rci, ifaces: Ifaces, saver: Saver, watchers: Watchers, sysfs: PathBuf) -> Ndms {
        Ndms {
            rci,
            ifaces,
            saver,
            watchers,
            flight: Arc::default(),
            inflight: Arc::new(watch::channel(Inflight::default()).0),
            sysfs: Arc::new(sysfs),
            held: false,
        }
    }

    /// Закрыть приём записей (новая — `WriteError::Closed`) → дождаться записей в полёте
    /// (R001: их заказ сохранения встанет до `flush`) → сохранение несохранённого; всё — в
    /// границе `SHUTDOWN_FLUSH_BOUND`.
    pub async fn close(&self) -> Result<(), SaveError> {
        self.inflight.send_modify(|s| s.closed = true);
        let drained = async {
            // Отправитель жив (`self`): ожидание кончается только нулём.
            let _ = self.inflight.subscribe().wait_for(|s| s.n == 0).await;
            self.saver.flush().await
        };
        match tokio::time::timeout(SHUTDOWN_FLUSH_BOUND, drained).await {
            Ok(r) => r,
            Err(_) => {
                // Печатается здесь и только здесь: `serve` сообщает лишь итог для кода выхода.
                let e = SaveError(format!("остановка: сохранение не закончилось за {SHUTDOWN_FLUSH_BOUND:?}"));
                crate::log::error(&e);
                Err(e)
            }
        }
    }
}

impl Running {
    /// Читатель spool кончился без `shutdown` (каталог снесли, отказ inotify): без хуков карта
    /// молча устаревает (Р6) — `serve` останавливается по этой причине. Один ждущий.
    pub fn reader_end(&self) -> impl Future<Output = ()> + Send + 'static {
        let end = self.reader_end.clone();
        async move { end.notified().await }
    }

    /// `Ndms::close`, затем остановка читателя — каталог spool снят. Читатель останавливается и
    /// при сбое сохранения.
    pub async fn shutdown(self) -> Result<(), SaveError> {
        let r = self.ndms.close().await;
        self.reader.stop().await;
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::bus::tests::{listen, send_saved};
    use crate::ndms::hooks::{SCRIPT_NAME, SPOOL_FILE};
    use crate::ndms::save::SaveStatus;
    use crate::testutil::prod_sources;
    use crate::ndms::transport::tests::{read_req, resp};
    use crate::ndms::transport::RciError;
    use crate::ndms::write::tolerate_none;
    use crate::sys::accept::Acceptor;
    use crate::testutil::TmpDir;
    use serde_json::json;
    use std::io::Write;
    use std::net::SocketAddr;
    use std::path::Path;
    use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering::SeqCst};
    use std::sync::{Arc, Mutex};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;
    use tokio::sync::{mpsc, oneshot};

    const KN1810: &str = include_str!("testdata/show_interface_kn1810.json");
    const HOOK_DIRS: [&str; 5] = ["ifcreated.d", "ifdestroyed.d", "iflayerchanged.d", "ifipchanged.d", "time.d"];
    const STATUS_ERROR: &str = r#"{"interface":{"status":[{"status":"error","message":"boom"}]}}"#;

    /// Ответ фейка на запись (не список, не резолвер, не сохранение).
    #[derive(Clone, Copy)]
    enum Mode {
        Ok,
        StatusError,
        /// Молчит дольше срока транспорта.
        Silent,
        /// Прочитал POST и закрыл соединение без ответа.
        HangUp,
        /// Батч из двух: второй элемент — отказ.
        BatchPartial,
        /// Батч из трёх: отказы в первом и третьем с разным текстом.
        BatchTwoRejected,
    }

    type OnList = Arc<Mutex<Option<Box<dyn Fn() + Send>>>>;

    /// Фейк ndm: список интерфейсов (счётчик, отказ, проверка в момент приёма), резолвер
    /// имён (пустые ответы), POST сохранения (счётчик + сигнал), запись — по `mode`.
    struct Fake {
        addr: SocketAddr,
        gets: Arc<AtomicUsize>,
        saves: Arc<AtomicUsize>,
        saved_rx: mpsc::UnboundedReceiver<()>,
        fail_list: Arc<AtomicBool>,
        mode: Arc<Mutex<Mode>>,
        /// Вызывается в момент приёма GET списка, до ответа.
        on_list: OnList,
    }

    fn is_save(v: &Value) -> bool {
        *v == json!({"system":{"configuration":{"save":{}}}})
    }

    fn is_resolver(v: &Value) -> bool {
        let one = |c: &Value| c["show"]["interface"].get("system-name").is_some();
        match v {
            Value::Array(a) => a.first().is_some_and(one),
            c => one(c),
        }
    }

    async fn fake() -> Fake {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (saved_tx, saved_rx) = mpsc::unbounded_channel();
        let f = Fake {
            addr,
            gets: Arc::default(),
            saves: Arc::default(),
            saved_rx,
            fail_list: Arc::default(),
            mode: Arc::new(Mutex::new(Mode::Ok)),
            on_list: Arc::default(),
        };
        let (gets, saves, fail_list, mode, on_list) =
            (f.gets.clone(), f.saves.clone(), f.fail_list.clone(), f.mode.clone(), f.on_list.clone());
        tokio::spawn(async move {
            loop {
                let (mut s, _) = l.accept().await.unwrap();
                let (gets, saves, fail_list, mode, on_list, saved_tx) =
                    (gets.clone(), saves.clone(), fail_list.clone(), mode.clone(), on_list.clone(), saved_tx.clone());
                tokio::spawn(async move {
                    while let Some((head, body)) = read_req(&mut s).await {
                        let line = head.lines().next().unwrap().to_owned();
                        if line == "get /rci/show/interface/ http/1.1" {
                            if let Some(f) = on_list.lock().unwrap().as_ref() {
                                f();
                            }
                            gets.fetch_add(1, SeqCst);
                            let r = if fail_list.load(SeqCst) {
                                resp("500 Internal Server Error", "", "")
                            } else {
                                resp("200 OK", "", KN1810)
                            };
                            s.write_all(r.as_bytes()).await.unwrap();
                            continue;
                        }
                        assert_eq!(line, "post /rci/ http/1.1");
                        let req: Value = serde_json::from_slice(&body).unwrap();
                        let text = if is_save(&req) {
                            saves.fetch_add(1, SeqCst);
                            let _ = saved_tx.send(());
                            "{}".to_owned()
                        } else if is_resolver(&req) {
                            match &req {
                                Value::Array(a) => Value::Array(vec![json!({}); a.len()]).to_string(),
                                _ => "{}".to_owned(),
                            }
                        } else {
                            let m = *mode.lock().unwrap();
                            match m {
                                Mode::Ok => "{}".to_owned(),
                                Mode::StatusError => STATUS_ERROR.to_owned(),
                                Mode::BatchPartial => format!("[{{}},{STATUS_ERROR}]"),
                                Mode::BatchTwoRejected => format!("[{STATUS_ERROR},{{}},{}]", STATUS_ERROR.replace("boom", "bang")),
                                Mode::Silent => {
                                    tokio::time::sleep(Duration::from_secs(30)).await;
                                    return;
                                }
                                Mode::HangUp => {
                                    // shutdown, а не drop: EOF сразу (implementer-common).
                                    let _ = s.shutdown().await;
                                    return;
                                }
                            }
                        };
                        s.write_all(resp("200 OK", "", &text).as_bytes()).await.unwrap();
                    }
                });
            }
        });
        f
    }

    impl Fake {
        fn gets(&self) -> usize {
            self.gets.load(SeqCst)
        }
        fn saves(&self) -> usize {
            self.saves.load(SeqCst)
        }
        fn set(&self, m: Mode) {
            *self.mode.lock().unwrap() = m;
        }
    }

    /// Каталоги одного запуска: spool, ndm, sysfs и сокет шины (по умолчанию — его нет).
    struct Dirs {
        d: TmpDir,
    }

    impl Dirs {
        fn new() -> Self {
            let d = TmpDir::new("facade");
            std::fs::create_dir(d.join("sysfs")).unwrap();
            Dirs { d }
        }
        fn spool(&self) -> PathBuf {
            self.d.join("spool")
        }
        fn lock(&self) -> Arc<SpoolLock> {
            Arc::new(SpoolLock::take(self.spool()).unwrap())
        }
        fn ndm(&self) -> PathBuf {
            self.d.join("ndm")
        }
        fn cfg(&self, addr: SocketAddr) -> NdmsConfig {
            NdmsConfig {
                rci: RciConfig { addr, timeout: Duration::from_millis(300), ..RciConfig::router() },
                bus_socket: self.d.join("no-bus.sock"),
                spool: self.lock(),
                ndm_dir: self.ndm(),
                sysfs: self.d.join("sysfs"),
                uptime: up,
            }
        }
    }

    fn up() -> Option<f64> {
        Some(100.0)
    }

    fn scripts(ndm: &Path) -> usize {
        HOOK_DIRS.iter().filter(|d| ndm.join(d).join(SCRIPT_NAME).exists()).count()
    }

    async fn within<T>(f: impl std::future::Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(10), f).await.expect("не дождались")
    }

    /// Заказ сохранения дошёл до координатора: статус `Pending`.
    async fn pending(n: &Ndms) {
        within(n.saver().status().wait_for(|s| *s == SaveStatus::Pending)).await.unwrap();
    }

    /// П1 (решение владельца 21.12): после своей записи карта не грязная — следующий
    /// `snapshot(MAX)` без GET. Мутация: `mark_dirty` в `Changed::drop` → красный.
    async fn map_kept(n: &Ndms, f: &Fake) {
        let before = f.gets();
        within(n.ifaces().snapshot(Duration::MAX)).await.unwrap();
        assert_eq!(f.gets(), before, "snapshot после своей записи спросил список");
    }

    async fn started(f: &Fake, d: &Dirs) -> Running {
        let r = within(start(d.cfg(f.addr))).await.unwrap().0;
        assert_eq!(f.gets(), 1, "первый список");
        r
    }

    #[tokio::test]
    async fn rci_b2_write_success_requests_save_map_kept() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        // Карта чистая и свежая: без записи snapshot списка не спрашивает.
        within(r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
        assert_eq!(f.gets(), 1);
        assert_eq!(*r.ndms.saver().status().borrow(), SaveStatus::Idle);
        r.ndms.write(&json!({"interface":{"OpkgTun14":{}}}), tolerate_none).await.unwrap();
        pending(&r.ndms).await;
        map_kept(&r.ndms, &f).await;
    }

    // Мутация: заказ только на Ok → Pending не наступает, красный.
    #[tokio::test]
    async fn rci_b2_write_status_error_requests_save_map_kept() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        f.set(Mode::StatusError);
        match r.ndms.write(&json!({"interface":{}}), tolerate_none).await {
            Err(WriteError::Status { failures, .. }) => assert_eq!(failures, vec!["boom"]),
            other => panic!("{other:?}"),
        }
        pending(&r.ndms).await;
        map_kept(&r.ndms, &f).await;
    }

    // Мутация: заказ только при ответе (`?` до заказа) → красный.
    #[tokio::test]
    async fn rci_b2_write_transport_timeout_requests_save_map_kept() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        f.set(Mode::Silent);
        match r.ndms.write(&json!({"interface":{}}), tolerate_none).await {
            Err(WriteError::Transport(RciError::Timeout { .. })) => {}
            other => panic!("{other:?}"),
        }
        pending(&r.ndms).await;
        f.set(Mode::Ok);
        map_kept(&r.ndms, &f).await;
    }

    #[tokio::test]
    async fn rci_b2_write_lost_requests_save_map_kept() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        f.set(Mode::HangUp);
        match r.ndms.write(&json!({"interface":{}}), tolerate_none).await {
            Err(WriteError::Transport(RciError::Lost { .. })) => {}
            other => panic!("{other:?}"),
        }
        pending(&r.ndms).await;
        map_kept(&r.ndms, &f).await;
    }

    #[tokio::test]
    async fn rci_b2_write_batch_partial_failure_requests_save() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        f.set(Mode::BatchPartial);
        match r.ndms.write_batch(&[json!({"a":{}}), json!({"b":{}})], tolerate_none).await {
            Err(WriteError::Batch { failures, .. }) => assert_eq!(failures, vec![(1, "boom".to_owned())]),
            other => panic!("{other:?}"),
        }
        pending(&r.ndms).await;
        map_kept(&r.ndms, &f).await;
    }

    // Решение владельца 20.12: отказ NDMS на записи — одна W-строка фасада с текстом NDMS;
    // терпимый отказ и сбой транспорта (не отказ NDMS) — без W.
    // Мутация: без журнала в write (или в write_batch) → красный.
    #[tokio::test]
    async fn rci_b1_rejection_logged_once_as_warn() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        let warns = || crate::log::take_lines().into_iter().filter(|l| l.contains("boom")).collect::<Vec<_>>();
        warns();
        f.set(Mode::StatusError);
        r.ndms.write(&json!({"interface":{}}), tolerate_none).await.unwrap_err();
        let w = warns();
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].starts_with("W "), "{w:?}");
        fn boom(m: &str) -> bool {
            m == "boom"
        }
        r.ndms.write(&json!({"interface":{}}), boom).await.unwrap();
        assert_eq!(warns(), Vec::<String>::new(), "терпимый отказ в W");
        f.set(Mode::BatchPartial);
        r.ndms.write_batch(&[json!({"a":{}}), json!({"b":{}})], tolerate_none).await.unwrap_err();
        assert_eq!(warns().len(), 1);
        f.set(Mode::HangUp);
        r.ndms.write(&json!({"interface":{}}), tolerate_none).await.unwrap_err();
        assert!(!crate::log::take_lines().iter().any(|l| l.starts_with("W ")), "сбой транспорта в W");
    }

    // Батч с несколькими отказами — одна W-строка со всеми отказами (`[i] msg; [j] msg`).
    #[tokio::test]
    async fn rci_b1_batch_rejections_one_warn_line() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        crate::log::take_lines();
        f.set(Mode::BatchTwoRejected);
        r.ndms.write_batch(&[json!({"a":{}}), json!({"b":{}}), json!({"c":{}})], tolerate_none).await.unwrap_err();
        let w: Vec<_> = crate::log::take_lines().into_iter().filter(|l| l.contains("отклонена")).collect();
        assert_eq!(w.len(), 1, "{w:?}");
        assert!(w[0].contains("[0] boom; [2] bang"), "{w:?}");
    }

    // Отменённая запись могла уйти в NDMS: заказ — и на отмене.
    #[tokio::test]
    async fn rci_b2_cancelled_write_requests_save_map_kept() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        f.set(Mode::Silent);
        let body = json!({"interface":{}});
        let w = r.ndms.write(&body, tolerate_none);
        assert!(tokio::time::timeout(Duration::from_millis(50), w).await.is_err());
        pending(&r.ndms).await;
        f.set(Mode::Ok);
        map_kept(&r.ndms, &f).await;
    }

    // Мутация: скрипты до списка (или читатель после) → красный.
    #[tokio::test]
    async fn rci_b13_start_order_reader_then_list_then_scripts() {
        let (f, d) = (fake().await, Dirs::new());
        let seen = Arc::new(Mutex::new(Vec::new()));
        let (s, spool, ndm) = (seen.clone(), d.spool(), d.ndm());
        *f.on_list.lock().unwrap() = Some(Box::new(move || s.lock().unwrap().push((spool.is_dir(), scripts(&ndm)))));
        let _r = started(&f, &d).await;
        assert_eq!(*seen.lock().unwrap(), vec![(true, 0)], "в момент списка: spool есть, скриптов нет");
        assert_eq!(scripts(&d.ndm()), HOOK_DIRS.len());
    }

    #[tokio::test]
    async fn rci_b13_hook_reaches_iface_map() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        let m = within(r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
        assert_eq!(m["OpkgTun10"].conf, "running");
        let mut spool = std::fs::OpenOptions::new().append(true).open(d.spool().join(SPOOL_FILE)).unwrap();
        spool
            .write_all(b"type=iflayerchanged&id=OpkgTun10&system_name=opkgtun10&layer=conf&level=disabled&address=&t=1.5\n")
            .unwrap();
        within(async {
            loop {
                let m = r.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
                if m["OpkgTun10"].conf == "disabled" {
                    break;
                }
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert_eq!(f.gets(), 1, "хук применён без нового списка");
    }

    /// I-1: читатель кончился сам (каталог spool снесли) — `Running` это отдаёт, `serve`
    /// останавливается; до того сигнал молчит.
    // Мутация: насос без сигнала конца → `within` не дожидается, красный.
    #[tokio::test]
    async fn rci_b13_reader_end_is_observable() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        assert!(tokio::time::timeout(Duration::from_millis(200), r.reader_end()).await.is_err(), "конец без причины");
        let end = r.reader_end();
        std::fs::remove_dir_all(d.spool()).unwrap();
        within(end).await;
        within(r.shutdown()).await.unwrap();
    }

    #[tokio::test]
    async fn rci_start_first_list_failure_is_not_fatal() {
        let (f, d) = (fake().await, Dirs::new());
        f.fail_list.store(true, SeqCst);
        let r = started(&f, &d).await;
        assert_eq!(scripts(&d.ndm()), HOOK_DIRS.len());
        f.fail_list.store(false, SeqCst);
        within(r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
        assert_eq!(f.gets(), 2);
    }

    #[tokio::test]
    async fn rci_start_hook_install_failure_is_error_and_stops_reader() {
        let (f, d) = (fake().await, Dirs::new());
        std::fs::write(d.ndm(), b"not a dir").unwrap();
        match within(start(d.cfg(f.addr))).await {
            Err(StartError::Hooks(_)) => {}
            Err(e) => panic!("{e}"),
            Ok(_) => panic!("start при негодном ndm_dir"),
        }
        assert!(!d.spool().exists(), "каталог spool остался");
    }

    /// Шина с фейком ndm: на каждый POST сохранения — `ConfigurationSaved` позже T0, полёт
    /// закрывается событием, а не запасной границей 10 с.
    fn bus_answers_saves(f: &mut Fake, d: &Dirs) -> NdmsConfig {
        let path = d.d.join("bus.sock");
        let (mut acc, _listener) = listen(&path);
        let (_, dead) = mpsc::unbounded_channel();
        let mut saved = std::mem::replace(&mut f.saved_rx, dead);
        tokio::spawn(async move {
            let mut conn = acc.recv().await.unwrap();
            while saved.recv().await.is_some() {
                send_saved(&mut conn, "101.5").await;
            }
        });
        NdmsConfig { bus_socket: path, ..d.cfg(f.addr) }
    }

    #[tokio::test]
    async fn rci_shutdown_flushes_pending_save_then_removes_spool() {
        let (mut f, d) = (fake().await, Dirs::new());
        let cfg = bus_answers_saves(&mut f, &d);
        let r = within(start(cfg)).await.unwrap().0;
        r.ndms.write(&json!({"interface":{}}), tolerate_none).await.unwrap();
        assert_eq!(f.saves(), 0, "окно склейки ещё не прошло");
        within(r.shutdown()).await.unwrap();
        assert_eq!(f.saves(), 1, "POST сохранения до возврата shutdown");
        assert!(!d.spool().exists());
    }

    #[tokio::test]
    async fn rci_shutdown_without_changes_sends_no_save() {
        let (mut f, d) = (fake().await, Dirs::new());
        let cfg = bus_answers_saves(&mut f, &d);
        let r = within(start(cfg)).await.unwrap().0;
        within(r.shutdown()).await.unwrap();
        assert_eq!(f.saves(), 0);
        assert!(!d.spool().exists());
    }

    // Забытое удержание сноса не вешает остановку: граница, затем spool снят.
    // Мутация: flush без границы → тест висит до `within` (красный).
    #[tokio::test(start_paused = true)]
    async fn rci_shutdown_flush_bounded_with_live_hold() {
        let d = Dirs::new();
        let rci = transport::spawn(RciConfig::router());
        let bus = bus::spawn(d.d.join("no-bus.sock"));
        let saver = save::spawn(rci.clone(), bus.clone(), up);
        let ifaces = ifaces::spawn(rci.clone(), d.d.join("sysfs"));
        let (reader, _hooks) = hooks::spawn_reader(d.lock()).unwrap();
        let r = Running { ndms: Ndms::new(rci, ifaces, saver, Watchers::default(), d.d.join("sysfs")), reader, reader_end: Arc::default() };
        let _hold = r.ndms.saver().hold_for_removal().await;
        let t = tokio::time::Instant::now();
        let e = tokio::time::timeout(SHUTDOWN_FLUSH_BOUND * 2, r.shutdown()).await.expect("остановка зависла");
        assert!(e.is_err());
        assert_eq!(t.elapsed(), SHUTDOWN_FLUSH_BOUND);
        assert!(!d.spool().exists());
    }

    // --- `serve_with` (main.rs): проводка старт → сигнал → дренаж → сохранение → код выхода.
    // Здесь, а не в main.rs: нужен фейк ndm этого модуля, а предок (`crate`) виден потомку.
    // Сохранение несохранённого на остановке держит rci_shutdown_flushes_pending_save_then_removes_spool;
    // туннелей в `test_env` нет — `serve_with` здесь записей не даёт.

    fn http_listener() -> Acceptor {
        Acceptor::bind("127.0.0.1:0".parse().unwrap()).unwrap()
    }

    /// GET /api/health по сырому TCP: статусная строка ответа.
    async fn health(addr: SocketAddr) -> String {
        use tokio::io::AsyncReadExt;
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /api/health HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).lines().next().unwrap_or_default().to_owned()
    }

    // Мутация: `stop` не доходит до остановки HTTP → `within` не дожидается, красный.
    #[tokio::test]
    async fn serve_stop_signal_stops_cleanly() {
        let (f, d) = (fake().await, Dirs::new());
        let l = http_listener();
        let addr = l.local_addr().unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(crate::serve_with(l, d.cfg(f.addr), crate::test_env(&d.d), async move {
            let _ = stop_rx.await;
        }));
        within(async {
            while scripts(&d.ndm()) < 4 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        assert!(within(health(addr)).await.contains(" 200 "));
        stop_tx.send(()).unwrap();
        within(task).await.unwrap().unwrap();
        assert!(!d.spool().exists(), "spool не снят");
        assert_eq!(f.saves(), 0, "сохранение без правок");
    }

    // I-1: читатель кончился сам → обычная остановка и код ≠ 0 с причиной.
    // Мутация: без ветки reader_end в select → serve не выходит, красный.
    #[tokio::test]
    async fn serve_reader_end_stops_with_error() {
        let (f, d) = (fake().await, Dirs::new());
        let task = tokio::spawn(crate::serve_with(http_listener(), d.cfg(f.addr), crate::test_env(&d.d), std::future::pending()));
        within(async {
            while scripts(&d.ndm()) < 4 {
                tokio::time::sleep(Duration::from_millis(10)).await;
            }
        })
        .await;
        std::fs::remove_dir_all(d.spool()).unwrap();
        let e = within(task).await.unwrap().unwrap_err();
        assert!(e.contains("читатель spool"), "{e}");
    }

    // M-5: сигнал во время старта (ndm молчит на первом списке) — старт брошен сразу, а не
    // после срока RCI; spool снят, как после обычной остановки.
    // Мутация: старт без select на сигнал → ждёт срок RCI 30 с, `within` 10 с красный.
    #[tokio::test]
    async fn serve_stop_during_start_aborts_start() {
        let d = Dirs::new();
        // RCI принимает соединение и молчит; приём — признак «старт ждёт первый список».
        let rci = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let rci_addr = rci.local_addr().unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        tokio::spawn(async move {
            let (mut s, _) = rci.accept().await.unwrap();
            let _ = stop_tx.send(());
            let _ = read_req(&mut s).await;
            std::future::pending::<()>().await;
        });
        let mut cfg = d.cfg(rci_addr);
        cfg.rci.timeout = Duration::from_secs(30);
        let r = within(crate::serve_with(http_listener(), cfg, crate::test_env(&d.d), async move {
            let _ = stop_rx.await;
        }))
        .await;
        assert_eq!(r, Ok(()));
        assert!(!d.spool().exists(), "spool не снят");
    }

    // Чужой замок держателя группы взят, пока старт ещё ждёт первый список: служба вне AWGM,
    // стартующая с роутером, не опередит ядро. Мутация: `exclusive.start()` после старта канала
    // или без него → замок свободен, красный.
    #[tokio::test]
    async fn serve_takes_exclusive_locks_before_ndms() {
        use crate::module::exclusive::tests::{member, service};
        let d = Dirs::new();
        std::fs::write(d.d.join("core.json"), r#"{"schema":1,"exclusive":{"routing":"shoes"}}"#).unwrap();
        let rci = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let cfg = d.cfg(rci.local_addr().unwrap());
        let mut env = crate::test_env(&d.d);
        env.modules = crate::module::Registry::of(vec![member("shoes", true)]);
        let root = env.root.clone();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(crate::serve_with(http_listener(), cfg, env, async move {
            let _ = stop_rx.await;
        }));
        let _conn = within(rci.accept()).await.unwrap();
        assert!(service(&root).is_none());
        stop_tx.send(()).unwrap();
        within(task).await.unwrap().unwrap();
        assert!(service(&root).is_some(), "замок пережил ядро");
    }

    /// Журнал ядра — только через `log` (уровень в начале строки, P4 подменит приёмник в одном
    /// месте); печать в stderr — в самом `log.rs` и один раз в `main.rs`, итог выхода.
    // Мутация: `eprintln!` вместо `log::warn` в любом прод-файле → красный.
    #[test]
    fn log_eprintln_only_in_log_and_main_exit() {
        let mut found = Vec::new();
        for (rel, code) in prod_sources() {
            let n = code.matches("eprintln!").count() + code.matches("io::stderr()").count();
            let allowed = match rel.as_str() {
                "log.rs" | "main.rs" => 1,
                _ => 0,
            };
            if n != allowed {
                found.push((rel, n));
            }
        }
        assert!(found.is_empty(), "печать мимо log: {found:?}");
    }

    #[test]
    fn rci_post_checked_called_only_from_facade_and_cli() {
        let mut found = Vec::new();
        let mut saw_facade = false;
        for (rel, code) in prod_sources() {
            for needle in ["post_checked(", "post_batch_checked("] {
                if !code.contains(needle) {
                    continue;
                }
                match rel.as_str() {
                    "ndms/write.rs" | "ndms/save.rs" | "cli.rs" => {}
                    "ndms/facade.rs" => saw_facade = true,
                    _ => found.push((rel.clone(), needle)),
                }
            }
        }
        assert!(saw_facade, "сканер не видит фасад");
        assert!(found.is_empty(), "запись мимо фасада: {found:?}");
    }
    // --- P3, задача 5: хуки наружу, создание и снос записи (FakeNdms + Spool).

    use crate::testutil::{FakeNdms, Reply, Spool, hookcap};

    struct Chan {
        f: FakeNdms,
        sp: Spool,
        _d: TmpDir,
        r: Running,
        hooks: mpsc::Receiver<Hook>,
    }

    /// Канал на фейке; запросы старта (первый список, резолвер) забыты.
    async fn chan_on(f: FakeNdms) -> Chan {
        let sp = Spool::new();
        let d = TmpDir::new("facade5");
        std::fs::create_dir(d.join("sysfs")).unwrap();
        let cfg = NdmsConfig {
            rci: RciConfig { addr: f.addr(), ..RciConfig::router() },
            bus_socket: d.join("no-bus.sock"),
            spool: Arc::new(SpoolLock::take(sp.dir().to_owned()).unwrap()),
            ndm_dir: d.join("ndm"),
            sysfs: d.join("sysfs"),
            uptime: up,
        };
        let (r, hooks) = within(start(cfg)).await.unwrap();
        f.clear();
        Chan { f, sp, _d: d, r, hooks }
    }

    async fn chan() -> Chan {
        chan_on(FakeNdms::start(KN1810).await).await
    }

    fn save_body() -> Value {
        json!({"system":{"configuration":{"save":{}}}})
    }

    /// POST записи — без сохранения и резолвера.
    fn cmds(f: &FakeNdms) -> Vec<Value> {
        f.posts().into_iter().filter(|p| *p != save_body() && !p.to_string().contains("system-name")).collect()
    }

    fn list_gets(f: &FakeNdms) -> Vec<tokio::time::Instant> {
        f.requests().into_iter().filter(|r| r.method == "GET").map(|r| r.at).collect()
    }

    async fn first_post(f: &FakeNdms) {
        within(f.wait_reqs(|r| r.iter().any(|q| q.method == "POST"))).await;
    }

    /// Порядок хуков создания OpkgTunN на стенде 5.02.C.2: ctrl running, ctrl disabled,
    /// IfCreated, IfIpChanged (hookcap 106–109).
    fn create_hooks(id: &str, kernel: &str) -> Vec<Hook> {
        hookcap(106..=109, Some(("OpkgTun0", id, kernel))).into_iter().map(|(_, h)| h).collect()
    }

    async fn create_with_hook(c: &Chan) -> Result<Created, CreateError> {
        c.f.rule("OpkgTun3", Reply::Created("OpkgTun3"));
        let n = c.r.ndms.clone();
        let task = tokio::spawn(async move { n.create("OpkgTun3", &n.creation_flight().await).await });
        first_post(&c.f).await;
        c.sp.push_all(&create_hooks("OpkgTun3", "opkgtun3"));
        within(task).await.unwrap()
    }

    #[tokio::test]
    async fn rci_b6_create_confirmed_by_hook_gives_kernel_name() {
        let c = chan().await;
        let created = create_with_hook(&c).await.unwrap();
        assert_eq!((created.id(), created.kernel()), ("OpkgTun3", "opkgtun3"));
        assert_eq!(list_gets(&c.f).len(), 0, "список при подтверждении хуком");
        assert_eq!(cmds(&c.f), vec![json!({"interface":{"OpkgTun3":{}}})]);
    }

    // Мутация: без проверки фразы → ожидание, список, снос; красный.
    #[tokio::test(start_paused = true)]
    async fn rci_b6_no_phrase_touches_nothing() {
        let c = chan().await;
        match c.r.ndms.create("OpkgTun3", &c.r.ndms.creation_flight().await).await {
            Err(CreateError::NotCreated { .. }) => {}
            other => panic!("{other:?}"),
        }
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(cmds(&c.f), vec![json!({"interface":{"OpkgTun3":{}}})], "ровно один POST записи");
        assert!(list_gets(&c.f).is_empty());
    }

    // Мутация: повтор списка после первого «нет устройства» → второй GET, красный.
    #[tokio::test(start_paused = true)]
    async fn rci_b6_no_hook_one_list_then_removed() {
        let c = chan().await;
        c.f.rule("OpkgTun3", Reply::Created("OpkgTun3"));
        let t0 = tokio::time::Instant::now();
        match c.r.ndms.create("OpkgTun3", &c.r.ndms.creation_flight().await).await {
            Err(CreateError::Unconfirmed { id, removed }) => assert_eq!((id.as_str(), removed), ("OpkgTun3", true)),
            other => panic!("{other:?}"),
        }
        let gets = list_gets(&c.f);
        assert_eq!(gets.len(), 1);
        assert_eq!(gets[0] - t0, CREATE_CONFIRM, "список ровно через срок");
        let done = c.f.requests().len();
        tokio::time::sleep(Duration::from_secs(600)).await;
        assert_eq!(cmds(&c.f), vec![json!({"interface":{"OpkgTun3":{}}}), json!({"interface":{"OpkgTun3":{"no":true}}})]);
        let later: Vec<Value> = c.f.requests()[done..].iter().map(|r| r.body.clone()).collect();
        assert_eq!(later, vec![save_body()], "после сноса — только сохранение");
    }

    // Снос отвергнут — `removed: false`, запись осталась: туннель обязан это сообщить.
    // Мутация: `removed: true` безусловно → красный.
    #[tokio::test(start_paused = true)]
    async fn rci_b6_unconfirmed_removal_rejected_reports_not_removed() {
        let c = chan().await;
        c.f.rule("\"no\":true", Reply::Status("boom"));
        c.f.rule("OpkgTun3", Reply::Created("OpkgTun3"));
        match c.r.ndms.create("OpkgTun3", &c.r.ndms.creation_flight().await).await {
            Err(CreateError::Unconfirmed { id, removed }) => assert_eq!((id.as_str(), removed), ("OpkgTun3", false)),
            other => panic!("{other:?}"),
        }
        c.f.clear_rules();
        c.f.rule("\"no\":true", Reply::Transport);
        c.f.rule("OpkgTun4", Reply::Created("OpkgTun4"));
        match c.r.ndms.create("OpkgTun4", &c.r.ndms.creation_flight().await).await {
            Err(CreateError::Unconfirmed { removed, .. }) => assert!(!removed, "обрыв POST сноса"),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn rci_b6_import_takes_name_from_reply() {
        let c = chan().await;
        c.f.rule("import", Reply::Imported { created: "Wireguard2", intersects: "" });
        let n = c.r.ndms.clone();
        let task = tokio::spawn(async move { n.import_wireguard(b"[Interface]\n", "a.conf", wg, &n.creation_flight().await).await });
        first_post(&c.f).await;
        c.sp.push(&hk(HookKind::IfCreated, "Wireguard2", "nwg2"));
        let created = within(task).await.unwrap().unwrap();
        assert_eq!((created.id(), created.kernel()), ("Wireguard2", "nwg2"));
        c.f.clear_rules();
        c.f.rule(
            "import",
            Reply::Raw(r#"{"interface":{"wireguard":{"import":{"created":"","intersects":"","status":[{"status":"message","message":"no peers"}]}}}}"#),
        );
        match c.r.ndms.import_wireguard(b"[Interface]\n", "b.conf", wg, &c.r.ndms.creation_flight().await).await {
            Err(CreateError::NotCreated { messages }) => assert_eq!(messages, vec!["no peers"]),
            other => panic!("{other:?}"),
        }
    }

    fn wg(id: &str) -> bool {
        id.starts_with("Wireguard")
    }

    // П5: засчитать импорту можно только WireguardN — чужой UsbLte0, появившийся в полёте
    // импорта, остаётся чужим (обычный путь, «грязно»). Мутация: без проверки `own` →
    // кредит уходит UsbLte0, красный.
    #[tokio::test]
    async fn rci_import_credit_only_wireguard() {
        let c = chan().await;
        c.f.rule("import", Reply::Imported { created: "Wireguard2", intersects: "" });
        let n = c.r.ndms.clone();
        let task = tokio::spawn(async move { n.import_wireguard(b"[Interface]\n", "a.conf", wg, &n.creation_flight().await).await });
        first_post(&c.f).await;
        c.sp.push(&hk(HookKind::IfCreated, "UsbLte0", "usb0"));
        c.sp.push(&hk(HookKind::IfCreated, "Wireguard2", "nwg2"));
        within(task).await.unwrap().unwrap();
        assert_eq!((c.r.ndms.imported("UsbLte0"), c.r.ndms.imported("Wireguard2")), (false, true));
    }

    #[tokio::test]
    async fn rci_b9_remove_unable_to_find_is_already_absent() {
        let c = chan().await;
        c.f.rule("Wireguard9", Reply::Status("unable to find interface \"Wireguard9\"."));
        c.f.rule("Wireguard8", Reply::Status("boom"));
        let hold = c.r.ndms.saver().hold_for_removal().await;
        assert_eq!(c.r.ndms.remove("Wireguard9", &hold).await.unwrap(), Removed::AlreadyAbsent);
        assert_eq!(c.r.ndms.remove("Wireguard0", &hold).await.unwrap(), Removed::Gone);
        match c.r.ndms.remove("Wireguard8", &hold).await {
            Err(WriteError::Status { failures, .. }) => assert_eq!(failures, vec!["boom"]),
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test(start_paused = true)]
    async fn rci_b9_remove_under_hold_then_5s_before_save() {
        let c = chan().await;
        let saves = || c.f.requests().into_iter().filter(|r| r.body == save_body()).map(|r| r.at).collect::<Vec<_>>();
        let hold = c.r.ndms.saver().hold_for_removal().await;
        assert_eq!(c.r.ndms.remove("Wireguard0", &hold).await.unwrap(), Removed::Gone);
        tokio::time::sleep(Duration::from_secs(60)).await;
        assert!(saves().is_empty(), "сохранение при живом удержании");
        drop(hold);
        let released = tokio::time::Instant::now();
        tokio::time::sleep(Duration::from_secs(60)).await;
        let s = saves();
        assert_eq!(s.len(), 1);
        assert!(s[0] - released >= save::SAVE_AFTER_REMOVAL, "{:?}", s[0] - released);
    }

    fn hk(kind: HookKind, id: &str, system_name: &str) -> Hook {
        let e = String::new;
        Hook { kind, id: id.into(), system_name: system_name.into(), layer: e(), level: e(), address: e() }
    }

    fn filler(i: usize) -> Hook {
        hk(HookKind::IfIpChanged, &format!("Filler{i}"), "")
    }

    /// Ждать условия с потолком `within` (inotify и spool — настоящие, время не подменено).
    async fn until(mut cond: impl AsyncFnMut() -> bool) {
        within(async {
            while !cond().await {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
        .await;
    }

    async fn recv(rx: &mut mpsc::Receiver<Hook>) -> Hook {
        within(rx.recv()).await.expect("приёмник закрыт")
    }

    // Мутация: хук наружу до применения к карте → насос, ждущий у полного приёмника, хук 23
    // не применил, карта показывает conf running (строка 11), красный.
    #[tokio::test]
    async fn rci_b15_hooks_forwarded_in_spool_order_after_map() {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard2", json!({"summary":{"layer":{"conf":"running"}}}));
        let mut c = chan_on(f).await;
        let hs: Vec<Hook> = hookcap(5..=34, None).into_iter().map(|(_, h)| h).collect();
        assert_eq!(hs.len(), 28);
        let line23 = hs.iter().position(|h| (h.layer.as_str(), h.level.as_str()) == ("conf", "disabled")).unwrap();
        assert_eq!(line23, 17, "строка 23 захвата");
        // Заполнители перед захватом: IfCreated (строка 7) — последний, что влезает в
        // приёмник, — полный приёмник значит «IfCreated применён». Список снимается тогда, и
        // хуки 9.. ложатся на чистую карту.
        let created = hs.iter().position(|h| h.kind == HookKind::IfCreated).unwrap();
        let pad = hooks::HOOKS_CAP - 1 - created;
        // Сколько прочитать, чтобы насос применил строку 23 и ждал места, чтобы отдать её.
        // Насос применил HOOKS_CAP + 1 + прочитанные; строка 23 — элемент pad + line23 + 1.
        let reads = pad + line23 - hooks::HOOKS_CAP;
        c.sp.push_all(&(0..pad).map(filler).collect::<Vec<_>>());
        c.sp.push_all(&hs);
        until(async || c.hooks.len() == hooks::HOOKS_CAP).await;
        // Хук, применённый во время списка, метит карту снова (B14): список повторяется,
        // пока snapshot не обойдётся без GET — тогда насос стоит, карта чистая.
        let n = c.r.ndms.clone();
        let f = &c.f;
        until(async || {
            let before = list_gets(f).len();
            n.ifaces().snapshot(Duration::MAX).await.unwrap();
            list_gets(f).len() == before
        })
        .await;
        let base = list_gets(&c.f).len();
        let m = within(c.r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
        assert_eq!(m["Wireguard2"].conf, "running");
        for i in 0..reads {
            assert_eq!(recv(&mut c.hooks).await, filler(i));
        }
        // Мутация «отдать до apply»: строка 23 у насоса, но не применена — условие не наступит.
        until(async || n.ifaces().snapshot(Duration::MAX).await.unwrap()["Wireguard2"].conf == "disabled").await;
        assert_eq!(list_gets(&c.f).len(), base, "карта без нового списка");
        let mut got = Vec::new();
        for _ in reads..pad + hs.len() {
            got.push(recv(&mut c.hooks).await);
        }
        let (fill, ours): (Vec<Hook>, Vec<Hook>) = got.into_iter().partition(|h| h.id.starts_with("Filler"));
        assert_eq!(fill, (reads..pad).map(filler).collect::<Vec<_>>());
        assert_eq!(ours, hs, "порядок spool");
    }

    // Мутация: насос не отдаёт `Time` дальше → первым приходит `Filler1`, красный.
    #[tokio::test]
    async fn time_hook_reaches_the_receiver() {
        let mut c = chan().await;
        c.sp.push(&hk(HookKind::Time, "", ""));
        c.sp.push(&filler(1));
        assert_eq!(recv(&mut c.hooks).await, hk(HookKind::Time, "", ""));
        assert_eq!(recv(&mut c.hooks).await, filler(1));
    }

    // Мутация: приёмник без потолка (unbounded) → насос применил все 200, красный.
    #[tokio::test]
    async fn rci_r23_full_receiver_backpressures_spool() {
        let mut c = chan().await;
        let conf = |i: usize| Hook { layer: "conf".into(), level: format!("c{i}"), ..hk(HookKind::IfLayerChanged, "OpkgTun10", "opkgtun10") };
        let hs: Vec<Hook> = (1..=200).map(conf).collect();
        c.sp.push_all(&hs);
        let n = c.r.ndms.clone();
        let applied = async || -> usize {
            let m = n.ifaces().snapshot(Duration::MAX).await.unwrap();
            m["OpkgTun10"].conf.trim_start_matches('c').parse().unwrap_or(0)
        };
        until(async || c.hooks.len() >= hooks::HOOKS_CAP && applied().await > hooks::HOOKS_CAP).await;
        // Отсутствие продвижения проверяется только окном: условия «насос больше не пойдёт»
        // снаружи не видно. Без потолка 200 хуков разбираются за единицы мс.
        tokio::time::sleep(Duration::from_millis(200)).await;
        let applied = applied().await;
        // Приёмник полон (HOOKS_CAP) + один у насоса; остальное — в канале читателя и в файле.
        assert!((hooks::HOOKS_CAP..=hooks::HOOKS_CAP + 1).contains(&applied), "применено {applied}");
        let mut got = Vec::new();
        for _ in 0..200 {
            got.push(recv(&mut c.hooks).await);
        }
        assert_eq!(got, hs);
    }

    #[tokio::test]
    async fn rci_b15_waiter_does_not_swallow_hook() {
        let mut c = chan().await;
        create_with_hook(&c).await.unwrap();
        let mut got = Vec::new();
        for _ in 0..4 {
            got.push(recv(&mut c.hooks).await);
        }
        assert_eq!(got, create_hooks("OpkgTun3", "opkgtun3"));
    }

    // Мутация: значения всех листьев в строке → ключ в журнале, красный.
    #[tokio::test]
    async fn rci_write_logs_paths_bools_no_secrets() {
        let c = chan().await;
        crate::log::take_lines();
        let n = &c.r.ndms;
        // Тела — формы tunnel/own/forms.rs (private_key, up, default_route, no_ip_global).
        n.write(&json!({"interface":{"Wireguard2":{"wireguard":{"private-key":"SECRETKEY="}}}}), tolerate_none).await.unwrap();
        n.write(&json!({"interface":{"Wireguard2":{"up":true}}}), tolerate_none).await.unwrap();
        n.write(&json!({"ip":{"route":{"default":true,"interface":"GigabitEthernet0/Vlan2"}}}), tolerate_none).await.unwrap();
        n.write_batch(&[json!({"interface":{"Wireguard2":{"up":false}}}), json!({"parse":"interface Wireguard2 no ip global"})], tolerate_none)
            .await
            .unwrap();
        n.write(&json!({"parse":"interface Wireguard2 wireguard peer AAA= preshared-key SECRETPSK"}), tolerate_none).await.unwrap();
        c.f.rule("import", Reply::Raw(r#"{"interface":{"wireguard":{"import":{"created":""}}}}"#));
        let conf = b"[Interface]\nPrivateKey = SECRETCONF\n";
        n.import_wireguard(conf, "s.conf", wg, &n.creation_flight().await).await.unwrap_err();
        let all = crate::log::take_lines();
        let posts: Vec<&str> = all.iter().map(String::as_str).filter(|l| l.starts_with("I ndms: POST ")).collect();
        assert_eq!(
            posts,
            vec![
                "I ndms: POST interface.Wireguard2.wireguard.private-key",
                "I ndms: POST interface.Wireguard2.up=true",
                "I ndms: POST ip.route.default=true,ip.route.interface=GigabitEthernet0/Vlan2",
                "I ndms: POST interface.Wireguard2.up=false,parse=interface Wireguard2 no ip global",
                "I ndms: POST parse",
                "I ndms: POST interface.wireguard.import",
            ]
        );
        let b64 = forms::base64(conf);
        for l in &all {
            assert!(!l.contains("SECRET") && !l.contains(&b64) && !l.contains("s.conf"), "{l}");
        }
    }
    #[tokio::test]
    async fn tunnels_b9_facade_hold_lists_is_list_barrier() {
        let c = chan().await;
        let hold = c.r.ndms.hold_lists().await;
        // Своя запись карту не грязнит (П1) — список нужен по иной причине.
        c.r.ndms.ifaces().mark_dirty();
        assert!(tokio::time::timeout(Duration::from_millis(200), c.r.ndms.ifaces().snapshot(Duration::MAX)).await.is_err());
        assert!(list_gets(&c.f).is_empty());
        drop(hold);
        within(c.r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
        assert_eq!(list_gets(&c.f).len(), 1);
    }

    // --- P4a, задача 6: ручки NDMS модулей.

    use crate::grant::granted;

    fn hello() -> ModuleName {
        "hello".parse().unwrap()
    }

    fn own_id(s: &str) -> OwnId {
        s.parse().unwrap()
    }

    /// Канал на KN1810 с записью `Wireguard2` модуля `hello` (у фикстуры есть `Wireguard0`).
    async fn chan_wg2() -> Chan {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard2", json!({"description":"srv [awgm:hello/srv-1]"}));
        chan_on(f).await
    }

    async fn gw(c: &Chan, cmds: &[Value], tolerate: &[&str]) -> Result<Vec<Value>, GuestError> {
        let t: Vec<String> = tolerate.iter().map(|s| s.to_string()).collect();
        c.r.ndms.write_guest(&granted(), &hello(), cmds, &t).await
    }

    fn no_taken(_: &str) -> bool {
        false
    }

    async fn create_wg(c: &Chan, desc: &str) -> Result<Created, GuestError> {
        c.r.ndms.create_guest(&granted(), &hello(), IfaceClass::Wireguard, &own_id("srv-1"), desc, &no_taken).await
    }

    // Мутация: всегда массив → одиночный POST массивом, красный.
    #[tokio::test]
    async fn guest_write_single_is_object_batch_is_array() {
        let c = chan_wg2().await;
        let one = json!({"interface":{"Wireguard2":{"up":true}}});
        let two = json!({"parse":"ip route 1.2.3.4 Wireguard2"});
        assert_eq!(gw(&c, std::slice::from_ref(&one), &[]).await.unwrap().len(), 1);
        assert_eq!(gw(&c, &[one.clone(), two.clone()], &[]).await.unwrap().len(), 2);
        assert_eq!(cmds(&c.f), vec![one.clone(), json!([one, two])]);
    }

    // Review Focus 4. Мутация на каждое условие `refuse`/`interfaces_addressed` — свой случай
    // красный; «`no` на любой глубине» — контроль со снятием пира красный.
    #[tokio::test]
    async fn guest_write_refusals_send_nothing() {
        let c = chan_wg2().await;
        let ok = json!({"interface":{"Wireguard2":{"up":true}}});
        let refused = [
            vec![json!({"interface":{"Wireguard2":{"no":true}}})],
            vec![ok.clone(), json!({"interface":{"Wireguard2":{"no":true}}})],
            vec![json!({"parse":"NO   Interface  Wireguard2"})],
            vec![json!({"parse":"no int Wireguard2"})],
            vec![json!({"parse":"interface Wireguard9"})],
            vec![json!({"parse":"int Wireguard9"})],
            vec![json!({"interface":{"Wireguard9":{"up":true}}})],
            vec![json!({"interface":{"wireguard":{"import":"…","name":"","filename":"x"}}})],
            vec![],
            // Раунд 2 ревью: строгая форма.
            vec![json!([{"show":{"interface":{}}}])],
            vec![json!({"interface":[{"Wireguard2":{"no":true}}]})],
            vec![json!({"interface":{"Wireguard2":[{"no":true}]}})],
            vec![json!({"interface ":{"Wireguard2":{"no":true}}})],
            vec![json!({" show":{"interface":{}}})],
            vec![json!({"interface":{"Wireguard2":{"no ":true}}})],
            vec![json!({"parse":"no\u{b}interface Wireguard2"})],
            vec![json!({"no":{"interface":{"Wireguard2":{}}}})],
            vec![json!({"interface":"Wireguard2"})],
            vec![ok.clone(), json!({"interface":"Wireguard9"})],
            vec![json!({"no":{"interface":"Wireguard2"}})],
            // Раунд 4: описание своего интерфейса пишет только ядро.
            vec![json!({"interface":{"Wireguard2":{"descr":"x"}}})],
            vec![json!({"parse":"interface Wireguard2 description x"})],
        ];
        for cmds in refused {
            match gw(&c, &cmds, &[]).await {
                Err(GuestError::Invalid(_)) => {}
                other => panic!("{cmds:?}: {other:?}"),
            }
        }
        assert!(c.f.posts().is_empty(), "{:?}", c.f.posts());
        // Присланный модулем id в тексте ошибки — в кавычках и экранированным (управляющие
        // символы в ключе отказаны раньше, формой).
        match gw(&c, &[json!({"interface":{"X\"Y":{"up":true}}})], &[]).await {
            Err(GuestError::Invalid(m)) => assert!(m.contains(r#""X\"Y""#), "{m}"),
            other => panic!("{other:?}"),
        }
        let sent = [
            ok,
            json!({"interface":{"Wireguard2":{"wireguard":{"peer":[{"no":true,"key":"K"}]}}}}),
            json!({"parse":"interface Wireguard2 up"}),
            json!({"parse":"ip route 1.2.3.4 255.255.255.255 Wireguard2"}),
            // Интерфейс назван значением — косвенная команда, не обращение к нему.
            json!({"ip":{"route":{"host":"1.2.3.4","interface":"Wireguard2"}}}),
            json!({"ip":{"name-server":[{"address":"1.1.1.1","interface":"Wireguard2"}]}}),
            json!({"ip":{"policy":{"P":{"permit":[{"interface":"ISP","global":true}]}}}}),
            json!({"interface":{"Wireguard2":{"ip":{"access-group":[{"acl":"x","in":true}]}}}}),
        ];
        for cmd in &sent {
            gw(&c, std::slice::from_ref(cmd), &[]).await.unwrap_or_else(|e| panic!("{cmd}: {e:?}"));
        }
        assert_eq!(cmds(&c.f), sent);
    }

    // Ревью I1: метку владельца пишет только ядро. Мутация: без отказа на `[awgm:` → POST
    // описания с чужой меткой уходит, красный.
    #[tokio::test]
    async fn guest_forged_label_refused() {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("OpkgTun0", json!({"description":"tun [awgm:t-aaaaaa]"}));
        let c = chan_on(f).await;
        for cmd in [
            json!({"interface":{"OpkgTun0":{"description":"x [awgm:hello/a]"}}}),
            json!({"parse":"interface OpkgTun0 description x [awgm:hello/a]"}),
        ] {
            assert!(matches!(gw(&c, std::slice::from_ref(&cmd), &[]).await, Err(GuestError::Invalid(_))), "{cmd}");
        }
        assert!(c.f.posts().is_empty(), "{:?}", c.f.posts());
        // Интерфейс туннеля ядра модулю не снять.
        assert_eq!(c.r.ndms.remove_guest(&granted(), &hello(), "OpkgTun0").await, Err(GuestError::NotOwned));
        assert!(cmds(&c.f).is_empty());
    }

    // Ревью I3: обходы В4 и сокращения ключей. Мутация на каждое правило `refuse` — свой
    // случай красный (`guest_refuse_rules`); здесь — что ни один не доходит до NDMS.
    #[tokio::test]
    async fn guest_write_v4_bypass_refused() {
        let c = chan_wg2().await;
        for cmd in [
            json!({"show":{"interface":{}}}),
            json!({"show":{"interface":{"Wireguard2":{}}}}),
            json!({"parse":"show interface"}),
            json!({"parse":"sh int"}),
            json!({"parse":["show interface"]}),
            json!({"int":{"Wireguard2":{"no":true}}}),
            json!({"Interface":{"Wireguard2":{"No":true}}}),
            json!({"parse":"interface \"Wireguard2\" up"}),
        ] {
            assert!(matches!(gw(&c, std::slice::from_ref(&cmd), &[]).await, Err(GuestError::Invalid(_))), "{cmd}");
        }
        assert!(c.f.posts().is_empty(), "{:?}", c.f.posts());
        for p in ["sho/interface", "show/rc/interface", "SH/rc/int/"] {
            assert!(matches!(c.r.ndms.read_guest(&granted(), &hello(), p).await, Err(GuestError::Invalid(_))), "{p}");
        }
        assert!(c.f.requests().is_empty());
    }

    // Мутация: `any` вместо `all` → терпим один из двух — `Ok`, красный.
    #[tokio::test]
    async fn guest_write_tolerate_requires_every_failure() {
        let c = chan_wg2().await;
        c.f.rule("a-fail", Reply::Status("Boom A"));
        c.f.rule("b-fail", Reply::Status("bang b"));
        let cmds = [json!({"ip":{"a-fail":{}}}), json!({"ip":{"b-fail":{}}})];
        match gw(&c, &cmds, &["boom"]).await {
            Err(GuestError::Rejected(f)) => assert_eq!(f, vec![(0, "Boom A".to_owned()), (1, "bang b".to_owned())]),
            other => panic!("{other:?}"),
        }
        assert_eq!(gw(&c, &cmds, &["BOOM", "Bang"]).await.unwrap().len(), 2);
        match gw(&c, &cmds[..1], &["bang"]).await {
            Err(GuestError::Rejected(f)) => assert_eq!(f, vec![(0, "Boom A".to_owned())]),
            other => panic!("{other:?}"),
        }
        gw(&c, &cmds[..1], &["boom"]).await.unwrap();
        let n = c.f.posts().len();
        // Пустая подстрока терпела бы любой отказ. Мутация: без проверки → `Ok`, красный.
        assert!(matches!(gw(&c, &cmds[..1], &["x", ""]).await, Err(GuestError::Invalid(_))));
        assert_eq!(c.f.posts().len(), n);
    }

    // Мутация: заказ сохранения только на `Ok` → `Pending` не наступает, красный.
    #[tokio::test]
    async fn guest_write_requests_save_on_reject_and_timeout() {
        for (reply, want) in [(Reply::Status("boom"), "rejected"), (Reply::Transport, "timeout")] {
            let c = chan_wg2().await;
            c.f.rule("x-cmd", reply);
            let r = gw(&c, &[json!({"ip":{"x-cmd":{}}})], &[]).await;
            match (r, want) {
                (Err(GuestError::Rejected(_)), "rejected") | (Err(GuestError::Timeout), "timeout") => {}
                (r, _) => panic!("{want}: {r:?}"),
            }
            pending(&c.r.ndms).await;
        }
    }

    // Мутация: прежнее условие `key|preshared` для `parse` → «password x» в журнале, красный.
    #[tokio::test]
    async fn guest_write_log_line_has_module_and_no_secret() {
        let c = chan_wg2().await;
        crate::log::take_lines();
        let key = format!("{}=", "A".repeat(43));
        gw(&c, &[json!({"interface":{"Wireguard2":{"wireguard":{"private-key":key},"password":"p"}}})], &[]).await.unwrap();
        gw(&c, &[json!({"parse":"ip http password xsecretx"})], &[]).await.unwrap();
        let lines: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.contains("POST")).collect();
        assert_eq!(lines.len(), 2, "{lines:?}");
        for l in &lines {
            assert!(l.starts_with("I [hello] ndms: POST "), "{l}");
            assert!(!l.contains(&key) && !l.contains("\"p\"") && !l.contains("=p") && !l.contains("xsecretx"), "{l}");
        }
    }

    // Мутация: без `redact_keys` у отказа → ключ в `Rejected`, красный.
    #[tokio::test]
    async fn guest_rejected_messages_are_redacted() {
        const K: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
        let c = chan_wg2().await;
        c.f.rule("x-cmd", Reply::Status("bad key BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA= here"));
        match gw(&c, &[json!({"ip":{"x-cmd":{}}})], &[]).await {
            Err(GuestError::Rejected(f)) => assert_eq!(f, vec![(0, "bad key <ключ> here".to_owned())]),
            other => panic!("{other:?}"),
        }
        assert!(!crate::log::take_lines().iter().any(|l| l.contains(K)));
    }

    // Мутация: без `escape` в `warn_rejected` → перевод строки в журнале, красный.
    #[tokio::test]
    async fn guest_rejected_log_line_escaped() {
        let c = chan_wg2().await;
        crate::log::take_lines();
        c.f.rule("x-cmd", Reply::Status("bad\nW [core] fake"));
        assert!(matches!(gw(&c, &[json!({"ip":{"x-cmd":{}}})], &[]).await, Err(GuestError::Rejected(_))));
        let lines = crate::log::take_lines();
        assert!(lines.iter().any(|l| l.contains(r"bad\nW [core] fake")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains('\n')), "{lines:?}");
    }

    /// `create_guest` в задаче; хук `ifcreated` — когда у фейка появится POST создания `id`.
    async fn create_hooked(c: &Chan, id: &str, kernel: &str, desc: &str) -> Result<Created, GuestError> {
        let n = c.r.ndms.clone();
        let desc = desc.to_owned();
        let task = tokio::spawn(async move {
            n.create_guest(&granted(), &hello(), IfaceClass::Wireguard, &own_id("srv-1"), &desc, &no_taken).await
        });
        let body = forms::create(id);
        within(c.f.wait_post(&body)).await;
        c.sp.push(&hk(HookKind::IfCreated, id, kernel));
        within(task).await.unwrap()
    }

    // Мутация: описание без метки → красный.
    #[tokio::test]
    async fn guest_create_picks_lowest_free_and_labels() {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard1", json!({}));
        f.rule(&forms::create("Wireguard2").to_string(), Reply::Created("Wireguard2"));
        let c = chan_on(f).await;
        let created = create_hooked(&c, "Wireguard2", "nwg2", "srv").await.unwrap();
        assert_eq!((created.id(), created.kernel()), ("Wireguard2", "nwg2"));
        assert_eq!(cmds(&c.f), vec![json!({"interface":{"Wireguard2":{}}}), json!({"interface":{"Wireguard2":{"description":"srv [awgm:hello/srv-1]"}}})]);
    }

    // В3. Мутация: перебор следующего номера → два POST создания, красный.
    #[tokio::test]
    async fn index_too_large_is_no_free_number() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&forms::create("Wireguard1").to_string(), Reply::Status("Network::Interface::Repository: index 1 is too large."));
        let c = chan_on(f).await;
        assert_eq!(create_wg(&c, "x").await.unwrap_err(), GuestError::Unavailable("нет свободного номера".into()));
        assert_eq!(cmds(&c.f), vec![forms::create("Wireguard1")]);
    }

    // Ревью задачи 6 (minor 5): не подтвердилась — `Timeout` и снос под той же единицей.
    // Мутация: без сноса → `no` нет, красный.
    #[tokio::test(start_paused = true)]
    async fn guest_create_unconfirmed_removes_created() {
        let c = chan().await;
        // Фраза есть, а в список фейка запись не попадает (`Raw` список не меняет).
        c.f.rule(
            &forms::create("Wireguard1").to_string(),
            Reply::Raw(r#"{"interface":{"status":[{"status":"message","message":"\"Wireguard1\" interface created."}]}}"#),
        );
        assert_eq!(create_wg(&c, "x").await.unwrap_err(), GuestError::Timeout);
        tokio::time::sleep(Duration::from_secs(600)).await;
        let posts = cmds(&c.f);
        assert_eq!(posts, vec![forms::create("Wireguard1"), forms::remove("Wireguard1")], "{posts:?}");
    }

    // П8. Мутация: без сноса при отказе метки → `no` нет, красный.
    #[tokio::test]
    async fn guest_create_label_write_failed_removes_created() {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard1", json!({}));
        f.rule(&forms::create("Wireguard2").to_string(), Reply::Created("Wireguard2"));
        f.rule("description", Reply::Status("boom"));
        let c = chan_on(f).await;
        assert_eq!(create_hooked(&c, "Wireguard2", "nwg2", "srv").await.unwrap_err(), GuestError::Rejected(vec![(0, "boom".into())]));
        assert!(cmds(&c.f).contains(&json!({"interface":{"Wireguard2":{"no":true}}})), "{:?}", cmds(&c.f));
    }

    // Раунд 5: отказ сноса в журнале — без управляющих символов. Мутация: `{r}` без
    // `escape` в `discard_guest` → перевод строки в журнале, красный.
    #[tokio::test]
    async fn guest_discard_log_escaped() {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard1", json!({}));
        f.rule(&forms::create("Wireguard2").to_string(), Reply::Created("Wireguard2"));
        f.rule("description", Reply::Status("boom"));
        f.rule(r#""no":true"#, Reply::Status("gone\nW [core] fake"));
        let c = chan_on(f).await;
        crate::log::take_lines();
        assert!(create_hooked(&c, "Wireguard2", "nwg2", "srv").await.is_err());
        let lines = crate::log::take_lines();
        assert!(lines.iter().any(|l| l.contains("без метки не снесена")), "{lines:?}");
        assert!(!lines.iter().any(|l| l.contains('\n')), "{lines:?}");
    }

    // Review Focus 5. Импорт ждёт подтверждения под замком (хука нет — `CREATE_CONFIRM` по
    // приостановленным часам, затем список и снос): создание модуля идёт только после, и его
    // `ifcreated` не может уйти в кредит импорта. Мутация: `create_guest` без
    // `creation_flight` → POST модуля в полёте импорта, красный.
    #[tokio::test(start_paused = true)]
    async fn guest_create_serialized_with_import() {
        let c = chan().await;
        c.f.rule("import", Reply::Imported { created: "Wireguard1", intersects: "" });
        for id in ["Wireguard1", "Wireguard2"] {
            c.f.rule(&forms::create(id).to_string(), Reply::Created(id));
        }
        let n = c.r.ndms.clone();
        let import = tokio::spawn(async move { n.import_wireguard(b"[Interface]\n", "a.conf", wg, &n.creation_flight().await).await });
        first_post(&c.f).await;
        let import_at = c.f.requests().into_iter().find(|r| r.body.to_string().contains("import")).unwrap().at;
        let guest = create_wg(&c, "").await;
        assert!(matches!(within(import).await.unwrap(), Err(CreateError::Unconfirmed { .. })));
        assert_eq!(guest.unwrap_err(), GuestError::Timeout);
        let creates: Vec<_> = c
            .f
            .requests()
            .into_iter()
            .filter(|r| r.body["interface"].as_object().is_some_and(|o| o.len() == 1 && o.values().all(|v| *v == json!({}))))
            .collect();
        assert_eq!(creates.len(), 1, "{creates:?}");
        assert!(creates[0].at >= import_at + CREATE_CONFIRM, "POST модуля в полёте импорта");
        let id = creates[0].body["interface"].as_object().unwrap().keys().next().unwrap().clone();
        assert!(!c.r.ndms.imported(&id));
    }

    // Ревью I2: остановка во время `create_guest` ждёт всё создание; метка ложится, хотя
    // приём уже закрыт. Подтверждение — списком через `CREATE_CONFIRM` (часы приостановлены,
    // хука нет): между POST создания и меткой есть промежуток без записей в полёте.
    // Мутация: внутренние записи под закрытием отклоняются → метка `Closed`, красный; без
    // единицы на всё создание → сохранение остановки в промежутке, до метки, красный.
    #[tokio::test(start_paused = true)]
    async fn guest_create_survives_shutdown() {
        let f = FakeNdms::start(KN1810).await;
        f.rule(&forms::create("Wireguard1").to_string(), Reply::Created("Wireguard1"));
        f.rule(r#""name":"Wireguard1""#, Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg1"}}}"#));
        let c = chan_on(f).await;
        std::fs::create_dir(c._d.join("sysfs").join("nwg1")).unwrap();
        let n = c.r.ndms.clone();
        let guest = tokio::spawn(async move { n.create_guest(&granted(), &hello(), IfaceClass::Wireguard, &own_id("srv-1"), "srv", &no_taken).await });
        let body = forms::create("Wireguard1");
        within(c.f.wait_post(&body)).await;
        let sd = tokio::spawn(c.r.shutdown());
        assert_eq!(guest.await.unwrap().unwrap().kernel(), "nwg1");
        // Без `within`: граница сохранения без шины (`SAVE_FALLBACK`) длиннее его потолка.
        sd.await.unwrap().unwrap();
        let done = tokio::time::Instant::now();
        let reqs = c.f.requests();
        let label = json!({"interface":{"Wireguard1":{"description":"srv [awgm:hello/srv-1]"}}});
        let label_at = reqs.iter().find(|r| r.body == label).expect("метки нет").at;
        // Сохранение остановки — после метки (метка во флеше к концу остановки).
        assert!(reqs.iter().any(|r| r.body == save_body() && r.at >= label_at && r.at <= done), "сохранение остановки до метки");
    }

    #[tokio::test]
    async fn guest_create_description_over_256_is_invalid() {
        let c = chan().await;
        // Раунд 5: подделка метки и управляющие символы. Мутация: без проверки → POST, красный.
        for d in ["x".repeat(250), "x [awgm:other/x]".to_owned(), "a\nb".to_owned(), "a\u{1b}b".to_owned()] {
            match create_wg(&c, &d).await {
                Err(GuestError::Invalid(_)) => {}
                other => panic!("{d:?}: {other:?}"),
            }
        }
        assert!(c.f.requests().is_empty(), "{:?}", c.f.requests());
    }

    // Мутация: `snapshot(Duration::MAX)` вместо свежего списка → GET не вырос, красный.
    #[tokio::test]
    async fn guest_remove_checks_fresh_list_label() {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard2", json!({"description":"srv [awgm:hello/srv-1]"}));
        f.set_iface("Wireguard3", json!({"description":"x [awgm:other/x]"}));
        f.set_iface("Wireguard4", json!({"description":"plain"}));
        let c = chan_on(f).await;
        let rm = async |id: &str| c.r.ndms.remove_guest(&granted(), &hello(), id).await;
        let lists = || c.f.gets("/rci/show/interface");
        for (id, want) in [("Wireguard3", Err(GuestError::NotOwned)), ("Wireguard4", Err(GuestError::NotOwned)), ("Wireguard9", Ok(GuestRemoved::Absent))] {
            let before = lists();
            assert_eq!(rm(id).await, want, "{id}");
            assert_eq!(lists(), before + 1, "{id}: свежий список");
        }
        assert!(cmds(&c.f).is_empty(), "{:?}", cmds(&c.f));
        let before = lists();
        assert_eq!(rm("Wireguard2").await, Ok(GuestRemoved::Gone));
        assert_eq!(lists(), before + 1);
        assert_eq!(cmds(&c.f), vec![json!({"interface":{"Wireguard2":{"no":true}}})]);
    }

    fn aa() -> ModuleName {
        "aa".parse().unwrap()
    }

    // Q3. Метка другого модуля, туннеля и описание без метки — не наши. Мутации: сравнение по
    // началу строки `[awgm:aa` → снесён и `aab`; по карте вместо свежего списка → GET не вырос.
    #[tokio::test]
    async fn remove_labeled_only_own() {
        let f = FakeNdms::start(KN1810).await;
        for (id, d) in [("Wireguard1", "x [awgm:aa/s1]"), ("Wireguard2", "[awgm:aab/s1]"), ("Wireguard3", "[awgm:t-abcdef]"), ("Wireguard4", "[awgm:aa/s1] x")] {
            f.set_iface(id, json!({"description": d}));
        }
        let c = chan_on(f).await;
        let before = c.f.gets("/rci/show/interface");
        assert_eq!(c.r.ndms.remove_labeled(Some(&aa())).await, Ok(vec!["Wireguard1".to_owned()]));
        assert_eq!(cmds(&c.f), vec![forms::remove("Wireguard1")]);
        assert_eq!(c.f.gets("/rci/show/interface"), before + 1);
        assert_eq!(c.r.ndms.remove_labeled(Some(&"zz".parse().unwrap())).await, Ok(vec![]));
        assert_eq!(cmds(&c.f).len(), 1);
    }

    // Отказ по одному интерфейсу остальные не держит, но виден; отсутствующий — не отказ и не
    // «снят». Мутации: выход на первом отказе → `Wireguard3` не снесён; отказ проглочен → `Ok`;
    // `AlreadyAbsent` в ответе → два id — красный.
    #[tokio::test]
    async fn remove_labeled_rejection_does_not_stop_others() {
        let f = FakeNdms::start(KN1810).await;
        for id in ["Wireguard1", "Wireguard2", "Wireguard3"] {
            f.set_iface(id, json!({"description": "[awgm:aa/s1]"}));
        }
        f.rule(&forms::remove("Wireguard1").to_string(), Reply::Status("boom"));
        f.rule(&forms::remove("Wireguard2").to_string(), Reply::Status("unable to find interface"));
        let c = chan_on(f).await;
        let all = ["Wireguard1", "Wireguard2", "Wireguard3"].map(forms::remove);
        assert_eq!(c.r.ndms.remove_labeled(Some(&aa())).await, Err(vec![Unremoved { id: Some("Wireguard1".into()), why: GuestError::Rejected(vec![(0, "boom".into())]) }]));
        assert_eq!(cmds(&c.f), all);

        let f = FakeNdms::start(KN1810).await;
        for id in ["Wireguard2", "Wireguard3"] {
            f.set_iface(id, json!({"description": "[awgm:aa/s1]"}));
        }
        f.rule(&forms::remove("Wireguard2").to_string(), Reply::Status("unable to find interface"));
        let c = chan_on(f).await;
        assert_eq!(c.r.ndms.remove_labeled(Some(&aa())).await, Ok(vec!["Wireguard3".to_owned()]));
    }

    // Без имени — каждый с меткой модуля; туннель ядра и чужие целы, отказы — все и с именами.
    // Мутации: снимать всё с `[awgm:` → снесён туннель; возврат первого отказа → один — красный.
    #[tokio::test]
    async fn remove_labeled_any_module_keeps_tunnels_and_foreign() {
        let f = FakeNdms::start(KN1810).await;
        for (id, d) in [("Wireguard1", "x [awgm:aa/s1]"), ("Wireguard2", "[awgm:gone/s1]"), ("Wireguard3", "[awgm:t-abcdef]"), ("Wireguard4", "дом"), ("Wireguard5", "[awgm:bb/s]")] {
            f.set_iface(id, json!({"description": d}));
        }
        for id in ["Wireguard1", "Wireguard2"] {
            f.rule(&forms::remove(id).to_string(), Reply::Status("boom"));
        }
        let c = chan_on(f).await;
        let left = c.r.ndms.remove_labeled(None).await.unwrap_err();
        assert_eq!(left.iter().map(|u| u.id.as_deref()).collect::<Vec<_>>(), [Some("Wireguard1"), Some("Wireguard2")]);
        assert_eq!(cmds(&c.f), ["Wireguard1", "Wireguard2", "Wireguard5"].map(forms::remove));
    }

    // Создание, начатое модулем до остановки, доводится и без него, а метка ложится последней:
    // список читается после неё. Мутация: без `creation_flight` → список взят до метки, снесён
    // только `Wireguard1`, красный.
    #[tokio::test]
    async fn remove_labeled_waits_creation_in_flight() {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard1", json!({"description": "[awgm:aa/s1]"}));
        f.set_iface("Wireguard2", json!({"description": ""}));
        let c = chan_on(f).await;
        let flight = c.r.ndms.creation_flight().await;
        let module = aa();
        let mut rm = std::pin::pin!(c.r.ndms.remove_labeled(Some(&module)));
        tokio::select! {
            biased;
            r = &mut rm => panic!("{r:?}"),
            () = std::future::ready(()) => {}
        }
        // Очередь владельца списка одна: запрос `rm`, будь он отправлен, исполнен раньше этого.
        c.r.ndms.ifaces().confirm_all().await.unwrap();
        c.f.set_iface("Wireguard2", json!({"description": "[awgm:aa/s2]"}));
        drop(flight);
        assert_eq!(rm.await, Ok(vec!["Wireguard1".to_owned(), "Wireguard2".to_owned()]));
        assert_eq!(cmds(&c.f), ["Wireguard1", "Wireguard2"].map(forms::remove));
    }

    // В4. Мутация: чёрный список вместо белого → `show/a b` уходит, красный.
    #[tokio::test]
    async fn guest_read_rules() {
        let c = chan_foreign().await;
        const PEER: &str = r#"{"peer":[{"key":"x"}]}"#;
        c.f.get_rule("/rci/show/rc/interface/Wireguard2/wireguard/peer", Reply::Raw(PEER));
        c.f.get_rule("/rci/show/version", Reply::Raw(r#"{"release":"5.02"}"#));
        let read = async |p: &str| c.r.ndms.read_guest(&granted(), &hello(), p).await;
        for p in ["show/interface", "show/interface/", "Show/Interface/Wireguard2", "show/../x", "show/a b", "show/x?y=1", ""] {
            assert!(matches!(read(p).await, Err(GuestError::Invalid(_))), "{p:?}");
        }
        assert!(c.f.requests().is_empty(), "{:?}", c.f.requests());
        assert_eq!(read("show/rc/interface/Wireguard2/wireguard/peer").await.unwrap(), serde_json::from_str::<Value>(PEER).unwrap());
        assert_eq!(read("show/version").await.unwrap(), json!({"release":"5.02"}));
        let paths: Vec<String> = c.f.requests().into_iter().map(|r| format!("{} {}", r.method, r.path)).collect();
        let paths: Vec<&String> = paths.iter().filter(|p| !p.starts_with("GET /rci/show/interface")).collect();
        assert_eq!(paths, ["GET /rci/show/rc/interface/wireguard2/wireguard/peer", "GET /rci/show/version"]);
    }

    /// Канал: `Wireguard2` модуля `hello`, `Wireguard3` другого модуля, `Wireguard4` туннеля
    /// ядра, `Wireguard5` без метки.
    async fn chan_foreign() -> Chan {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard2", json!({"description":"srv [awgm:hello/srv-1]"}));
        f.set_iface("Wireguard3", json!({"description":"x [awgm:other/x]"}));
        f.set_iface("Wireguard4", json!({"description":"t [awgm:t-abc123]"}));
        f.set_iface("Wireguard5", json!({"description":"plain"}));
        chan_on(f).await
    }

    // Решение владельца 21.12: запись — только в свои интерфейсы. Мутация: без проверки
    // владельца → чужой POST ушёл, красный.
    #[tokio::test]
    async fn guest_write_own_only() {
        let c = chan_foreign().await;
        for id in ["Wireguard3", "Wireguard4", "Wireguard5"] {
            for cmds in [
                vec![json!({"interface":{id:{"up":true}}})],
                vec![json!({"interface":{"Wireguard2":{"up":true}}}), json!({"int":{id:{"down":true}}})],
                vec![json!({"parse":format!("interface {id} down")})],
            ] {
                assert_eq!(gw(&c, &cmds, &[]).await, Err(GuestError::NotOwned), "{cmds:?}");
            }
        }
        assert!(c.f.posts().is_empty(), "{:?}", c.f.posts());
        gw(&c, &[json!({"interface":{"Wireguard2":{"up":true}}})], &[]).await.unwrap();
        gw(&c, &[json!({"parse":"interface Wireguard2 down"})], &[]).await.unwrap();
        assert_eq!(c.f.posts().len(), 2, "{:?}", c.f.posts());
    }

    // Метка записана после списка (так пишет её `create_guest`): карта её не знает, отказ
    // проверяется свежим списком. Мутация: отказ по карте без списка → красный.
    #[tokio::test]
    async fn guest_own_only_refusal_by_fresh_list() {
        let c = chan_foreign().await;
        assert_eq!(gw(&c, &[json!({"interface":{"Wireguard5":{"up":true}}})], &[]).await, Err(GuestError::NotOwned));
        c.f.set_iface("Wireguard5", json!({"description":"plain [awgm:hello/p]"}));
        gw(&c, &[json!({"interface":{"Wireguard5":{"up":true}}})], &[]).await.unwrap();
        assert_eq!(c.r.ndms.read_guest(&granted(), &hello(), "show/rc/interface/Wireguard5").await.map(|_| ()), Ok(()));
    }

    // Решение владельца 21.12: конфигурация — только своих интерфейсов. Мутация: без
    // проверки владельца у чтения → чужая конфигурация прочитана, красный.
    #[tokio::test]
    async fn guest_read_rc_own_only() {
        let c = chan_foreign().await;
        c.f.get_rule("/rci/show/r", Reply::Raw("{}"));
        let read = async |p: &str| c.r.ndms.read_guest(&granted(), &hello(), p).await.map(|_| ());
        for p in ["show/rc/interface/Wireguard3", "show/running-config/interface/Wireguard4/x", "show/rc/int/Wireguard5", "interface/Wireguard3", "In/Wireguard4/ip", "interface/Wireguard2/interface/Wireguard3"] {
            assert_eq!(read(p).await, Err(GuestError::NotOwned), "{p}");
        }
        assert!(matches!(read("show/rc/interface/Wireguard9").await, Err(GuestError::Invalid(_))));
        for p in ["show/rc", "show/running-config", "show/rc/ip/route", "show/run", "interface", "int"] {
            assert!(matches!(read(p).await, Err(GuestError::Invalid(_))), "{p}");
        }
        let rc = || c.f.requests().into_iter().filter(|r| !r.path.starts_with("/rci/show/interface")).count();
        assert_eq!(rc(), 0);
        c.f.get_rule("/rci/interface/", Reply::Raw("{}"));
        assert_eq!(read("show/rc/interface/Wireguard2").await, Ok(()));
        assert_eq!(read("show/running-config/interface/Wireguard2/wireguard").await, Ok(()));
        assert_eq!(read("interface/Wireguard2").await, Ok(()));
        assert_eq!(rc(), 3);
    }

    // Мутация: `Http` → `Timeout` → красный.
    #[tokio::test]
    async fn guest_error_mapping() {
        let c = chan_wg2().await;
        c.f.rule("deny", Reply::Http { status: 403, detail: "0x2312" });
        c.f.rule("junk", Reply::Body("не json"));
        c.f.rule("flat", Reply::Body("{}"));
        match gw(&c, &[json!({"ip":{"deny":{}}})], &[]).await {
            Err(GuestError::Rejected(f)) => assert!(f.len() == 1 && f[0].0 == 0 && f[0].1.contains("403") && f[0].1.contains("0x2312"), "{f:?}"),
            other => panic!("{other:?}"),
        }
        assert!(matches!(gw(&c, &[json!({"ip":{"junk":{}}})], &[]).await, Err(GuestError::Internal(_))));
        assert!(matches!(gw(&c, &[json!({"ip":{"a":{}}}), json!({"ip":{"flat":{}}})], &[]).await, Err(GuestError::Internal(_))));
        let n = c.r.ndms.clone();
        let mut sd = Box::pin(c.r.shutdown());
        // Один опрос: приём закрыт (дальше остановка ждала бы сохранение — не нужно).
        tokio::select! {
            biased;
            _ = &mut sd => {}
            () = std::future::ready(()) => {}
        }
        assert_eq!(gw2(&n, &[json!({"ip":{"a":{}}})]).await, Err(GuestError::Unavailable("ядро останавливается".into())));
        // Нет соединения: порт занят сокетом без `listen` до конца теста — подключение
        // отвергается, а параллельный тест не займёт номер своим фейком (с отпущенным портом
        // так и было: ответ приходил от чужого `FakeNdms`).
        let hold = tokio::net::TcpSocket::new_v4().unwrap();
        hold.set_reuseaddr(false).unwrap();
        hold.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let dead = hold.local_addr().unwrap();
        let d = Dirs::new();
        let r = within(start(d.cfg(dead))).await.unwrap().0;
        let got = r.ndms.read_guest(&granted(), &hello(), "show/version").await;
        assert!(matches!(got, Err(GuestError::Unavailable(_))), "{dead}: {got:?}");
        drop(hold);
    }

    async fn gw2(n: &Ndms, cmds: &[Value]) -> Result<Vec<Value>, GuestError> {
        n.write_guest(&granted(), &hello(), cmds, &[]).await
    }

    // R001. Мутация: не ждать записей в полёте → сохранение раньше ответа на запись, красный.
    #[tokio::test(start_paused = true)]
    async fn shutdown_waits_inflight_write_before_flush() {
        const DELAY: Duration = Duration::from_secs(20);
        let c = chan().await;
        c.f.rule("slow", Reply::Delay(DELAY, Box::new(Reply::Ok)));
        let n = c.r.ndms.clone();
        let w = tokio::spawn(async move { n.write(&json!({"ip":{"slow":{}}}), tolerate_none).await });
        first_post(&c.f).await;
        let n = c.r.ndms.clone();
        let mut sd = Box::pin(c.r.shutdown());
        // Один опрос: приём закрыт, остановка ждёт запись в полёте.
        tokio::select! {
            biased;
            _ = &mut sd => panic!("остановка не дождалась записи"),
            () = std::future::ready(()) => {}
        }
        assert!(matches!(n.write(&json!({"ip":{"late":{}}}), tolerate_none).await, Err(WriteError::Closed)));
        // Без `within`: граница сохранения без шины (`SAVE_FALLBACK`) длиннее его потолка.
        sd.await.unwrap();
        w.await.unwrap().unwrap();
        let reqs = c.f.requests();
        let slow = reqs.iter().find(|r| r.body.to_string().contains("slow")).unwrap().at;
        let save = reqs.iter().find(|r| r.body == save_body()).expect("сохранения нет").at;
        assert!(save >= slow + DELAY, "сохранение до ответа на запись");
        assert!(!reqs.iter().any(|r| r.body.to_string().contains("late")));
    }

    // П6. Формы ответа: числа — KN-1810, 5.2 (24.12.2026); строки — живой роутер 20.08.2026
    // (`internal/ndms/query/http_proxy_test.go`). Мутации: порт по умолчанию вместо присланного;
    // выключенная политика как пороги прошивки; окно в секундах; ноль — годное число → красный.
    #[tokio::test]
    async fn http_config_parses_router_forms() {
        let c = chan().await;
        let cfg = |port, threshold, minutes: u64| HttpConfig { port, lockout: Lockout { threshold, window: Duration::from_secs(minutes * 60) } };
        const POLICY: &str = r#"{"security-level":{"public":true},"lockout-policy":{"enable":true,"threshold":5,"duration":15,"observation-window":3},"ssl":{"enable":false,"port":"443"},"proxy":{"awgm":{"upstream":{"port":"2222"}}}}"#;
        for (body, want) in [
            (POLICY, cfg(80, 5, 3)),
            (r#"{"port":"81","lockout-policy":{"threshold":"4","duration":"15","observation-window":"10"}}"#, cfg(81, 4, 10)),
            (r#"{"port":8080,"security-level":{"public":true}}"#, cfg(8080, 5, 3)),
            (r#"{"lockout-policy":{"enable":false,"threshold":7,"duration":15,"observation-window":9}}"#, cfg(80, u32::MAX, 3)),
            (r#"{"lockout-policy":{"enable":false}}"#, cfg(80, u32::MAX, 3)),
        ] {
            c.f.clear_rules();
            c.f.get_rule("/rci/show/rc/ip/http", Reply::Raw(body));
            assert_eq!(c.r.ndms.http_config().await.unwrap(), want, "{body}");
        }
        c.f.clear();
        c.r.ndms.http_config().await.unwrap();
        c.r.ndms.http_config().await.unwrap();
        assert_eq!(c.f.gets("/rci/show/rc/ip/http"), 2, "кэша нет");
        // Порог, который не разобрать, угадывать нельзя: ошибка вверх — бан всего веб-сервера роутера.
        for body in [
            "[]",
            r#"{"port":"много"}"#,
            r#"{"port":0}"#,
            r#"{"port":65536}"#,
            r#"{"lockout-policy":{"enable":true}}"#,
            r#"{"lockout-policy":{"enable":true,"threshold":"x","observation-window":3}}"#,
            r#"{"lockout-policy":{"enable":true,"threshold":5}}"#,
            r#"{"lockout-policy":{"enable":true,"threshold":0,"observation-window":3}}"#,
            r#"{"lockout-policy":{"threshold":"5","observation-window":"0"}}"#,
        ] {
            c.f.clear_rules();
            c.f.get_rule("/rci/show/rc/ip/http", Reply::Raw(body));
            assert!(matches!(c.r.ndms.http_config().await, Err(RciError::Body { .. })), "{body}");
        }
        c.f.clear_rules();
        c.f.get_rule("/rci/show/rc/ip/http", Reply::Transport);
        assert!(matches!(c.r.ndms.http_config().await, Err(RciError::Lost { .. })));
    }

    // П6. Адреса в карте нет — спрашивает список, пока не найдёт. Мутации: без списка → `None` навсегда;
    // неразобранный адрес — `None` → красный.
    #[tokio::test]
    async fn lan_address_is_bridge0() {
        let c = chan().await;
        let addr = async || c.r.ndms.lan_address().await;
        assert_eq!(addr().await.unwrap(), None, "адреса в фикстуре нет");
        c.f.rule("", Reply::FailList);
        assert!(addr().await.is_err());
        c.f.clear_rules();
        c.f.drop_iface("Bridge0");
        assert_eq!(addr().await.unwrap(), None);
        c.f.set_iface("Bridge0", json!({"address": "10.0.0.1/24"}));
        assert!(matches!(addr().await, Err(RciError::Body { msg, .. }) if msg.contains("10.0.0.1/24")));
        c.f.set_iface("Bridge0", json!({"address": "127.0.0.2"}));
        c.f.set_iface("Bridge1", json!({"address": "127.0.0.3"}));
        assert_eq!(addr().await.unwrap(), Some(Ipv4Addr::new(127, 0, 0, 2)));
    }

    // Адрес есть в карте — списка нет, даже под `ListHold` и при «грязной» карте; смену адреса несёт хук.
    // Мутации: `confirm`; `snapshot` вместо карты как есть → вход ждёт удержания, красный.
    #[tokio::test]
    async fn lan_address_follows_hooks_without_lists() {
        let c = chan().await;
        c.f.set_iface("Bridge0", json!({"address": "127.0.0.2"}));
        let ifaces = c.r.ndms.ifaces();
        ifaces.confirm("Bridge0").await.unwrap();
        ifaces.mark_dirty();
        let _hold = ifaces.hold_lists().await;
        c.f.clear();
        for ip in [[127, 0, 0, 2], [127, 0, 0, 3]].map(Ipv4Addr::from) {
            let hook = |address: String| Hook { kind: HookKind::IfIpChanged, id: "Bridge0".into(), system_name: "br0".into(), layer: String::new(), level: String::new(), address };
            ifaces.apply(hook(ip.to_string()));
            // Без адреса — прежний: мост его потерял или ещё не получил.
            ifaces.apply(hook(String::new()));
            assert_eq!(within(c.r.ndms.lan_address()).await.unwrap(), Some(ip));
        }
        assert!(c.f.requests().is_empty(), "{:?}", c.f.requests());
    }
}
