mod adopt;
mod writes;
mod startup;
mod creation;
mod guest_write;
mod guest_remove;
mod unread;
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

const KN1810: &str = include_str!("../testdata/show_interface_kn1810.json");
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

/// `core.json` без единой записи.
fn empty() -> StoreHandle<CoreData> {
    crate::store::in_memory(CoreData::default())
}

async fn started(f: &Fake, d: &Dirs) -> Running {
    let r = within(start(d.cfg(f.addr), empty())).await.unwrap().0;
    assert_eq!(f.gets(), 1, "первый список");
    r
}

// --- `serve_with` (main.rs): проводка старт → сигнал → дренаж → сохранение → код выхода.
// Здесь, а не в main.rs: нужен фейк ndm этого модуля, а предок (`crate`) виден потомку.
// Сохранение несохранённого на остановке держит rci_shutdown_flushes_pending_save_then_removes_spool;
// туннелей в `test_env` нет — `serve_with` здесь записей не даёт.

// --- P3, задача 5: хуки наружу, создание и снос записи (FakeNdms + Spool).

use crate::testutil::{FakeNdms, Reply, Spool, hookcap, ndms_cfg};

struct Chan {
    f: FakeNdms,
    sp: Spool,
    _d: TmpDir,
    r: Running,
    hooks: mpsc::Receiver<Hook>,
}

/// Канал на фейке; запросы старта (первый список, резолвер) забыты.
async fn chan_on(f: FakeNdms) -> Chan {
    chan_with(f, empty()).await
}

async fn chan_with(f: FakeNdms, store: StoreHandle<CoreData>) -> Chan {
    let sp = Spool::new();
    let d = TmpDir::new("facade5");
    std::fs::create_dir(d.join("sysfs")).unwrap();
    let cfg = NdmsConfig { uptime: up, ..ndms_cfg(&f, &d, &sp) };
    let (r, hooks) = within(start(cfg, store)).await.unwrap();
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
