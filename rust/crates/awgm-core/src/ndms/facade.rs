//! Фасад записи и запуск канала к NDMS (rci B2, B13; ADR-0012). Запись в NDMS у ядра —
//! только `Ndms::write`/`write_batch`: каждая заказывает сохранение и метит карту «грязной».

mod create;
mod guest_ops;
mod router_reads;
mod startup;

use guest_ops::*;
#[cfg(test)]
use router_reads::*;
#[cfg(test)]
use startup::*;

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

pub(crate) use guest_ops::{guest_rci, guest_write};
pub use router_reads::Lockout;
pub use startup::{NdmsConfig, connect, start};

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
    pub(super) fn changed(&self) -> Result<Changed<'_>, WriteError> {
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
}

/// Интерфейс, который не снят; `id` нет — не прочитан сам список.
#[derive(Debug, PartialEq)]
pub(crate) struct Unremoved {
    pub id: Option<String>,
    pub why: GuestError,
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
pub(super) struct Changed<'a>(&'a Ndms);

impl Drop for Changed<'_> {
    fn drop(&mut self) {
        // Заказ — до снятия учёта: остановка, дождавшаяся нуля, увидит его во `flush`.
        self.0.saver.request();
        self.0.inflight.send_modify(|s| s.n -= 1);
    }
}

#[cfg(test)]
mod tests {
    mod writes;
    mod startup;
    mod creation;
    mod guest_write;
    mod guest_remove;
    use creation::*;
    use guest_remove::*;
    use super::*;
    use crate::listen::First;
    use crate::ndms::bus::tests::{listen, send_saved};
    use crate::ndms::hooks::{SCRIPT_NAME, SPOOL_FILE};
    use crate::ndms::save::SaveStatus;
    use crate::testutil::prod_sources;
    use crate::ndms::transport::tests::{read_req, resp};
    use crate::ndms::transport::RciError;
    use crate::ndms::write::tolerate_none;
    use crate::testutil::TmpDir;
    use awgm_devkit::soon as within;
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
        pub(super) fn set(&self, m: Mode) {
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

    pub(super) fn up() -> Option<f64> {
        Some(100.0)
    }

    fn scripts(ndm: &Path) -> usize {
        HOOK_DIRS.iter().filter(|d| ndm.join(d).join(SCRIPT_NAME).exists()).count()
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

    // --- `serve_with` (main.rs): проводка старт → сигнал → дренаж → сохранение → код выхода.
    // Здесь, а не в main.rs: нужен фейк ndm этого модуля, а предок (`crate`) виден потомку.
    // Сохранение несохранённого на остановке держит rci_shutdown_flushes_pending_save_then_removes_spool;
    // туннелей в `test_env` нет — `serve_with` здесь записей не даёт.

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
}
