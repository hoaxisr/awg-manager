//! Интеграционные тесты бинаря `awgm-mod-telegram`: жизненный цикл по `MODULES.md §4`,
//! манифест, реальные настройки/пользователи/лимиты через библиотеку и `awgm-store`,
//! события ядра и безопасный loopback TProxy без сети хоста и iptables.

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use awgm_devkit::TmpDir;
use awgm_proto::manifest::{Capability, Manifest, Section, ShellSection, stamp};
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::{CONTRACT, HEADER_CORE_VERSION, VERSION};
use awgm_proto::{env as ev, exit};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::header::HeaderMap;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;

use awgm_mod_telegram::api::API_PREFIX;
use awgm_mod_telegram::module;
use awgm_mod_telegram::service::{
    SystemUpstreamHealthProber, UpstreamHealthProber, WanFirewallController,
};
use awgm_mod_telegram::wan_firewall::{
    DirectWanFirewallState, WanFirewallError, WanFirewallSyncOutcome,
};

const DATA_PATH: &str = "/api/m/telegram/config";
const STATUS_PATH: &str = "/api/m/telegram/status";
const STATE_PATH: &str = "/api/m/telegram/state";
const LIMITS_PATH: &str = "/api/m/telegram/limits";
const ACTION_PATH: &str = "/api/m/telegram/action";
const REVEAL_PATH: &str = "/api/m/telegram/reveal";
const RESET_PATH: &str = "/api/m/telegram/reset";

struct H {
    d: TmpDir,
    fake: FakeCore,
    env: HashMap<&'static str, String>,
}

struct Running {
    task: JoinHandle<u8>,
    stop: oneshot::Sender<()>,
}

impl Running {
    async fn stop(self) -> u8 {
        self.stop.send(()).unwrap();
        self.task.await.unwrap()
    }
}

struct Resp {
    status: u16,
    headers: HeaderMap,
    body: Value,
}

impl H {
    async fn new(name: &str) -> H {
        let d = TmpDir::new(name);
        std::fs::create_dir_all(d.join("data")).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        let p = |s: &str| d.join(s).to_string_lossy().into_owned();
        let env = HashMap::from([
            (ev::CORE_SOCK, p("c.sock")),
            (ev::MODULE_SOCK, p("m.sock")),
            (ev::MODULE_DIR, p("mod")),
            (ev::DATA_FILE, p("data/telegram.json")),
            (ev::RUN_DIR, p("run")),
            (ev::CORE_VERSION, VERSION.to_owned()),
        ]);
        H { d, fake, env }
    }

    fn data(&self) -> PathBuf {
        self.d.join("data/telegram.json")
    }

    fn run_dir(&self) -> PathBuf {
        self.d.join("run")
    }

    fn sock(&self) -> PathBuf {
        self.d.join("m.sock")
    }

    /// Ставит тестовый --ready-fd харнесс в `<mod>/bin/awgm-mtproto` (только для офлайн-тестов).
    /// Проверяет права 0600 файла конфига, открывает реальные TCP-слушатели и `mtproto-stats.sock`,
    /// сигнализирует готовность одним байтом `'1'` в `--ready-fd` и чисто выходит по `SIGTERM`.
    fn stage_mtproto(&self) {
        let bin_dir = self.d.join("mod/bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let staged = bin_dir.join("awgm-mtproto");
        let script = r#"#!/usr/bin/python3
import ipaddress, json, os, select, signal, socket, stat, sys

cfg_path = None
ready_fd = None
stats_sock = None
i = 1
while i < len(sys.argv):
    a = sys.argv[i]
    if a == "--config" and i + 1 < len(sys.argv):
        cfg_path = sys.argv[i + 1]; i += 2
    elif a == "--ready-fd" and i + 1 < len(sys.argv):
        ready_fd = int(sys.argv[i + 1]); i += 2
    elif a == "--stats-sock" and i + 1 < len(sys.argv):
        stats_sock = sys.argv[i + 1]; i += 2
    else:
        i += 1

def fail(code, rc=1):
    sys.stderr.write(f"error={code}\n")
    sys.stderr.flush()
    if ready_fd is not None:
        try: os.close(ready_fd)
        except OSError: pass
    sys.exit(rc)

if not cfg_path or ready_fd is None:
    fail("invalid_config", 2)

try:
    st = os.lstat(cfg_path)
    if not stat.S_ISREG(st.st_mode) or stat.S_IMODE(st.st_mode) != 0o600 or st.st_size > 262144:
        fail("invalid_config", 2)
    with open(cfg_path, "r", encoding="utf-8") as f:
        spec = json.load(f)
except Exception:
    fail("invalid_config", 2)

if not isinstance(spec, dict) or not spec.get("users"):
    fail("no_active_secret", 2)

direct = spec.get("directListen")
raw = spec.get("rawListen")
if not direct and not raw:
    fail("invalid_config", 2)

def parse_addr(s):
    if s.startswith("["):
        h, p = s[1:].split("]:", 1)
        return h, int(p), socket.AF_INET6
    h, p = s.rsplit(":", 1)
    return h, int(p), socket.AF_INET

socks = []
def bind_tcp(addr_str, err_code, require_loopback=False):
    h, p, fam = parse_addr(addr_str)
    if require_loopback and not ipaddress.ip_address(h).is_loopback:
        fail("invalid_listen", 2)
    s = socket.socket(fam, socket.SOCK_STREAM)
    s.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    try:
        s.bind((h, p))
        s.listen(16)
        s.setblocking(False)
    except OSError:
        s.close()
        fail(err_code, 1)
    socks.append(s)
    return s

if direct:
    bind_tcp(direct, "bind_direct_failed", require_loopback=False)
if raw:
    bind_tcp(raw, "bind_raw_failed", require_loopback=True)

unix_sock = None
if stats_sock:
    try:
        if os.path.exists(stats_sock):
            os.unlink(stats_sock)
        unix_sock = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
        unix_sock.bind(stats_sock)
        os.chmod(stats_sock, 0o600)
        unix_sock.listen(8)
        unix_sock.setblocking(False)
        socks.append(unix_sock)
    except OSError:
        fail("start_failed", 1)

stop_r, stop_w = os.pipe()
os.set_blocking(stop_r, False)
os.set_blocking(stop_w, False)
def on_term(_signum, _frame):
    try: os.write(stop_w, b"x")
    except OSError: pass
signal.signal(signal.SIGTERM, on_term)
signal.signal(signal.SIGINT, on_term)

os.write(ready_fd, b"1")
os.close(ready_fd)

stats_line = (json.dumps({"connectedCount": 0, "direct": direct, "raw": raw}) + "\n").encode("utf-8")
try:
    while True:
        rlist, _, _ = select.select(socks + [stop_r], [], [])
        if stop_r in rlist:
            break
        for s in rlist:
            try:
                conn, _ = s.accept()
            except OSError:
                continue
            if s is unix_sock:
                try: conn.sendall(stats_line)
                except OSError: pass
            conn.close()
finally:
    for s in socks:
        try: s.shutdown(socket.SHUT_RDWR)
        except OSError: pass
        try: s.close()
        except OSError: pass
    if stats_sock:
        try: os.unlink(stats_sock)
        except OSError: pass
    try: os.close(stop_r); os.close(stop_w)
    except OSError: pass
sys.exit(0)
"#;
        std::fs::write(&staged, script).unwrap();
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn spawn(&self) -> Running {
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(module::run(
            move |key| env.get(key).cloned(),
            async move {
                let _ = rx.await;
            },
        ));
        Running { task, stop }
    }

    fn spawn_with_deps(
        &self,
        wan: Arc<dyn WanFirewallController>,
        prober: Arc<dyn UpstreamHealthProber>,
    ) -> Running {
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(module::run_with_deps(
            move |key| env.get(key).cloned(),
            async move {
                let _ = rx.await;
            },
            wan,
            prober,
        ));
        Running { task, stop }
    }

    async fn started_with_deps(
        &self,
        wan: Arc<dyn WanFirewallController>,
        prober: Arc<dyn UpstreamHealthProber>,
    ) -> Running {
        let mut ready = self.hits("POST", "/ready");
        let mut running = self.spawn_with_deps(wan, prober);
        tokio::select! {
            _ = ready.recv() => {}
            code = &mut running.task => panic!("модуль вышел до ready: {code:?}"),
        }
        for _ in 0..500 {
            if self.call("GET", STATUS_PATH, Some(VERSION), "").await.status == 200 {
                break;
            }
            tokio::task::yield_now().await;
        }
        running
    }

    async fn started(&self) -> Running {
        let mut ready = self.hits("POST", "/ready");
        let mut running = self.spawn();
        tokio::select! {
            _ = ready.recv() => {}
            code = &mut running.task => panic!("модуль вышел до ready: {code:?}"),
        }
        // Ответ `POST /ready` обрабатывается задачей жизненного цикла: дожидаемся,
        // пока модуль выставит готовность (без таймеров, чередованием задач).
        for _ in 0..500 {
            if self.call("GET", STATUS_PATH, Some(VERSION), "").await.status == 200 {
                break;
            }
            tokio::task::yield_now().await;
        }
        running
    }

    fn hits(&self, method: &str, path: &str) -> mpsc::UnboundedReceiver<Recorded> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.fake.on(method, path, move |record| {
            let _ = tx.send(record.clone());
        });
        rx
    }

    async fn call(&self, method: &str, path: &str, version: Option<&str>, body: &str) -> Resp {
        let stream = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
            .await
            .unwrap();
        tokio::spawn(conn);
        let mut req = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost");
        if let Some(v) = version {
            req = req.header(HEADER_CORE_VERSION, v);
        }
        let resp = tx
            .send_request(req.body(Full::new(Bytes::from(body.to_owned()))).unwrap())
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let headers = resp.headers().clone();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes();
        let body = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        Resp {
            status,
            headers,
            body,
        }
    }

    async fn get(&self, path: &str) -> Resp {
        self.call("GET", path, Some(VERSION), "").await
    }

    async fn post(&self, path: &str, body: Value) -> Resp {
        self.call("POST", path, Some(VERSION), &body.to_string())
            .await
    }

    async fn put_config(&self, body: Value) -> Resp {
        self.call("PUT", DATA_PATH, Some(VERSION), &body.to_string())
            .await
    }
}

static ALLOCATED_PORTS: OnceLock<StdMutex<HashSet<u16>>> = OnceLock::new();

fn free_port() -> u16 {
    distinct_free_ports(1)[0]
}

fn web_config_with_raw(web_port: u16, admin_port: u16, raw_port: u16) -> Value {
    json!({
        "enabled": true,
        "scenario": "cdn_http",
        "publicHostname": "proxy.example.com",
        "backend": format!("127.0.0.1:{raw_port}"),
        "endpoints": [{
            "id": "primary",
            "hostname": "proxy.example.com",
            "listenPort": web_port,
            "adminPort": admin_port,
            "preset": "static_ip",
            "isCdn": false,
            "enabled": true,
            "externalBackend": false
        }]
    })
}

fn distinct_free_ports(count: usize) -> Vec<u16> {
    let mut used = ALLOCATED_PORTS
        .get_or_init(|| StdMutex::new(HashSet::new()))
        .lock()
        .unwrap();
    let mut held = Vec::with_capacity(count);
    let mut out = Vec::with_capacity(count);
    while out.len() < count {
        let listener = TcpListener::bind("0.0.0.0:0").unwrap();
        let p = listener.local_addr().unwrap().port();
        if ![2398, 8084, 8085, 8086, 8443].contains(&p) && used.insert(p) {
            out.push(p);
            held.push(listener);
        }
    }
    drop(held);
    out
}

#[derive(Default)]
struct FakeWanState {
    calls: Vec<Option<u16>>,
    fail_open: bool,
    opened_port: Option<u16>,
}

struct FakeWanController {
    state: StdMutex<FakeWanState>,
    notify: Notify,
}

impl FakeWanController {
    fn new(fail_open: bool) -> Arc<Self> {
        Arc::new(Self {
            state: StdMutex::new(FakeWanState {
                calls: Vec::new(),
                fail_open,
                opened_port: None,
            }),
            notify: Notify::new(),
        })
    }

    fn set_fail_open(&self, fail: bool) {
        self.state.lock().unwrap().fail_open = fail;
    }

    fn calls(&self) -> Vec<Option<u16>> {
        self.state.lock().unwrap().calls.clone()
    }
}

impl WanFirewallController for FakeWanController {
    fn sync_direct_wan(
        &self,
        desired_port: Option<u16>,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        let res = {
            let mut st = self.state.lock().unwrap();
            st.calls.push(desired_port);
            match desired_port {
                Some(port) => {
                    if st.fail_open {
                        Err(WanFirewallError::NoPublicChain)
                    } else {
                        st.opened_port = Some(port);
                        Ok(WanFirewallSyncOutcome::Opened { port })
                    }
                }
                None => {
                    st.opened_port = None;
                    Ok(WanFirewallSyncOutcome::Closed)
                }
            }
        };
        self.notify.notify_waiters();
        res
    }

    fn inspect(&self, port: u16) -> Result<DirectWanFirewallState, WanFirewallError> {
        let st = self.state.lock().unwrap();
        Ok(if st.opened_port == Some(port) {
            DirectWanFirewallState::Open
        } else {
            DirectWanFirewallState::Closed
        })
    }
}

fn error_code(resp: &Resp) -> &str {
    resp.body.get("code").and_then(Value::as_str).unwrap_or("")
}

#[test]
fn manifest_telegram_contract() {
    let source = include_bytes!("../manifest.json");
    let stamped = stamp(source, VERSION).unwrap();
    let m = Manifest::parse(&stamped).unwrap();
    assert_eq!(m.name.as_str(), "telegram");
    assert_eq!(m.bin, "awgm-mod-telegram");
    assert_eq!(m.group, Some(ShellSection::Servers));
    assert_eq!(m.capabilities, vec![Capability::TunnelsRead, Capability::NdmsRead]);
    assert_eq!(m.resources, vec!["telegram.status", "telegram.config"]);
    assert!(m.streams.is_empty());
    assert!(m.public.is_empty());
    assert_eq!(m.executors.iter().map(|e| (e.name.as_str(), e.path.as_str())).collect::<Vec<_>>(), [("mtproto", "bin/awgm-mtproto")]);
    assert_eq!(m.menu[0].section, Section::Shell(ShellSection::Servers));
    assert_eq!(m.menu[0].href, "/telegram");
    assert_eq!(m.ui.routes, vec!["/telegram"]);
    assert_eq!(m.schema, 1);
    assert_eq!(API_PREFIX, "/api/m/telegram");
}

// B1: запуск по контракту: события → connected → ready → готовность; статус — голый JSON.
#[tokio::test]
async fn b1_start_ready_status_and_sigterm() {
    let h = H::new("b1").await;
    let running = h.started().await;

    let resp = h.get(STATUS_PATH).await;
    assert_eq!(resp.status, 200);
    assert_eq!(resp.body, json!({"module": "telegram", "ready": true}));

    // Неизвестный/чужой путь, метод и версия — контракт ошибок.
    let missing = h.get("/api/m/telegram/nope").await;
    assert_eq!((missing.status, error_code(&missing)), (404, "not_found"));
    let method = h.call("POST", STATUS_PATH, Some(VERSION), "").await;
    assert_eq!((method.status, error_code(&method)), (405, "method_not_allowed"));
    let version = h.call("GET", STATUS_PATH, Some("0.0.0"), "").await;
    assert_eq!((version.status, error_code(&version)), (409, "version_mismatch"));
    let no_version = h.call("GET", STATUS_PATH, None, "").await;
    assert_eq!(no_version.status, 409);

    // Первый GET /events и POST /ready уже были.
    let reqs: Vec<(String, String)> = h
        .fake
        .requests()
        .into_iter()
        .map(|r| (r.method, r.path))
        .collect();
    assert_eq!(reqs[0], ("GET".to_owned(), "/events".to_owned()));
    assert_eq!(reqs[1], ("POST".to_owned(), "/ready".to_owned()));
    assert_eq!(
        h.fake.requests()[1].body,
        json!({"version": VERSION, "contract": CONTRACT})
    );

    // До ready файл данных не создаётся (значения по умолчанию в памяти).
    assert!(!h.data().exists());
    assert_eq!(running.stop().await, exit::OK);
    assert!(h.sock().exists());
    assert!(tokio::net::UnixStream::connect(h.sock()).await.is_err());
}

// B2: конфигурация и пользователи сохраняются через awgm-store, события идут после записи.
#[tokio::test]
async fn b2_config_users_reveal_and_events() {
    let h = H::new("b2").await;
    let running = h.started().await;
    let mut events = h.hits("POST", "/events");

    // Негодный патч не пишет файл и не меняет состояние.
    let bad = h.put_config(json!({"enabled": true, "bogus": 1})).await;
    assert_eq!((bad.status, error_code(&bad)), (400, "invalid_body"));
    assert!(bad.body["message"].as_str().unwrap().contains("bogus"), "{:?}", bad.body);
    let bad_port = h.put_config(json!({"directPort": 443, "enabled": true})).await;
    assert_eq!((bad_port.status, error_code(&bad_port)), (400, "telegram.invalid_direct_port"));
    let bad_secret = h.put_config(json!({"secret": "zz"})).await;
    assert_eq!((bad_secret.status, error_code(&bad_secret)), (400, "telegram.invalid_secret"));
    let bad_upstream = h.put_config(json!({"upstreams": [{"id": "u", "kind": "socks5", "address": "127.0.0.1:0", "enabled": true, "weight": 1}]})).await;
    assert_eq!((bad_upstream.status, error_code(&bad_upstream)), (400, "telegram.invalid_upstream"));
    assert!(!h.data().exists());

    // Полный start при отсутствующем MTProto-движке — честный 503, без записи и событий.
    let start = h.post(ACTION_PATH, json!({"action": "start"})).await;
    assert_eq!((start.status, error_code(&start)), (503, "telegram.transport_unavailable"));
    assert_eq!(start.body["details"]["transport"], "direct_mtproto");
    assert!(!h.data().exists());

    // Создание пользователя: ответ без сырого секрета, файл 0600, события после записи.
    let created = h
        .post(ACTION_PATH, json!({"action": "create_user", "remark": "Alice"}))
        .await;
    assert_eq!(created.status, 200, "{:?}", created.body);
    assert_eq!(created.body["users"].as_array().unwrap().len(), 1);
    assert_eq!(created.body["users"][0]["id"], "user-1");
    assert_eq!(created.body["users"][0]["remark"], "Alice");
    assert!(created.body["users"][0].get("secret").is_none());
    assert!(!created.body.to_string().contains("00112233"));

    let on_disk: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(on_disk["schema"], 1);
    assert_eq!(on_disk["users"][0]["id"], "user-1");
    assert_eq!(std::fs::metadata(h.data()).unwrap().permissions().mode() & 0o777, 0o600);

    let mut seen_resources = Vec::new();
    while let Ok(rec) = events.try_recv() {
        let v: Value = rec.body;
        seen_resources.push((v["resource"].as_str().unwrap().to_owned(), v["reason"].as_str().unwrap().to_owned()));
        assert!(!v.to_string().contains("secret"));
    }
    assert!(seen_resources.contains(&("telegram.config".to_owned(), "action.create_user".to_owned())), "{seen_resources:?}");
    assert!(seen_resources.contains(&("telegram.status".to_owned(), "action.create_user".to_owned())), "{seen_resources:?}");

    // Явная выдача одного пользователя: заголовки no-store, секрет и ссылки только здесь.
    let revealed = h.post(REVEAL_PATH, json!({})).await;
    assert_eq!(revealed.status, 200, "{:?}", revealed.body);
    assert_eq!(
        revealed.headers.get("cache-control").unwrap().to_str().unwrap(),
        "no-store, no-cache, must-revalidate"
    );
    assert_eq!(revealed.headers.get("pragma").unwrap().to_str().unwrap(), "no-cache");
    assert_eq!(revealed.body["userId"], "user-1");
    let first_secret = revealed.body["secret"].as_str().unwrap().to_owned();
    assert_eq!(first_secret.len(), 32);
    assert!(revealed.body["tgUrl"].as_str().is_some());
    assert!(revealed.body["users"].as_array().unwrap()[0].get("secret").is_some());

    // Повтор сразу — 429 без секретов.
    let limited = h.post(REVEAL_PATH, json!({})).await;
    assert_eq!((limited.status, error_code(&limited)), (429, "telegram.rate_limited"));
    assert!(limited.body.get("secret").is_none());
    assert!(limited.body.get("users").is_none());

    // Ротация меняет ревизию секрета: выдача снова разрешена и возвращает новый секрет.
    let rotated = h.post(ACTION_PATH, json!({"action": "rotate_secret"})).await;
    assert_eq!(rotated.status, 200, "{:?}", rotated.body);
    assert_eq!(rotated.body["legacyActive"], true);
    let revealed2 = h.post(REVEAL_PATH, json!({"userId": "user-1"})).await;
    assert_eq!(revealed2.status, 200, "{:?}", revealed2.body);
    let second_secret = revealed2.body["secret"].as_str().unwrap().to_owned();
    assert_ne!(first_secret, second_secret);
    assert!(revealed2.body["tmeUrl"].as_str().is_some());

    let revoked = h.post(ACTION_PATH, json!({"action": "revoke_legacy"})).await;
    assert_eq!(revoked.status, 200);
    assert_eq!(revoked.body["legacyActive"], false);

    // Правка и удаление пользователя; дубликат секрета отклоняется.
    let updated = h
        .post(ACTION_PATH, json!({"action": "update_user", "userId": "user-1", "remark": "Bob", "enabled": false}))
        .await;
    assert_eq!(updated.status, 200);
    assert_eq!(updated.body["users"][0]["remark"], "Bob");
    assert_eq!(updated.body["users"][0]["enabled"], false);

    let dup1 = h
        .post(ACTION_PATH, json!({"action": "create_user", "userId": "u2", "secret": "00112233445566778899aabbccddeeff"}))
        .await;
    assert_eq!(dup1.status, 200);
    let dup2 = h
        .post(ACTION_PATH, json!({"action": "create_user", "userId": "u3", "secret": "00112233445566778899aabbccddeeff"}))
        .await;
    assert_eq!((dup2.status, error_code(&dup2)), (400, "telegram.duplicate_secret"));

    let deleted = h
        .post(ACTION_PATH, json!({"action": "delete_user", "userId": "u2"}))
        .await;
    assert_eq!(deleted.status, 200);
    let deleted2 = h
        .post(ACTION_PATH, json!({"action": "delete_user", "userId": "user-1"}))
        .await;
    assert_eq!(deleted2.status, 200);
    assert!(deleted2.body.get("users").is_none());

    let unknown = h
        .post(ACTION_PATH, json!({"action": "delete_user", "userId": "nope"}))
        .await;
    assert_eq!((unknown.status, error_code(&unknown)), (404, "not_found"));
    let unknown_action = h.post(ACTION_PATH, json!({"action": "clear_scanner_cache"})).await;
    assert_eq!((unknown_action.status, error_code(&unknown_action)), (400, "invalid_body"));
    let unknown_field = h.post(ACTION_PATH, json!({"action": "stop", "extra": 1})).await;
    assert_eq!((unknown_field.status, error_code(&unknown_field)), (400, "invalid_body"));

    assert_eq!(running.stop().await, exit::OK);
}

// B3: реальный loopback TProxy + raw MTProto: файлы 0600, лимиты, слушатель отвечает, reset всё снимает.
#[tokio::test]
async fn b3_real_tproxy_listener_files_limits_and_reset() {
    let h = H::new("b3").await;
    h.stage_mtproto();
    let running = h.started().await;
    let ports = distinct_free_ports(3);
    let (web_port, admin_port, raw_port) = (ports[0], ports[1], ports[2]);

    let resp = h
        .put_config(web_config_with_raw(web_port, admin_port, raw_port))
        .await;
    assert_eq!(resp.status, 200, "{:?}", resp.body);
    assert_eq!(resp.body["enabled"], true);
    assert_eq!(resp.body["scenario"], "cdn_http");

    // Производные файлы TProxy и MTProto в AWGM_RUN_DIR, все 0600.
    for name in ["config.json", "profiles.json", "token.key", "mtproto-runtime.json"] {
        let path = h.run_dir().join(name);
        assert!(path.exists(), "нет {}", path.display());
        assert_eq!(std::fs::metadata(&path).unwrap().permissions().mode() & 0o777, 0o600);
    }
    assert_eq!(std::fs::metadata(h.run_dir().join("token.key")).unwrap().len(), 32);

    // Статус отражает реальный TProxy и поднятый raw MTProto (direct выключен сценарием).
    let state = h.get(STATE_PATH).await;
    assert_eq!(state.status, 200);
    assert_eq!(state.body["module"], "telegram");
    assert_eq!(state.body["transport"]["webTproxy"], "listening");
    assert_eq!(state.body["transport"]["directMtproto"], "stopped");
    assert_eq!(state.body["transport"]["rawMtproto"], "listening");
    assert_eq!(state.body["transport"]["hostNetwork"], "untouched");
    assert_eq!(state.body["status"]["webProxyOnline"], true);
    assert_eq!(state.body["status"]["directOnline"], false);
    assert_eq!(state.body["status"]["rawOnline"], true);
    assert_eq!(state.body["status"]["running"], true);
    assert_eq!(state.body["status"]["upstreamStatus"], "ok");
    assert!(state.body["runtimeError"].is_null());
    assert_eq!(state.body["listeners"][0]["id"], "primary");
    assert_eq!(state.body["listeners"][0]["listen"], format!("127.0.0.1:{web_port}"));

    // Лимиты — из проверенного библиотекой config.json, без секретов.
    let limits = h.get(LIMITS_PATH).await;
    assert_eq!(limits.status, 200, "{:?}", limits.body);
    assert_eq!(limits.body["webEnabled"], true);
    let ep = &limits.body["endpoints"][0];
    assert_eq!(ep["endpointId"], "primary");
    assert_eq!(ep["listen"], format!("127.0.0.1:{web_port}"));
    assert_eq!(ep["profiles"][0]["secretLenBytes"], 16);
    assert!(ep["limits"]["carrier_batch_bytes"].as_u64().unwrap() >= 256 * 1024);
    assert!(ep["profiles"][0]["limits"]["max_streams"].as_u64().is_some());
    let limits_text = limits.body.to_string();
    assert!(!limits_text.contains("secret\""));
    assert!(!limits_text.contains("token_key"));

    // Реальный HTTP-ответ встроенного fallback через loopback-слушатель TProxy.
    let mut client = TcpStream::connect(("127.0.0.1", web_port)).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: proxy.example.com\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut buf = [0u8; 4096];
    let n = client.read(&mut buf).unwrap();
    let text = String::from_utf8_lossy(&buf[..n]);
    assert!(text.starts_with("HTTP/1.1 200"), "{text}");

    // Полный restart перезапускает и MTProto, и TProxy.
    let state_before = h.get(STATE_PATH).await;
    let generation_before = state_before.body["tproxyGeneration"].as_u64().unwrap();
    let full_restart = h.post(ACTION_PATH, json!({"action": "restart"})).await;
    assert_eq!(full_restart.status, 200, "{:?}", full_restart.body);
    assert_eq!(full_restart.body["running"], true);
    let state_mid = h.get(STATE_PATH).await;
    let generation_mid = state_mid.body["tproxyGeneration"].as_u64().unwrap();
    assert!(generation_mid > generation_before);

    // restart_web перезапускает веб-слушатель TProxy (поколение растёт) и снова отвечает 200.
    let restarted = h.post(ACTION_PATH, json!({"action": "restart_web"})).await;
    assert_eq!(restarted.status, 200, "{:?}", restarted.body);
    assert_eq!(restarted.body["webProxyOnline"], true);
    let state_after = h.get(STATE_PATH).await;
    let generation_after = state_after.body["tproxyGeneration"].as_u64().unwrap();
    assert!(generation_after > generation_mid, "ожидался реальный перезапуск TProxy: {generation_mid} -> {generation_after}");
    assert_eq!(state_after.body["transport"]["webTproxy"], "listening");
    assert_eq!(state_after.body["transport"]["rawMtproto"], "listening");
    assert_eq!(state_after.body["status"]["running"], true);
    let mut client = TcpStream::connect(("127.0.0.1", web_port)).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: proxy.example.com\r\nConnection: close\r\n\r\n")
        .unwrap();
    let n = client.read(&mut buf).unwrap();
    assert!(String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200"));
    drop(client);

    let mut events = h.hits("POST", "/events");
    let reset = h.post(RESET_PATH, json!({})).await;
    assert_eq!(reset.status, 200, "{:?}", reset.body);
    assert_eq!(reset.body["reset"], true);
    assert_eq!(reset.body["server"], "telegram");
    assert!(!h.run_dir().join("config.json").exists());
    assert!(!h.run_dir().join("profiles.json").exists());
    assert!(!h.run_dir().join("mtproto-runtime.json").exists());
    assert!(TcpStream::connect(("127.0.0.1", web_port)).is_err());
    assert!(TcpStream::connect(("127.0.0.1", raw_port)).is_err());
    let after = h.get(DATA_PATH).await;
    assert_eq!(after.body["enabled"], false);
    assert!(after.body.get("users").is_none());
    let mut resources = Vec::new();
    while let Ok(rec) = events.try_recv() {
        let v: Value = rec.body;
        resources.push(v["resource"].as_str().unwrap().to_owned());
    }
    assert!(resources.contains(&"telegram.config".to_owned()), "{resources:?}");
    assert!(resources.contains(&"telegram.status".to_owned()), "{resources:?}");

    // Пустой/неизвестный reset отклоняется без изменения состояния.
    let bad_reset = h.post(RESET_PATH, json!({"x": 1})).await;
    assert_eq!((bad_reset.status, error_code(&bad_reset)), (400, "invalid_body"));
    // restart_web при выключенном веб-режиме отклоняется.
    let no_web = h.post(ACTION_PATH, json!({"action": "restart_web"})).await;
    assert_eq!((no_web.status, error_code(&no_web)), (409, "conflict"));

    assert_eq!(running.stop().await, exit::OK);
}

// B4: обрыв потока событий ядра — выход 75 после одного немедленного переподключения.
#[tokio::test]
async fn b4_core_gone_exits_75() {
    let h = H::new("b4").await;
    let running = h.started().await;
    h.fake.refuse_events(true);
    h.fake.drop_events();
    assert_eq!(running.task.await.unwrap(), exit::CORE_GONE);
    assert_eq!(
        h.fake
            .requests()
            .iter()
            .filter(|r| r.method == "GET" && r.path == "/events")
            .count(),
        2
    );
}

// B5: упакованный исполнитель MTProto из этого же крейта реально поднимает direct/raw
// слушатели, а после перезапуска модуля сохранённое состояние восстанавливается на тех же портах.
#[tokio::test]
async fn b5_mtproto_executor_packaging_restore_and_stop() {
    let h = H::new("b5").await;
    h.stage_mtproto();

    let ports = distinct_free_ports(4);
    let (web_port, admin_port, direct_port, raw_port) = (ports[0], ports[1], ports[2], ports[3]);
    let config = json!({
        "enabled": true,
        "scenario": "dual",
        "publicHostname": "proxy.example.com",
        "directHost": "127.0.0.1",
        "directPort": direct_port,
        "backend": format!("127.0.0.1:{raw_port}"),
        "endpoints": [{
            "id": "primary",
            "hostname": "proxy.example.com",
            "listenPort": web_port,
            "adminPort": admin_port,
            "preset": "static_ip",
            "isCdn": false,
            "enabled": true,
            "externalBackend": false
        }]
    });

    let running = h.started().await;
    let created = h.post(ACTION_PATH, json!({"action": "create_user", "remark": "EngineUser"})).await;
    assert_eq!(created.status, 200, "{:?}", created.body);
    let resp = h.put_config(config).await;
    assert_eq!(resp.status, 200, "{:?}", resp.body);
    let state = h.get(STATE_PATH).await;
    assert_eq!(state.status, 200, "{:?}", state.body);
    assert_eq!(state.body["transport"]["webTproxy"], "listening", "{:?}", state.body);
    assert_eq!(state.body["transport"]["directMtproto"], "listening", "{:?}", state.body);
    assert_eq!(state.body["transport"]["rawMtproto"], "listening", "{:?}", state.body);
    assert_eq!(state.body["status"]["directOnline"], true);
    assert_eq!(state.body["status"]["rawOnline"], true);
    assert_eq!(state.body["status"]["webProxyOnline"], true);
    for port in [direct_port, raw_port, web_port] {
        TcpStream::connect(("127.0.0.1", port)).unwrap_or_else(|e| panic!("порт {port} не слушает: {e}"));
    }
    let token_key_before = std::fs::read(h.run_dir().join("token.key")).unwrap();

    assert_eq!(running.stop().await, exit::OK);
    for port in [direct_port, raw_port, web_port] {
        TcpListener::bind(("127.0.0.1", port)).unwrap_or_else(|e| panic!("порт {port} не освободился после остановки: {e}"));
    }

    // Перезапуск модуля с тем же AWGM_DATA_FILE: настройки и оба исполнителя восстанавливаются.
    let restarted = h.started().await;
    let state = h.get(STATE_PATH).await;
    assert_eq!(state.status, 200, "{:?}", state.body);
    assert_eq!(state.body["transport"]["webTproxy"], "listening", "{:?}", state.body);
    assert_eq!(state.body["transport"]["directMtproto"], "listening", "{:?}", state.body);
    assert_eq!(state.body["transport"]["rawMtproto"], "listening", "{:?}", state.body);
    assert_eq!(state.body["status"]["directOnline"], true);
    assert_eq!(state.body["status"]["rawOnline"], true);
    assert_eq!(std::fs::read(h.run_dir().join("token.key")).unwrap(), token_key_before);
    let saved = h.get(DATA_PATH).await;
    assert_eq!(saved.body["enabled"], true);
    assert_eq!(saved.body["users"].as_array().unwrap().len(), 1);
    for port in [direct_port, raw_port, web_port] {
        TcpStream::connect(("127.0.0.1", port)).unwrap_or_else(|e| panic!("порт {port} не восстановился: {e}"));
    }
    assert_eq!(restarted.stop().await, exit::OK);
    for port in [direct_port, raw_port] {
        TcpListener::bind(("127.0.0.1", port)).unwrap_or_else(|e| panic!("порт {port} не освободился после перезапуска: {e}"));
    }
}

// B6: TProxy потоково отдаёт HTTP-ответ loopback-апстрима: первая порция доходит до
// клиента до того, как апстрим отправит вторую.
#[tokio::test]
async fn b6_tproxy_streams_http_upstream_response() {
    use std::io::BufRead;
    use std::sync::mpsc;

    let h = H::new("b6").await;
    h.stage_mtproto();
    let listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let upstream_port = listener.local_addr().unwrap().port();
    let (first_sent_tx, first_sent_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let upstream = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
        stream.set_write_timeout(Some(Duration::from_secs(5))).unwrap();
        let mut reader = std::io::BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        loop {
            line.clear();
            let n = reader.read_line(&mut line).unwrap();
            if n == 0 || line == "\r\n" {
                break;
            }
        }
        use std::io::Write;
        let mut writer = stream;
        writer
            .write_all(b"HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nTransfer-Encoding: chunked\r\nConnection: close\r\n\r\n5\r\nhello\r\n")
            .unwrap();
        writer.flush().unwrap();
        first_sent_tx.send(()).unwrap();
        release_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        writer.write_all(b"6\r\n world\r\n0\r\n\r\n").unwrap();
        writer.flush().unwrap();
    });

    let ports = distinct_free_ports(3);
    let (web_port, admin_port, raw_port) = (ports[0], ports[1], ports[2]);
    let running = h.started().await;
    let mut cfg = web_config_with_raw(web_port, admin_port, raw_port);
    cfg["coverUpstream"] = json!(format!("http://127.0.0.1:{upstream_port}"));
    let resp = h.put_config(cfg).await;
    assert_eq!(resp.status, 200, "{:?}", resp.body);

    let mut client = TcpStream::connect(("127.0.0.1", web_port)).unwrap();
    client.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    use std::io::Write;
    client
        .write_all(b"GET / HTTP/1.1\r\nHost: proxy.example.com\r\nConnection: close\r\n\r\n")
        .unwrap();
    first_sent_rx.recv_timeout(Duration::from_secs(5)).unwrap();
    let mut got = Vec::new();
    let mut buf = [0u8; 4096];
    while !got.windows(5).any(|w| w == b"hello") {
        let n = std::io::Read::read(&mut client, &mut buf).unwrap();
        assert!(n > 0, "поток закрылся до первой порции");
        got.extend_from_slice(&buf[..n]);
    }
    release_tx.send(()).unwrap();
    loop {
        let n = std::io::Read::read(&mut client, &mut buf).unwrap();
        if n == 0 {
            break;
        }
        got.extend_from_slice(&buf[..n]);
    }
    let text = String::from_utf8_lossy(&got);
    assert!(text.contains("hello") && text.contains("world"), "{text}");
    assert_eq!(running.stop().await, exit::OK);
    upstream.join().unwrap();
}

// B7: fail-closed старт (код 78 без /ready при недоступном MTProto или занятом порте)
// и отказ cdn_http без исполнителя MTProto (B42, B43).
#[tokio::test]
async fn b7_fail_closed_startup_and_missing_mtproto() {
    let h = H::new("b7-absent").await;
    let running = h.started().await;
    let ports = distinct_free_ports(3);
    let (web_port, admin_port, raw_port) = (ports[0], ports[1], ports[2]);

    // Без исполнителя awgm-mtproto сценарий cdn_http обязан отказать fail-closed (503 raw_mtproto).
    let resp = h
        .put_config(web_config_with_raw(web_port, admin_port, raw_port))
        .await;
    assert_eq!((resp.status, error_code(&resp)), (503, "telegram.transport_unavailable"));
    assert_eq!(resp.body["details"]["transport"], "raw_mtproto");
    assert!(!h.data().exists());
    assert_eq!(running.stop().await, exit::OK);

    // Если в AWGM_DATA_FILE уже сохранён enabled=true, а исполнитель отсутствует — старт
    // завершается с кодом 78 и НЕ отправляет POST /ready.
    let h2 = H::new("b7-startup").await;
    let raw_cfg = json!({
        "schema": 1,
        "enabled": true,
        "scenario": "cdn_http",
        "publicHostname": "proxy.example.com",
        "backend": format!("127.0.0.1:{raw_port}"),
        "endpoints": [{
            "id": "primary",
            "hostname": "proxy.example.com",
            "listenPort": web_port,
            "adminPort": admin_port,
            "preset": "static_ip",
            "isCdn": false,
            "enabled": true,
            "externalBackend": false
        }]
    });
    std::fs::write(h2.data(), raw_cfg.to_string()).unwrap();
    std::fs::set_permissions(h2.data(), std::fs::Permissions::from_mode(0o600)).unwrap();

    let running2 = h2.spawn();
    let code = running2.task.await.unwrap();
    assert_eq!(code, exit::CONFIG);
    assert!(
        !h2.fake.requests().iter().any(|r| r.method == "POST" && r.path == "/ready"),
        "модуль не должен отправлять /ready при отказе запуска MTProto"
    );
}

// B8: пустой список пользователей, POST /reset -> start, все пользователи disabled (dummy),
// сохранение tokenKey на старте до /ready и отсутствие tokenKey/отключённых секретов в конфиге MTProto.
#[tokio::test]
async fn b8_reset_start_disabled_users_and_key_protection() {
    let h = H::new("b8").await;
    h.stage_mtproto();
    let ports = distinct_free_ports(4);
    let (web_port, admin_port, direct_port, raw_port) = (ports[0], ports[1], ports[2], ports[3]);

    // Заранее записанный включённый конфиг БЕЗ tokenKey: модуль обязан сохранить tokenKey до /ready.
    let initial = json!({
        "schema": 1,
        "enabled": true,
        "scenario": "dual",
        "publicHostname": "proxy.example.com",
        "directHost": "127.0.0.1",
        "directPort": direct_port,
        "backend": format!("127.0.0.1:{raw_port}"),
        "endpoints": [{
            "id": "primary",
            "hostname": "proxy.example.com",
            "listenPort": web_port,
            "adminPort": admin_port,
            "preset": "static_ip",
            "isCdn": false,
            "enabled": true,
            "externalBackend": false
        }]
    });
    std::fs::write(h.data(), initial.to_string()).unwrap();
    std::fs::set_permissions(h.data(), std::fs::Permissions::from_mode(0o600)).unwrap();

    let running = h.started().await;
    let disk_after_start: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let key_before = disk_after_start["tokenKey"]
        .as_str()
        .expect("tokenKey должен быть сохранён до ready")
        .to_owned();
    assert!(!key_before.is_empty());

    // Создаём выключенного пользователя и проверяем, что его секрет и tokenKey НЕ попадают в mtproto-runtime.json.
    let disabled_secret = "aabbccddeeff00112233445566778899";
    let c = h
        .post(
            ACTION_PATH,
            json!({"action": "create_user", "userId": "off-1", "remark": "Off", "secret": disabled_secret}),
        )
        .await;
    assert_eq!(c.status, 200, "{:?}", c.body);
    let u = h
        .post(
            ACTION_PATH,
            json!({"action": "update_user", "userId": "off-1", "enabled": false}),
        )
        .await;
    assert_eq!(u.status, 200, "{:?}", u.body);
    assert_eq!(u.body["running"], true, "все пользователи выключены — dummy должен держать движок активным");

    let mt_cfg_path = h.run_dir().join("mtproto-runtime.json");
    assert_eq!(
        std::fs::metadata(&mt_cfg_path).unwrap().permissions().mode() & 0o777,
        0o600
    );
    let mt_cfg_raw = std::fs::read_to_string(&mt_cfg_path).unwrap();
    assert!(!mt_cfg_raw.contains(&key_before), "tokenKey утек в конфиг MTProto");
    assert!(!mt_cfg_raw.contains("tokenKey"), "поле tokenKey попало в конфиг MTProto");
    assert!(!mt_cfg_raw.contains(disabled_secret), "секрет выключенного пользователя попал в конфиг MTProto");

    // POST /reset ротирует tokenKey и генерирует корневой secret; последующий start работает без создания пользователя.
    let reset = h.post(RESET_PATH, json!({})).await;
    assert_eq!(reset.status, 200, "{:?}", reset.body);
    let disk_after_reset: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let key_after = disk_after_reset["tokenKey"].as_str().unwrap().to_owned();
    assert_ne!(key_before, key_after, "reset обязан ротировать tokenKey");
    let reset_secret = disk_after_reset["secret"].as_str().unwrap().to_owned();
    assert_eq!(reset_secret.len(), 32);

    // Настраиваем порты и запускаем после reset (без пользователей — через cfg.secret).
    let cfg_post_reset = h
        .put_config(json!({
            "enabled": false,
            "scenario": "dual",
            "publicHostname": "proxy.example.com",
            "directHost": "127.0.0.1",
            "directPort": direct_port,
            "backend": format!("127.0.0.1:{raw_port}"),
            "endpoints": [{
                "id": "primary",
                "hostname": "proxy.example.com",
                "listenPort": web_port,
                "adminPort": admin_port,
                "preset": "static_ip",
                "isCdn": false,
                "enabled": true,
                "externalBackend": false
            }]
        }))
        .await;
    assert_eq!(cfg_post_reset.status, 200, "{:?}", cfg_post_reset.body);
    let started = h.post(ACTION_PATH, json!({"action": "start"})).await;
    assert_eq!(started.status, 200, "{:?}", started.body);
    assert_eq!(started.body["running"], true);
    let profiles_raw = std::fs::read_to_string(h.run_dir().join("profiles.json")).unwrap();
    assert!(profiles_raw.contains(&reset_secret), "profiles.json должен содержать секрет после reset");
    let mt_raw = std::fs::read_to_string(h.run_dir().join("mtproto-runtime.json")).unwrap();
    assert!(mt_raw.contains(&reset_secret), "mtproto-runtime.json должен содержать секрет после reset");

    assert_eq!(running.stop().await, exit::OK);
}

// B9: валидация userId, сохранение upstreamDevice/coverUpstream и отсутствие лишнего перезапуска MTProto (B40).
#[tokio::test]
async fn b9_user_id_validation_config_patch_and_b40_no_unnecessary_restart() {
    let h = H::new("b9").await;
    h.stage_mtproto();
    let running = h.started().await;

    // Слишком длинный или некорректный userId отклоняется 400 без записи на диск.
    let too_long = "u".repeat(65);
    let bad_len = h
        .post(ACTION_PATH, json!({"action": "create_user", "userId": too_long}))
        .await;
    assert_eq!((bad_len.status, error_code(&bad_len)), (400, "telegram.invalid_user_id"));
    assert!(!h.data().exists());

    let bad_chars = h
        .post(ACTION_PATH, json!({"action": "create_user", "userId": "../bad"}))
        .await;
    assert_eq!((bad_chars.status, error_code(&bad_chars)), (400, "telegram.invalid_user_id"));

    let ok_u = h
        .post(ACTION_PATH, json!({"action": "create_user", "userId": "Alice_1", "remark": "First"}))
        .await;
    assert_eq!(ok_u.status, 200, "{:?}", ok_u.body);
    let dup_u = h
        .post(ACTION_PATH, json!({"action": "create_user", "userId": "alice_1", "remark": "Dup"}))
        .await;
    assert_eq!((dup_u.status, error_code(&dup_u)), (409, "telegram.duplicate_user_id"));

    // upstreamDevice при upstreams: [] и coverUpstream сохраняются и возвращаются в GET /config.
    let ports = distinct_free_ports(4);
    let (web_port, admin_port, direct_port, raw_port) = (ports[0], ports[1], ports[2], ports[3]);
    let cover_port = free_port();
    let put1 = h
        .put_config(json!({
            "enabled": true,
            "scenario": "dual",
            "publicHostname": "proxy.example.com",
            "directHost": "127.0.0.1",
            "directPort": direct_port,
            "backend": format!("127.0.0.1:{raw_port}"),
            "upstreamDevice": "nwg0",
            "upstreams": [],
            "coverUpstream": format!("http://127.0.0.1:{cover_port}"),
            "endpoints": [{
                "id": "primary",
                "hostname": "proxy.example.com",
                "listenPort": web_port,
                "adminPort": admin_port,
                "preset": "static_ip",
                "isCdn": false,
                "enabled": true,
                "externalBackend": false
            }]
        }))
        .await;
    assert_eq!(put1.status, 200, "{:?}", put1.body);
    assert_eq!(put1.body["upstreamDevice"], "nwg0");
    assert_eq!(put1.body["coverUpstream"], format!("http://127.0.0.1:{cover_port}"));

    // B40: изменение только remark пользователя не перезапускает MTProto (файл конфига не пересоздаётся).
    use std::os::unix::fs::MetadataExt;
    let ino_before = std::fs::metadata(h.run_dir().join("mtproto-runtime.json")).unwrap().ino();
    let remark_upd = h
        .post(
            ACTION_PATH,
            json!({"action": "update_user", "userId": "Alice_1", "remark": "Renamed"}),
        )
        .await;
    assert_eq!(remark_upd.status, 200, "{:?}", remark_upd.body);
    let ino_after = std::fs::metadata(h.run_dir().join("mtproto-runtime.json")).unwrap().ino();
    assert_eq!(ino_before, ino_after, "MTProto не должен перезапускаться при смене только remark");

    // Очистка upstreamDevice через upstreams: [] + upstreamDevice: "" работает.
    let cleared = h
        .put_config(json!({
            "upstreams": [],
            "upstreamDevice": ""
        }))
        .await;
    assert_eq!(cleared.status, 200, "{:?}", cleared.body);
    assert_eq!(cleared.body["upstreamDevice"], "");

    assert_eq!(running.stop().await, exit::OK);
}

// B10: прямой MTProto 0.0.0.0 с защитой WAN-файрвола (fail-closed при сбое, open при успехе),
// живые чтения Core (tunnels/interfaces), реальная телеметрия и read-only ручки мастера.
#[tokio::test]
async fn b10_direct_public_wan_safety_core_egress_wizard_and_telemetry() {
    let h = H::new("b10").await;
    h.stage_mtproto();
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([{
            "id": "ISP",
            "type": "GigabitEthernet",
            "description": "WAN",
            "state": "up",
            "linkUp": true,
            "conf": "running",
            "address": "203.0.113.10",
            "kernel": "eth3"
        }]),
    );

    // Локальный loopback-слушатель имитирует Telegram DC (внешняя сеть в тестах не используется).
    let mock_dc = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mock_dc_addr = mock_dc.local_addr().unwrap();
    let prober = Arc::new(SystemUpstreamHealthProber::with_target(mock_dc_addr));

    let wan = FakeWanController::new(true);
    let running = h.started_with_deps(wan.clone(), prober).await;
    let ports = distinct_free_ports(4);
    let (web_port, admin_port, direct_port, raw_port) = (ports[0], ports[1], ports[2], ports[3]);

    // При отказе WAN-файрвола (B50) публичный 0.0.0.0 НЕ открывается и конфиг откатывается.
    let pub_cfg = json!({
        "enabled": true,
        "scenario": "dual",
        "publicHostname": "proxy.example.com",
        "directHost": "mt.example.com",
        "directPort": direct_port,
        "backend": format!("127.0.0.1:{raw_port}"),
        "endpoints": [{
            "id": "primary",
            "hostname": "proxy.example.com",
            "listenPort": web_port,
            "adminPort": admin_port,
            "preset": "static_ip",
            "isCdn": false,
            "enabled": true,
            "externalBackend": false
        }]
    });
    let refused = h.put_config(pub_cfg.clone()).await;
    assert_eq!((refused.status, error_code(&refused)), (500, "telegram.wan_firewall_failed"));
    assert!(TcpListener::bind(("0.0.0.0", direct_port)).is_ok(), "0.0.0.0 не должен биндиться при сбое WAN");
    assert!(!h.data().exists());

    // После успешной защиты WAN-файрвола прямой MTProto слушает 0.0.0.0:<direct_port>.
    wan.set_fail_open(false);
    let applied = h.put_config(pub_cfg).await;
    assert_eq!(applied.status, 200, "{:?}", applied.body);
    let engines = h.get("/api/m/telegram/engines").await;
    assert_eq!(engines.status, 200, "{:?}", engines.body);
    assert_eq!(
        engines.body["mtproto"]["info"]["direct"],
        json!(format!("0.0.0.0:{direct_port}"))
    );
    assert_eq!(
        engines.body["mtproto"]["info"]["raw"],
        json!(format!("127.0.0.1:{raw_port}"))
    );

    let state = h.get(STATE_PATH).await;
    assert_eq!(state.status, 200, "{:?}", state.body);
    assert_eq!(state.body["transport"]["hostNetwork"], "wan_open");
    assert_eq!(state.body["status"]["upstreamStatus"], "ok");
    assert!(state.body["status"].get("directWanError").is_none(), "{:?}", state.body["status"]);
    assert_eq!(state.body["status"]["stats"]["mtproto"]["connectedCount"], 0);
    assert!(h.run_dir().join("mtproto-stats.sock").exists());

    // Read-only ручки мастера и каталога выходов работают через реальный Core.
    let egress = h.get("/api/m/telegram/egress").await;
    assert_eq!(egress.status, 200, "{:?}", egress.body);
    assert_eq!(egress.body[0]["id"], "direct");
    let profiles = h.get("/api/m/telegram/wizard/profiles").await;
    assert_eq!(profiles.status, 200, "{:?}", profiles.body);
    assert_eq!(profiles.body.as_array().unwrap().len(), 4);
    let verify = h.post("/api/m/telegram/wizard/verify", json!({})).await;
    assert_eq!(verify.status, 200, "{:?}", verify.body);
    let checks = verify.body["checks"].as_array().unwrap();
    assert!(checks.iter().any(|c| c["id"] == "tg_mtproto_wan_firewall" && c["status"] == "ok"), "{checks:?}");
    assert!(checks.iter().any(|c| c["id"] == "upstream_health" && c["status"] == "ok"), "{checks:?}");

    // Остановка снимает WAN-файрвол (вызов sync_direct_wan(None)) и освобождает порты.
    let stopped = h.post(ACTION_PATH, json!({"action": "stop"})).await;
    assert_eq!(stopped.status, 200, "{:?}", stopped.body);
    assert_eq!(wan.calls().last().copied(), Some(None));
    let state_after_stop = h.get(STATE_PATH).await;
    assert_eq!(state_after_stop.body["transport"]["hostNetwork"], "untouched");

    assert_eq!(running.stop().await, exit::OK);
    drop(mock_dc);
}

fn sample_core_tunnel_json(id: &str, ndms: &str, kernel: &str, state: &str, stale: bool, reason: Option<&str>) -> Value {
    let mut obj = json!({
        "id": id,
        "name": "ClientTun",
        "enabled": true,
        "backend": "kernel",
        "defaultRoute": false,
        "wan": "auto",
        "interface": {
            "addresses": ["10.9.0.2/32"],
            "mtu": 1420,
            "dns": [],
            "awg": {
                "qlen": 0, "jc": 0, "jmin": 0, "jmax": 0,
                "s1": 0, "s2": 0, "s3": 0, "s4": 0,
                "h1": "", "h2": "", "h3": "", "h4": ""
            }
        },
        "peer": {
            "publicKey": "pub",
            "endpoint": "198.51.100.1:51820",
            "allowedIps": ["0.0.0.0/0"]
        },
        "link": { "ndms": ndms, "kernel": kernel },
        "state": state,
        "rx": 0,
        "tx": 0,
        "stale": stale
    });
    if let Some(r) = reason {
        obj["reason"] = json!(r);
    }
    obj
}

fn sample_core_iface_json(id: &str, kernel: &str, link_up: bool, addr: &str) -> Value {
    json!({
        "id": id,
        "type": "Wireguard",
        "description": "WAN/Tunnel",
        "state": if link_up { "up" } else { "down" },
        "linkUp": link_up,
        "conf": if link_up { "running" } else { "disabled" },
        "address": addr,
        "kernel": kernel
    })
}

async fn wait_for_wan_calls(wan: &FakeWanController, min_len: usize) {
    tokio::time::timeout(Duration::from_secs(5), async {
        loop {
            let notified = wan.notify.notified();
            tokio::pin!(notified);
            notified.as_mut().enable();
            if wan.calls().len() >= min_len {
                return;
            }
            notified.await;
        }
    })
    .await
    .unwrap_or_else(|_| {
        panic!(
            "ожидалось не менее {min_len} вызовов WAN, получено {:?}",
            wan.calls()
        )
    });
}

async fn wait_for_status_reconcile(events: &mut mpsc::UnboundedReceiver<Recorded>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(rec) = events.recv().await {
            if rec.body.get("resource").and_then(Value::as_str) == Some("telegram.status")
                && rec.body.get("reason").and_then(Value::as_str) == Some("reconcile")
            {
                return;
            }
        }
        panic!("канал POST /events закрылся до reconcile");
    })
    .await
    .expect("таймаут ожидания reconcile-события telegram.status");
}

// B11: события `tunnel.changed` и `tunnel.deleted` синхронизируют WAN-файрвол (`B110`),
// включая восстановление после временного сбоя WAN.
#[tokio::test]
async fn b11_tunnel_events_sync_wan_firewall_b110() {
    use awgm_proto::events::{CoreEvent, HookName};

    let h = H::new("b11-wan").await;
    h.stage_mtproto();
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([sample_core_tunnel_json("t-aaaaaa", "Wireguard0", "wg0", "running", false, None)]),
    );
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([
            sample_core_iface_json("ISP", "eth3", true, "203.0.113.10"),
            sample_core_iface_json("Wireguard0", "wg0", true, "10.9.0.2")
        ]),
    );

    let mock_dc = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let prober = Arc::new(SystemUpstreamHealthProber::with_target(mock_dc.local_addr().unwrap()));
    let wan = FakeWanController::new(false);
    let running = h.started_with_deps(wan.clone(), prober).await;

    let ports = distinct_free_ports(4);
    let (web_port, admin_port, direct_port, raw_port) = (ports[0], ports[1], ports[2], ports[3]);
    let put = h
        .put_config(json!({
            "enabled": true,
            "scenario": "dual",
            "publicHostname": "proxy.example.com",
            "directHost": "mt.example.com",
            "directPort": direct_port,
            "backend": format!("127.0.0.1:{raw_port}"),
            "endpoints": [{
                "id": "primary",
                "hostname": "proxy.example.com",
                "listenPort": web_port,
                "adminPort": admin_port,
                "preset": "static_ip",
                "isCdn": false,
                "enabled": true,
                "externalBackend": false
            }]
        }))
        .await;
    assert_eq!(put.status, 200, "{:?}", put.body);

    // 1. Временный сбой на iface.changed переводит WAN в error.
    let mut events = h.hits("POST", "/events");
    let base_calls = wan.calls().len();
    wan.set_fail_open(true);
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "ISP".into(),
        hook: HookName::IfIpChanged,
    });
    wait_for_wan_calls(&wan, base_calls + 1).await;
    wait_for_status_reconcile(&mut events).await;
    let st_err = h.get(STATE_PATH).await;
    assert_eq!(st_err.body["transport"]["hostNetwork"], "wan_error");

    // 2. tunnel.changed обязан пересинхронизировать WAN и восстановить wan_open (B110).
    let calls_before_changed = wan.calls().len();
    wan.set_fail_open(false);
    h.fake.emit(CoreEvent::TunnelChanged {
        id: "t-aaaaaa".parse().unwrap(),
    });
    wait_for_wan_calls(&wan, calls_before_changed + 1).await;
    assert_eq!(wan.calls().last().copied(), Some(Some(direct_port)));
    wait_for_status_reconcile(&mut events).await;
    let st_ok = h.get(STATE_PATH).await;
    assert_eq!(st_ok.body["transport"]["hostNetwork"], "wan_open");
    assert!(st_ok.body["status"].get("directWanError").is_none());

    // 3. tunnel.deleted (со свежим пустым списком туннелей) также синхронизирует WAN (B110).
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let calls_before_deleted = wan.calls().len();
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-aaaaaa".parse().unwrap(),
    });
    wait_for_wan_calls(&wan, calls_before_deleted + 1).await;
    assert_eq!(wan.calls().last().copied(), Some(Some(direct_port)));

    assert_eq!(running.stop().await, exit::OK);
    drop(mock_dc);
}

// B38: сначала правило WAN-файрвола, затем 0.0.0.0; при явном внешнем directHost и отказе
// правила — loopback 127.0.0.1 и причина в статусе (панель), raw всегда loopback.
#[tokio::test]
async fn b38_wan_firewall_first_loopback_fallback_reason_and_raw_loopback() {
    use awgm_proto::events::{CoreEvent, HookName};

    let h = H::new("b38-wan").await;
    h.stage_mtproto();
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([sample_core_iface_json("ISP", "eth3", true, "203.0.113.10")]),
    );
    let mock_dc = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let prober = Arc::new(SystemUpstreamHealthProber::with_target(mock_dc.local_addr().unwrap()));
    let wan = FakeWanController::new(false);
    let running = h.started_with_deps(wan.clone(), prober.clone()).await;

    let ports = distinct_free_ports(4);
    let (web_port, admin_port, direct_port, raw_port) = (ports[0], ports[1], ports[2], ports[3]);
    let base_cfg = |direct_host: &str| {
        json!({
            "enabled": true,
            "scenario": "dual",
            "publicHostname": "proxy.example.com",
            "directHost": direct_host,
            "directPort": direct_port,
            "backend": format!("127.0.0.1:{raw_port}"),
            "endpoints": [{
                "id": "primary",
                "hostname": "proxy.example.com",
                "listenPort": web_port,
                "adminPort": admin_port,
                "preset": "static_ip",
                "isCdn": false,
                "enabled": true,
                "externalBackend": false
            }]
        })
    };

    // 1. Loopback directHost: WAN-правило не запрашивается, оба слушателя только на loopback.
    let loopback_cfg = h.put_config(base_cfg("127.0.0.1")).await;
    assert_eq!(loopback_cfg.status, 200, "{:?}", loopback_cfg.body);
    assert!(!wan.calls().contains(&Some(direct_port)), "{:?}", wan.calls());
    let engines_loopback = h.get("/api/m/telegram/engines").await;
    assert_eq!(engines_loopback.body["mtproto"]["info"]["direct"], json!(format!("127.0.0.1:{direct_port}")));
    assert_eq!(engines_loopback.body["mtproto"]["info"]["raw"], json!(format!("127.0.0.1:{raw_port}")));

    // 2. Явный внешний directHost: сначала фиксируется правило WAN, затем слушатель 0.0.0.0.
    let public_cfg = h.put_config(base_cfg("mt.example.com")).await;
    assert_eq!(public_cfg.status, 200, "{:?}", public_cfg.body);
    assert_eq!(wan.calls().last().copied(), Some(Some(direct_port)));
    let engines_public = h.get("/api/m/telegram/engines").await;
    assert_eq!(engines_public.body["mtproto"]["info"]["direct"], json!(format!("0.0.0.0:{direct_port}")));
    assert_eq!(engines_public.body["mtproto"]["info"]["raw"], json!(format!("127.0.0.1:{raw_port}")));
    assert!(TcpListener::bind(("0.0.0.0", direct_port)).is_err(), "0.0.0.0 должен занимать прямой слушатель");
    assert!(h.get(STATE_PATH).await.body["status"].get("directWanError").is_none());

    // 3. Перезапуск с сохранённым явным внешним directHost при отказе WAN: loopback + причина.
    assert_eq!(running.stop().await, exit::OK);
    wan.set_fail_open(true);
    let calls_before_restart = wan.calls().len();
    let restarted = h.started_with_deps(wan.clone(), prober).await;
    assert!(wan.calls().len() > calls_before_restart);
    assert_eq!(wan.calls().last().copied(), Some(Some(direct_port)));
    let state_err = h.get(STATE_PATH).await;
    assert_eq!(state_err.status, 200, "{:?}", state_err.body);
    assert_eq!(state_err.body["transport"]["hostNetwork"], "wan_error");
    assert!(
        state_err.body["status"]["directWanError"].as_str().is_some_and(|reason| !reason.is_empty()),
        "{:?}",
        state_err.body["status"]
    );
    let engines_fallback = h.get("/api/m/telegram/engines").await;
    assert_eq!(engines_fallback.body["mtproto"]["info"]["direct"], json!(format!("127.0.0.1:{direct_port}")));
    assert_eq!(engines_fallback.body["mtproto"]["info"]["raw"], json!(format!("127.0.0.1:{raw_port}")));
    TcpStream::connect(("127.0.0.1", direct_port)).expect("прямой loopback-слушатель должен отвечать");
    TcpStream::connect(("127.0.0.1", raw_port)).expect("raw loopback-слушатель должен отвечать");

    // 4. Живое событие при восстановлении WAN открывает 0.0.0.0 и очищает причину.
    let mut events = h.hits("POST", "/events");
    wan.set_fail_open(false);
    let calls_before_recover = wan.calls().len();
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "ISP".into(),
        hook: HookName::IfIpChanged,
    });
    wait_for_wan_calls(&wan, calls_before_recover + 1).await;
    wait_for_status_reconcile(&mut events).await;
    let engines_recovered = h.get("/api/m/telegram/engines").await;
    assert_eq!(engines_recovered.body["mtproto"]["info"]["direct"], json!(format!("0.0.0.0:{direct_port}")));
    assert_eq!(engines_recovered.body["mtproto"]["info"]["raw"], json!(format!("127.0.0.1:{raw_port}")));
    let state_ok = h.get(STATE_PATH).await;
    assert_eq!(state_ok.body["transport"]["hostNetwork"], "wan_open");
    assert!(state_ok.body["status"].get("directWanError").is_none());

    // 5. Живое событие при отказе WAN возвращает loopback и снова показывает причину.
    wan.set_fail_open(true);
    let calls_before_fail = wan.calls().len();
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "ISP".into(),
        hook: HookName::IfIpChanged,
    });
    wait_for_wan_calls(&wan, calls_before_fail + 1).await;
    wait_for_status_reconcile(&mut events).await;
    let state_err2 = h.get(STATE_PATH).await;
    assert_eq!(state_err2.body["transport"]["hostNetwork"], "wan_error");
    assert!(state_err2.body["status"]["directWanError"].as_str().is_some_and(|reason| !reason.is_empty()));
    let engines_err2 = h.get("/api/m/telegram/engines").await;
    assert_eq!(engines_err2.body["mtproto"]["info"]["direct"], json!(format!("127.0.0.1:{direct_port}")));
    assert_eq!(engines_err2.body["mtproto"]["info"]["raw"], json!(format!("127.0.0.1:{raw_port}")));

    assert_eq!(restarted.stop().await, exit::OK);
    drop(mock_dc);
}

// B12: защита от устаревших/смешанных чтений ядра (`stale=true`, смена `instance_id` между GET,
// конфликт связки туннель↔интерфейс, `DeletedTunnelStillPresent` и fail-closed старт).
#[tokio::test]
async fn b12_stale_reads_linkage_and_instance_id_consistency() {
    use std::sync::atomic::{AtomicBool, Ordering};
    use awgm_proto::events::CoreEvent;

    let h = H::new("b12-stale").await;
    h.stage_mtproto();
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([sample_core_tunnel_json("t-aaaaaa", "Wireguard0", "wg0", "running", false, None)]),
    );
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([sample_core_iface_json("Wireguard0", "wg0", true, "10.9.0.2")]),
    );

    let mock_dc = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let prober = Arc::new(SystemUpstreamHealthProber::with_target(mock_dc.local_addr().unwrap()));
    let wan = FakeWanController::new(false);
    let running = h.started_with_deps(wan.clone(), prober).await;

    let ports = distinct_free_ports(4);
    let (web_port, admin_port, direct_port, raw_port) = (ports[0], ports[1], ports[2], ports[3]);
    let put = h
        .put_config(json!({
            "enabled": true,
            "scenario": "dual",
            "publicHostname": "proxy.example.com",
            "directHost": "mt.example.com",
            "directPort": direct_port,
            "backend": format!("127.0.0.1:{raw_port}"),
            "upstreamDevice": "t-aaaaaa",
            "upstreams": [],
            "endpoints": [{
                "id": "primary",
                "hostname": "proxy.example.com",
                "listenPort": web_port,
                "adminPort": admin_port,
                "preset": "static_ip",
                "isCdn": false,
                "enabled": true,
                "externalBackend": false
            }]
        }))
        .await;
    assert_eq!(put.status, 200, "{:?}", put.body);
    assert_eq!(h.get(STATE_PATH).await.body["status"]["upstreamStatus"], "ok");

    // 1. Запись туннеля с `stale=true` отклоняется: last-good статус и WAN сохраняются,
    // а `GET /egress` возвращает 503 `telegram.core_state_stale`.
    let wan_calls_before = wan.calls().len();
    let mut ifaces_hits = h.hits("GET", "/ndms/interfaces");
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([sample_core_tunnel_json("t-aaaaaa", "Wireguard0", "wg0", "error", true, Some("ping failed"))]),
    );
    h.fake.emit(CoreEvent::TunnelChanged {
        id: "t-aaaaaa".parse().unwrap(),
    });
    tokio::time::timeout(Duration::from_secs(3), ifaces_hits.recv())
        .await
        .expect("событие должно дойти до чтения интерфейсов");
    // GET /state ждёт захвата внутреннего замка сервиса — детерминированный барьер после converge_live.
    let state_after_stale = h.get(STATE_PATH).await;
    assert_eq!(
        wan.calls().len(),
        wan_calls_before,
        "при stale-чтении WAN не должен пересинхронизироваться"
    );
    assert_eq!(
        state_after_stale.body["status"]["upstreamStatus"],
        "ok",
        "last-good upstreamStatus должен сохраниться при stale-чтении"
    );
    let stale_egress = h.get("/api/m/telegram/egress").await;
    assert_eq!((stale_egress.status, error_code(&stale_egress)), (503, "telegram.core_state_stale"));

    // 2. Противоречивая связка туннель↔интерфейс (`wg0` vs `wg9`) отклоняется 503.
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([sample_core_tunnel_json("t-aaaaaa", "Wireguard0", "wg0", "running", false, None)]),
    );
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([sample_core_iface_json("Wireguard0", "wg9", true, "10.9.0.2")]),
    );
    let bad_link = h.get("/api/m/telegram/egress").await;
    assert_eq!((bad_link.status, error_code(&bad_link)), (503, "telegram.core_state_stale"));

    // Восстанавливаем согласованную карту интерфейсов.
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([sample_core_iface_json("Wireguard0", "wg0", true, "10.9.0.2")]),
    );

    // 3. `DeletedTunnelStillPresent`: если после `tunnel.deleted` туннель ещё в GET /tunnels,
    // чтение отбрасывается без изменения WAN и last-good.
    let wan_before_del = wan.calls().len();
    let mut ifaces_hits2 = h.hits("GET", "/ndms/interfaces");
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-aaaaaa".parse().unwrap(),
    });
    tokio::time::timeout(Duration::from_secs(3), ifaces_hits2.recv())
        .await
        .expect("tunnel.deleted должен прочитать интерфейсы");
    let state_after_del = h.get(STATE_PATH).await;
    assert_eq!(wan.calls().len(), wan_before_del);
    assert_eq!(state_after_del.body["status"]["upstreamStatus"], "ok");

    // 4. Смена `instance_id` строго МЕЖДУ `GET /tunnels` и `GET /ndms/interfaces` отклоняет
    // разорванное чтение с 503 `telegram.core_state_stale`, а следующее чтение на новом `instance_id` успешно.
    let inject_once = Arc::new(AtomicBool::new(true));
    let fake_for_hook = h.fake.clone();
    let flag_for_hook = Arc::clone(&inject_once);
    h.fake.on("GET", "/tunnels", move |_| {
        if flag_for_hook.swap(false, Ordering::SeqCst) {
            fake_for_hook.emit(CoreEvent::Connected {
                core_version: VERSION.to_owned(),
                instance_id: "inst-rotated-mid-fetch".to_owned(),
            });
        }
    });
    let torn = h.get("/api/m/telegram/egress").await;
    assert_eq!(
        (torn.status, error_code(&torn)),
        (503, "telegram.core_state_stale"),
        "разорванное чтение при смене instance_id между GET должно быть отклонено: {:?}",
        torn.body
    );
    let consistent = h.get("/api/m/telegram/egress").await;
    assert_eq!(consistent.status, 200, "{:?}", consistent.body);

    assert_eq!(running.stop().await, exit::OK);

    // 5. Fail-closed старт при stale-состоянии настроенного туннеля (код 78 без POST /ready).
    let h2 = H::new("b12-stale-start").await;
    h2.stage_mtproto();
    h2.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([sample_core_tunnel_json("t-aaaaaa", "Wireguard0", "wg0", "running", true, None)]),
    );
    h2.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([sample_core_iface_json("Wireguard0", "wg0", true, "10.9.0.2")]),
    );
    let ports2 = distinct_free_ports(4);
    let raw_cfg = json!({
        "schema": 1,
        "enabled": true,
        "scenario": "dual",
        "publicHostname": "proxy.example.com",
        "directHost": "127.0.0.1",
        "directPort": ports2[2],
        "backend": format!("127.0.0.1:{}", ports2[3]),
        "upstreamDevice": "t-aaaaaa",
        "endpoints": [{
            "id": "primary",
            "hostname": "proxy.example.com",
            "listenPort": ports2[0],
            "adminPort": ports2[1],
            "preset": "static_ip",
            "isCdn": false,
            "enabled": true,
            "externalBackend": false
        }]
    });
    std::fs::write(h2.data(), raw_cfg.to_string()).unwrap();
    std::fs::set_permissions(h2.data(), std::fs::Permissions::from_mode(0o600)).unwrap();

    let running2 = h2.spawn();
    let code = running2.task.await.unwrap();
    assert_eq!(code, exit::CONFIG);
    assert!(!h2.fake.requests().iter().any(|r| r.method == "POST" && r.path == "/ready"));
    drop(mock_dc);
}

// B13: активная B36-диагностика через API (`POST /action check_upstreams` и `POST /wizard/verify`),
// включая реальный loopback SOCKS5 (ok / degraded / interface_down) и пустой список интерфейсов ядра.
#[tokio::test]
async fn b13_b36_diagnosis_via_api_direct_and_socks5_loopback() {
    use std::sync::atomic::{AtomicBool, Ordering};

    // Локальный имитатор Telegram DC (loopback, без внешней сети).
    let mock_dc = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let mock_dc_addr = mock_dc.local_addr().unwrap();

    // Локальный имитатор SOCKS5-сервера (RFC 1928, no-auth), управляемый флагом `allow_connect`.
    let socks_listener = TcpListener::bind(("127.0.0.1", 0)).unwrap();
    let socks_addr = socks_listener.local_addr().unwrap();
    let allow_connect = Arc::new(AtomicBool::new(true));
    let stop_socks = Arc::new(AtomicBool::new(false));
    let allow_flag = Arc::clone(&allow_connect);
    let stop_flag = Arc::clone(&stop_socks);
    let socks_thread = std::thread::spawn(move || {
        while !stop_flag.load(Ordering::SeqCst) {
            match socks_listener.accept() {
                Ok((mut stream, _)) => {
                    if stop_flag.load(Ordering::SeqCst) {
                        break;
                    }
                    let _ = stream.set_read_timeout(Some(Duration::from_secs(2)));
                    let _ = stream.set_write_timeout(Some(Duration::from_secs(2)));
                    let mut greeting = [0u8; 3];
                    if stream.read_exact(&mut greeting).is_err() || greeting[0] != 0x05 {
                        continue;
                    }
                    let _ = stream.write_all(&[0x05, 0x00]);
                    let mut req_hdr = [0u8; 4];
                    if stream.read_exact(&mut req_hdr).is_err() {
                        continue;
                    }
                    // IPv4 (0x01): 4 байта IP + 2 байта порта.
                    if req_hdr[3] == 0x01 {
                        let mut addr_buf = [0u8; 6];
                        if stream.read_exact(&mut addr_buf).is_err() {
                            continue;
                        }
                    }
                    if allow_flag.load(Ordering::SeqCst) {
                        let _ = stream.write_all(&[0x05, 0x00, 0x00, 0x01, 127, 0, 0, 1, 0, 80]);
                    } else {
                        let _ = stream.write_all(&[0x05, 0x05, 0x00, 0x01, 0, 0, 0, 0, 0, 0]);
                    }
                }
                Err(_) => break,
            }
        }
    });

    let h = H::new("b13-b36").await;
    h.stage_mtproto();
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([sample_core_iface_json("ISP", "eth3", true, "203.0.113.10")]),
    );

    let prober = Arc::new(SystemUpstreamHealthProber::with_target(mock_dc_addr));
    let wan = FakeWanController::new(false);
    let running = h.started_with_deps(wan, prober).await;
    let ports = distinct_free_ports(4);
    let (web_port, admin_port, direct_port, raw_port) = (ports[0], ports[1], ports[2], ports[3]);

    // 1. Настройка SOCKS5: пассивная оценка НЕ должна ложно отдавать `ok` до активной пробы B36.
    let put_socks = h
        .put_config(json!({
            "enabled": true,
            "scenario": "dual",
            "publicHostname": "proxy.example.com",
            "directHost": "127.0.0.1",
            "directPort": direct_port,
            "backend": format!("127.0.0.1:{raw_port}"),
            "upstreams": [{
                "id": "s1",
                "kind": "socks5",
                "device": "",
                "address": socks_addr.to_string(),
                "username": "",
                "weight": 1,
                "enabled": true
            }],
            "endpoints": [{
                "id": "primary",
                "hostname": "proxy.example.com",
                "listenPort": web_port,
                "adminPort": admin_port,
                "preset": "static_ip",
                "isCdn": false,
                "enabled": true,
                "externalBackend": false
            }]
        }))
        .await;
    assert_eq!(put_socks.status, 200, "{:?}", put_socks.body);
    assert_eq!(
        h.get(STATE_PATH).await.body["status"]["upstreamStatus"],
        "degraded",
        "непроверенный SOCKS5 не должен ложно считаться ok"
    );

    // 2. Активная B36-проба через `POST /action {"action":"check_upstreams"}` подтверждает DC через SOCKS5 -> `ok`.
    let checked_ok = h.post(ACTION_PATH, json!({"action": "check_upstreams"})).await;
    assert_eq!(checked_ok.status, 200, "{:?}", checked_ok.body);
    assert_eq!(checked_ok.body["upstreamStatus"], "ok");
    let verify_ok = h.post("/api/m/telegram/wizard/verify", json!({})).await;
    assert_eq!(verify_ok.status, 200);
    assert!(
        verify_ok.body["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "upstream_health" && c["status"] == "ok"),
        "{:?}",
        verify_ok.body
    );

    // 3. SOCKS5 принимает TCP, но отклоняет CONNECT к DC -> `degraded` (warning в verify).
    allow_connect.store(false, Ordering::SeqCst);
    let checked_deg = h.post(ACTION_PATH, json!({"action": "check_upstreams"})).await;
    assert_eq!(checked_deg.status, 200, "{:?}", checked_deg.body);
    assert_eq!(checked_deg.body["upstreamStatus"], "degraded");
    let verify_deg = h.post("/api/m/telegram/wizard/verify", json!({})).await;
    assert!(
        verify_deg.body["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "upstream_health" && c["status"] == "warning"),
        "{:?}",
        verify_deg.body
    );

    // 4. Недоступный TCP-порт SOCKS5 -> `interface_down` (blocked в verify).
    let closed_port = free_port();
    let put_dead_socks = h
        .put_config(json!({
            "upstreams": [{
                "id": "s1",
                "kind": "socks5",
                "device": "",
                "address": format!("127.0.0.1:{closed_port}"),
                "username": "",
                "weight": 1,
                "enabled": true
            }]
        }))
        .await;
    assert_eq!(put_dead_socks.status, 200, "{:?}", put_dead_socks.body);
    let verify_down = h.post("/api/m/telegram/wizard/verify", json!({})).await;
    assert!(
        verify_down.body["checks"]
            .as_array()
            .unwrap()
            .iter()
            .any(|c| c["id"] == "upstream_health" && c["status"] == "blocked"),
        "{:?}",
        verify_down.body
    );
    assert_eq!(h.get(STATE_PATH).await.body["status"]["upstreamStatus"], "interface_down");

    // 5. Прямой канал без `device` при ПУСТОМ списке интерфейсов ядра (`[]`) -> `interface_down`, а не `ok`.
    h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    let put_direct = h
        .put_config(json!({
            "upstreams": [],
            "upstreamDevice": ""
        }))
        .await;
    assert_eq!(put_direct.status, 200, "{:?}", put_direct.body);
    assert_eq!(h.get(STATE_PATH).await.body["status"]["upstreamStatus"], "interface_down");
    let checked_empty = h.post(ACTION_PATH, json!({"action": "check_upstreams"})).await;
    assert_eq!(checked_empty.status, 200);
    assert_eq!(checked_empty.body["upstreamStatus"], "interface_down");

    // После появления рабочего интерфейса активная проба к loopback DC снова возвращает `ok`.
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([sample_core_iface_json("ISP", "eth3", true, "203.0.113.10")]),
    );
    let checked_recovered = h.post(ACTION_PATH, json!({"action": "check_upstreams"})).await;
    assert_eq!(checked_recovered.status, 200);
    assert_eq!(checked_recovered.body["upstreamStatus"], "ok");

    stop_socks.store(true, Ordering::SeqCst);
    let _ = TcpStream::connect(socks_addr);
    let _ = socks_thread.join();
    assert_eq!(running.stop().await, exit::OK);
    drop(mock_dc);
}

// Печать в src/ разрешена только через log.rs (AGENTS.md, MODULES.md §1).
#[test]
fn telegram_prints_only_via_log() {
    let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let forbidden = ["println", "eprintln", "print", "eprint", "dbg"];
    let mut checked = 0usize;
    for entry in std::fs::read_dir(&src).unwrap() {
        let path = entry.unwrap().path();
        if path.extension().is_some_and(|ext| ext == "rs") && !path.ends_with("log.rs") {
            let content = std::fs::read_to_string(&path).unwrap();
            let found: Vec<&str> = forbidden
                .into_iter()
                .filter(|name| content.contains(&format!("{name}!(")))
                .collect();
            assert_eq!(found, Vec::<&str>::new(), "{}", path.display());
            checked += 1;
        }
    }
    assert!(checked >= 20, "ожидались исходники модуля, проверено {checked}");
}

// MODULES.md §4: хук uninstall идемпотентно вызывает снятие WAN-файрвола и возвращает 0 при успехе / 1 при ошибке.
#[test]
fn uninstall_hook_calls_wan_teardown_and_propagates_failure() {
    struct FailCloseWan;
    impl WanFirewallController for FailCloseWan {
        fn sync_direct_wan(
            &self,
            _desired_port: Option<u16>,
        ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
            Err(WanFirewallError::CleanupFailed {
                details: "iptables failed".to_owned(),
            })
        }
        fn inspect(&self, _port: u16) -> Result<DirectWanFirewallState, WanFirewallError> {
            Ok(DirectWanFirewallState::Unknown)
        }
    }

    let ok_wan = FakeWanController::new(false);
    assert_eq!(module::uninstall_with_wan_firewall(|_| None, ok_wan.as_ref()), exit::OK);
    assert_eq!(ok_wan.calls(), vec![None]);

    awgm_proto::log::take_lines();
    assert_eq!(module::uninstall_with_wan_firewall(|_| None, &FailCloseWan), 1);
    let lines = awgm_proto::log::take_lines();
    assert!(
        lines.iter().any(|line| line.starts_with("E ") && line.contains("uninstall:")),
        "{lines:?}"
    );
}

// B80, #1489: внешний бэкенд на первом домене не мешает статусу webProxyOnline/running
// и проверке wizard/verify, при этом второй встроенный домен продолжает обслуживаться.
#[tokio::test]
async fn b80_primary_external_backend_reports_web_online_and_running() {
    let h = H::new("b80-ext-primary").await;
    h.stage_mtproto();

    let ports = distinct_free_ports(4);
    let (ext_port, emb_web_port, emb_admin_port, raw_port) = (ports[0], ports[1], ports[2], ports[3]);
    let running = h.started().await;

    let created = h
        .post(ACTION_PATH, json!({"action": "create_user", "remark": "ExtUser"}))
        .await;
    assert_eq!(created.status, 200, "{:?}", created.body);

    // 1. Первый домен — externalBackend, второй — встроенный.
    let put = h
        .put_config(json!({
            "enabled": true,
            "scenario": "cdn_http",
            "publicHostname": "ext.example.com",
            "backend": format!("127.0.0.1:{raw_port}"),
            "endpoints": [
                {
                    "id": "ep-1",
                    "hostname": "ext.example.com",
                    "listenPort": ext_port,
                    "adminPort": 0,
                    "preset": "cdn_static",
                    "isCdn": true,
                    "enabled": true,
                    "externalBackend": true
                },
                {
                    "id": "ep-2",
                    "hostname": "emb.example.com",
                    "listenPort": emb_web_port,
                    "adminPort": emb_admin_port,
                    "preset": "static_ip",
                    "isCdn": false,
                    "enabled": true,
                    "externalBackend": false
                }
            ]
        }))
        .await;
    assert_eq!(put.status, 200, "{:?}", put.body);

    let st = h.get(STATE_PATH).await;
    assert_eq!(st.status, 200, "{:?}", st.body);
    assert_eq!(st.body["status"]["webProxyOnline"], true, "{:?}", st.body);
    assert_eq!(st.body["status"]["running"], true, "{:?}", st.body);
    assert_eq!(st.body["transport"]["webTproxy"], "listening", "{:?}", st.body);
    assert!(TcpStream::connect(("127.0.0.1", emb_web_port)).is_ok());

    let verify = h.post("/api/m/telegram/wizard/verify", json!({})).await;
    assert_eq!(verify.status, 200, "{:?}", verify.body);
    let web_check = verify.body["checks"]
        .as_array()
        .unwrap()
        .iter()
        .find(|c| c["id"] == "web_tproxy_listener")
        .expect("web_tproxy_listener check");
    assert_eq!(web_check["status"], "ok", "{:?}", verify.body);

    // 2. Только внешний бэкенд на первом домене (без встроенных доменов).
    let put_only_ext = h
        .put_config(json!({
            "endpoints": [{
                "id": "ep-1",
                "hostname": "ext.example.com",
                "listenPort": ext_port,
                "adminPort": 0,
                "preset": "cdn_static",
                "isCdn": true,
                "enabled": true,
                "externalBackend": true
            }]
        }))
        .await;
    assert_eq!(put_only_ext.status, 200, "{:?}", put_only_ext.body);
    let st2 = h.get(STATE_PATH).await;
    assert_eq!(st2.body["status"]["webProxyOnline"], true, "{:?}", st2.body);
    assert_eq!(st2.body["status"]["running"], true, "{:?}", st2.body);
    assert_eq!(st2.body["transport"]["webTproxy"], "listening", "{:?}", st2.body);

    assert_eq!(running.stop().await, exit::OK);
}
