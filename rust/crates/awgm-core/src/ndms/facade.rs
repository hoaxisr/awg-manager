//! Фасад записи и запуск канала к NDMS (rci B2, B13; ADR-0012). Запись в NDMS у ядра —
//! только `Ndms::write`/`write_batch`: каждая заказывает сохранение и метит карту «грязной».

use serde_json::Value;
use std::io;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;
use tokio::sync::Notify;

use super::bus;
use super::hooks::{self, SpoolReader};
use super::ifaces::{self, Ifaces};
use super::save::{self, SaveError, Saver};
use super::transport::{self, Rci, RciConfig};
use super::write::{Tolerate, WriteError, post_batch_checked, post_checked};

/// Граница ожидания сохранения при остановке. `flush` ждёт живые удержания сноса без
/// предела (RemovalHold, задача 7): забытое удержание не должно вешать остановку навсегда.
/// 60 с покрывают паузу после сноса (5 с) и полёт до потолка события (30 с) с запасом на
/// медленный ответ POST; дольше — NDMS не отвечает, и сохранение всё равно не состоится.
pub const SHUTDOWN_FLUSH_BOUND: Duration = Duration::from_secs(60);

#[derive(Clone)]
pub struct Ndms {
    rci: Rci,
    ifaces: Ifaces,
    saver: Saver,
}

#[cfg_attr(not(test), expect(dead_code, reason = "API записи для P3 (туннели); в serve ещё не вызывается"))]
impl Ndms {
    pub fn ifaces(&self) -> &Ifaces {
        &self.ifaces
    }

    pub fn saver(&self) -> &Saver {
        &self.saver
    }

    /// Единственный путь записи в NDMS для ядра (`post_checked` вне `ndms/` — только CLI).
    pub async fn write(&self, body: &Value, tolerate: Tolerate) -> Result<Value, WriteError> {
        let _changed = Changed(self);
        warn_rejected(post_checked(&self.rci, body, tolerate).await)
    }

    pub async fn write_batch(&self, cmds: &[Value], tolerate: Tolerate) -> Result<Vec<Value>, WriteError> {
        let _changed = Changed(self);
        warn_rejected(post_batch_checked(&self.rci, cmds, tolerate).await)
    }
}

/// Отказ NDMS (нетерпимый `status: error`) — одна W-строка с текстом NDMS (решение владельца
/// 20.12): вызывающий может ошибку проглотить, а журнал роутера её уже записал. Терпимые
/// отказы до сюда не доходят (`Ok`), сбой транспорта — не отказ NDMS.
fn warn_rejected<T>(r: Result<T, WriteError>) -> Result<T, WriteError> {
    if let Err(e @ (WriteError::Status { .. } | WriteError::Batch { .. })) = &r {
        crate::log::warn(format_args!("запись отклонена: {e}"));
    }
    r
}

/// Заказ сохранения и «грязно» на любом исходе записи (rci B2, F1018): отказ NDMS,
/// таймаут и обрыв (`Lost`) не значат «не применено». Через `Drop`, чтобы покрыть и
/// отменённый вызов: брошенный future мог уже отправить POST. Цена: запись, отменённая
/// до отправки, тоже заказывает сохранение — одна запись флеша без изменений.
struct Changed<'a>(&'a Ndms);

impl Drop for Changed<'_> {
    fn drop(&mut self) {
        self.0.saver.request();
        self.0.ifaces.mark_dirty();
    }
}

pub struct NdmsConfig {
    pub rci: RciConfig,
    pub bus_socket: PathBuf,
    pub spool_dir: PathBuf,
    pub ndm_dir: PathBuf,
    pub sysfs: PathBuf,
    pub uptime: fn() -> Option<f64>,
}

impl NdmsConfig {
    pub fn router() -> Self {
        Self {
            rci: RciConfig::router(),
            bus_socket: PathBuf::from(bus::BUS_SOCKET),
            spool_dir: PathBuf::from(hooks::SPOOL_DIR),
            ndm_dir: PathBuf::from(hooks::NDM_DIR),
            sysfs: PathBuf::from("/sys/class/net"),
            uptime: save::read_uptime,
        }
    }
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

/// Порядок (rci B13): читатель spool → насос хуков в карту → первый полный список →
/// скрипты хуков. Читатель до списка: событие между списком и чтением не теряется;
/// скрипты после: до каталога spool они пишут в никуда.
pub async fn start(cfg: NdmsConfig) -> Result<Running, StartError> {
    let rci = transport::spawn(cfg.rci);
    let bus = bus::spawn(cfg.bus_socket);
    let saver = save::spawn(rci.clone(), bus.clone(), cfg.uptime);
    let ifaces = ifaces::spawn(rci.clone(), cfg.sysfs);
    // Каталог и файл spool — tmpfs, не флеш: синхронно.
    let (reader, mut rx) = hooks::spawn_reader(cfg.spool_dir.clone()).map_err(StartError::Spool)?;
    let pump = ifaces.clone();
    let reader_end = Arc::new(Notify::new());
    let pump_end = reader_end.clone();
    // Насос кончается вместе с читателем: тот при остановке или своём конце закрывает канал.
    tokio::spawn(async move {
        while let Some(h) = rx.recv().await {
            pump.apply(h);
        }
        // notify_one хранит разрешение: ждущий, пришедший позже, его получит.
        pump_end.notify_one();
    });
    // Р6: ndm мог ещё грузиться — карта остаётся «грязной», следующий snapshot спросит снова.
    if let Err(e) = ifaces.snapshot(Duration::ZERO).await {
        crate::log::warn(format_args!("ndms: первый список интерфейсов: {e}"));
    }
    let spool_file = cfg.spool_dir.join(hooks::SPOOL_FILE);
    let ndm_dir = cfg.ndm_dir;
    // Скрипты лежат на флеше: запись — не на потоке рантайма.
    let installed = tokio::task::spawn_blocking(move || hooks::install(&ndm_dir, &spool_file))
        .await
        .unwrap_or_else(|e| Err(io::Error::other(e)));
    if let Err(e) = installed {
        // Р6: без скриптов карта молча устаревает — канал не стартует.
        reader.stop().await;
        return Err(StartError::Hooks(e));
    }
    Ok(Running { ndms: Ndms { rci, ifaces, saver }, reader, reader_end })
}

impl Running {
    /// Читатель spool кончился без `shutdown` (каталог снесли, отказ inotify): без хуков карта
    /// молча устаревает (Р6) — `serve` останавливается по этой причине. Один ждущий.
    pub fn reader_end(&self) -> impl Future<Output = ()> + Send + 'static {
        let end = self.reader_end.clone();
        async move { end.notified().await }
    }

    /// Сохранение несохранённого (с границей `SHUTDOWN_FLUSH_BOUND`), затем остановка
    /// читателя — каталог spool снят. Читатель останавливается и при сбое сохранения.
    pub async fn shutdown(self) -> Result<(), SaveError> {
        let r = match tokio::time::timeout(SHUTDOWN_FLUSH_BOUND, self.ndms.saver.flush()).await {
            Ok(r) => r,
            Err(_) => {
                // Печатается здесь и только здесь: `serve` сообщает лишь итог для кода выхода.
                let e = SaveError(format!("остановка: сохранение не закончилось за {SHUTDOWN_FLUSH_BOUND:?}"));
                crate::log::error(&e);
                Err(e)
            }
        };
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
    use crate::ndms::token::tests::prod_sources;
    use crate::ndms::transport::tests::{read_req, resp};
    use crate::ndms::transport::RciError;
    use crate::ndms::write::tolerate_none;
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
    const HOOK_DIRS: [&str; 4] = ["ifcreated.d", "ifdestroyed.d", "iflayerchanged.d", "ifipchanged.d"];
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
        fn ndm(&self) -> PathBuf {
            self.d.join("ndm")
        }
        fn cfg(&self, addr: SocketAddr) -> NdmsConfig {
            NdmsConfig {
                rci: RciConfig { addr, timeout: Duration::from_millis(300), ..RciConfig::router() },
                bus_socket: self.d.join("no-bus.sock"),
                spool_dir: self.spool(),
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

    /// «Грязно»: следующий `snapshot(MAX)` делает ещё один GET.
    async fn dirty(n: &Ndms, f: &Fake) {
        let before = f.gets();
        within(n.ifaces().snapshot(Duration::MAX)).await.unwrap();
        assert_eq!(f.gets(), before + 1, "snapshot после записи не спросил список");
    }

    async fn started(f: &Fake, d: &Dirs) -> Running {
        let r = within(start(d.cfg(f.addr))).await.unwrap();
        assert_eq!(f.gets(), 1, "первый список");
        r
    }

    #[tokio::test]
    async fn rci_b2_write_success_requests_save_and_dirty() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        // Карта чистая и свежая: без записи snapshot списка не спрашивает.
        within(r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
        assert_eq!(f.gets(), 1);
        assert_eq!(*r.ndms.saver().status().borrow(), SaveStatus::Idle);
        r.ndms.write(&json!({"interface":{"OpkgTun14":{}}}), tolerate_none).await.unwrap();
        pending(&r.ndms).await;
        dirty(&r.ndms, &f).await;
    }

    // Мутация: заказ только на Ok → Pending не наступает, красный.
    #[tokio::test]
    async fn rci_b2_write_status_error_requests_save_and_dirty() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        f.set(Mode::StatusError);
        match r.ndms.write(&json!({"interface":{}}), tolerate_none).await {
            Err(WriteError::Status { failures, .. }) => assert_eq!(failures, vec!["boom"]),
            other => panic!("{other:?}"),
        }
        pending(&r.ndms).await;
        dirty(&r.ndms, &f).await;
    }

    // Мутация: заказ только при ответе (`?` до заказа) → красный.
    #[tokio::test]
    async fn rci_b2_write_transport_timeout_requests_save_and_dirty() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        f.set(Mode::Silent);
        match r.ndms.write(&json!({"interface":{}}), tolerate_none).await {
            Err(WriteError::Transport(RciError::Timeout { .. })) => {}
            other => panic!("{other:?}"),
        }
        pending(&r.ndms).await;
        f.set(Mode::Ok);
        dirty(&r.ndms, &f).await;
    }

    #[tokio::test]
    async fn rci_b2_write_lost_requests_save_and_dirty() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        f.set(Mode::HangUp);
        match r.ndms.write(&json!({"interface":{}}), tolerate_none).await {
            Err(WriteError::Transport(RciError::Lost { .. })) => {}
            other => panic!("{other:?}"),
        }
        pending(&r.ndms).await;
        dirty(&r.ndms, &f).await;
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
        dirty(&r.ndms, &f).await;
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

    // Отменённая запись могла уйти в NDMS: заказ и «грязно» — и на отмене.
    #[tokio::test]
    async fn rci_b2_cancelled_write_requests_save_and_dirty() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        f.set(Mode::Silent);
        let body = json!({"interface":{}});
        let w = r.ndms.write(&body, tolerate_none);
        assert!(tokio::time::timeout(Duration::from_millis(50), w).await.is_err());
        pending(&r.ndms).await;
        f.set(Mode::Ok);
        dirty(&r.ndms, &f).await;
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
        assert_eq!(scripts(&d.ndm()), 4);
    }

    #[tokio::test]
    async fn rci_b13_hook_reaches_iface_map() {
        let (f, d) = (fake().await, Dirs::new());
        let r = started(&f, &d).await;
        let m = within(r.ndms.ifaces().snapshot(Duration::MAX)).await.unwrap();
        assert_eq!(m["OpkgTun10"].conf, "");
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
        assert_eq!(scripts(&d.ndm()), 4);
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
        let r = within(start(cfg)).await.unwrap();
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
        let r = within(start(cfg)).await.unwrap();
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
        let (reader, _hooks) = hooks::spawn_reader(d.spool()).unwrap();
        let r = Running { ndms: Ndms { rci, ifaces, saver }, reader, reader_end: Arc::default() };
        let _hold = r.ndms.saver().hold_for_removal().await;
        let t = tokio::time::Instant::now();
        let e = tokio::time::timeout(SHUTDOWN_FLUSH_BOUND * 2, r.shutdown()).await.expect("остановка зависла");
        assert!(e.is_err());
        assert_eq!(t.elapsed(), SHUTDOWN_FLUSH_BOUND);
        assert!(!d.spool().exists());
    }

    // --- `serve_with` (main.rs): проводка старт → сигнал → дренаж → сохранение → код выхода.
    // Здесь, а не в main.rs: нужен фейк ndm этого модуля, а предок (`crate`) виден потомку.
    // Сохранение несохранённого на остановке держит rci_shutdown_flushes_pending_save_then_removes_spool:
    // записи через `serve` в P2 нет, и `serve_with` её не даёт.

    async fn http_listener() -> TcpListener {
        TcpListener::bind("127.0.0.1:0").await.unwrap()
    }

    /// GET /api/health по сырому TCP: статусная строка ответа.
    async fn health(addr: SocketAddr) -> String {
        use tokio::io::AsyncReadExt;
        let mut s = tokio::net::TcpStream::connect(addr).await.unwrap();
        s.write_all(b"GET /api/health HTTP/1.1\r\nHost: x\r\nConnection: close\r\n\r\n").await.unwrap();
        let mut out = Vec::new();
        s.read_to_end(&mut out).await.unwrap();
        String::from_utf8_lossy(&out).lines().next().unwrap_or_default().to_owned()
    }

    // Мутация: `stop` не доходит до остановки HTTP → `within` не дожидается, красный.
    #[tokio::test]
    async fn serve_stop_signal_stops_cleanly() {
        let (f, d) = (fake().await, Dirs::new());
        let l = http_listener().await;
        let addr = l.local_addr().unwrap();
        let (stop_tx, stop_rx) = oneshot::channel::<()>();
        let task = tokio::spawn(crate::serve_with(l, d.cfg(f.addr), async move {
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
        let task = tokio::spawn(crate::serve_with(http_listener().await, d.cfg(f.addr), std::future::pending()));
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
        let r = within(crate::serve_with(http_listener().await, cfg, async move {
            let _ = stop_rx.await;
        }))
        .await;
        assert_eq!(r, Ok(()));
        assert!(!d.spool().exists(), "spool не снят");
    }

    /// Журнал ядра — только через `log` (уровень в начале строки, P4 подменит приёмник в одном
    /// месте); `eprintln!` — в самом `log.rs` и один раз в `main.rs`, итог выхода.
    // Мутация: `eprintln!` вместо `log::warn` в любом прод-файле → красный.
    #[test]
    fn log_eprintln_only_in_log_and_main_exit() {
        let mut found = Vec::new();
        for (rel, code) in prod_sources() {
            let n = code.matches("eprintln!").count();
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
}
