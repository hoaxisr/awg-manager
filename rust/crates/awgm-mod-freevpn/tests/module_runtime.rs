//! Интеграционные тесты запускаемого модуля `freevpn` с реальным `FakeCore`,
//! Unix-сокетом и фейковым `awgm-fetch` (MODULES.md §0–§5, все требования PR #1487).

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::api::{RESOURCE_STATE, STREAM_FIND_JUNK, STREAM_GET_WARP, STREAM_SCAN};
use awgm_mod_freevpn::data::{DATA_SCHEMA_VERSION, ModuleData, PendingCreate, Place};
use awgm_mod_freevpn::fetch::FetchRoute;
use awgm_mod_freevpn::get_warp::{WAITS, Waits};
use awgm_mod_freevpn::module::{NAME, run, run_with};
use awgm_mod_freevpn::runtime::iface_ipv4;
use awgm_mod_freevpn::warp::{
    API_BASE_ALT, API_BASE_PRIMARY, TargetMode, TokenOrigin, TunnelAccount, WARP_PEER_PUBLIC_KEY,
    WarpAccount,
};
use awgm_mod_freevpn::warp_http::WARP_API_TIMEOUT_SEC;
use awgm_proto::check::CheckEvent;
use awgm_proto::events::CoreEvent;
use awgm_proto::manifest::{
    Capability, Executor, L10n, Manifest, MenuItem, Section, ShellSection, stamp,
};
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::tunnel::{NDMS_SILENT, TunnelId};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev, exit};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::{Notify, mpsc, oneshot};
use tokio::task::JoinHandle;

struct H {
    d: TmpDir,
    fake: FakeCore,
    env: HashMap<&'static str, String>,
    /// Адреса интерфейсов роутера, какими их видит модуль.
    iface_ipv4: Arc<Mutex<Vec<String>>>,
    /// Сроки «Получить WARP» после записи туннеля.
    waits: Waits,
    /// Как `live_core` поступает с записью туннеля.
    core_mode: Arc<Mutex<CoreMode>>,
    /// Туннели `live_core`.
    tunnels: Arc<Mutex<Value>>,
}

#[derive(Clone, Copy, Default, PartialEq)]
enum CoreMode {
    #[default]
    Live,
    /// Применяет молча: `tunnel.changed` не уходит.
    NoEvents,
    /// Запись принята, но не применена: в `peer` она есть, `endpoint`, `state` и рукопожатие
    /// прежние, `tunnel.changed` не уходит.
    Accepts,
    /// Отвергает: туннели прежние.
    Refuses,
    /// Запись принята, а шаг туннеля отказал: `state: error` с причиной и `tunnel.changed`; `endpoint`
    /// прежний. `applied` — устройство уже на новом сервере, не встал маршрут до него: `stale` снят.
    /// Запись вернули к прежней — ждать нечего.
    Fails { applied: bool },
}

/// Причина отказа шага туннеля, как её отдаёт ядро.
const CORE_REFUSAL: &str = "NDMS отказал: unable to find interface";

struct Running {
    task: JoinHandle<u8>,
    stop: oneshot::Sender<()>,
}

const TEST_WAIT_TIMEOUT: Duration = Duration::from_secs(10);

async fn recv_timeout<T>(rx: &mut mpsc::UnboundedReceiver<T>, what: &str) -> T {
    tokio::time::timeout(TEST_WAIT_TIMEOUT, rx.recv())
        .await
        .unwrap_or_else(|_| panic!("таймаут ожидания: {what}"))
        .unwrap_or_else(|| panic!("канал закрыт при ожидании: {what}"))
}

impl Running {
    async fn stop(self) -> u8 {
        let _ = self.stop.send(());
        tokio::time::timeout(TEST_WAIT_TIMEOUT, self.task)
            .await
            .expect("таймаут остановки модуля")
            .unwrap()
    }
}

/// Канал уведомлений от фейкового `awgm-fetch` через POSIX FIFO (без sleep/polling).
struct FifoTap {
    rx: mpsc::UnboundedReceiver<String>,
    wake_eof: Option<std::fs::File>,
    reader: Option<std::thread::JoinHandle<()>>,
}

impl FifoTap {
    fn new(fifo_path: &Path) -> Self {
        let status = Command::new("mkfifo")
            .arg(fifo_path)
            .status()
            .expect("mkfifo");
        assert!(status.success(), "mkfifo failed");
        let rw = OpenOptions::new()
            .read(true)
            .write(true)
            .open(fifo_path)
            .expect("open fifo O_RDWR");
        let wake_eof = rw.try_clone().expect("clone fifo fd");
        let (tx, rx) = mpsc::unbounded_channel();
        let reader = std::thread::spawn(move || {
            let br = BufReader::new(rw);
            for line in br.lines() {
                match line {
                    Ok(l) if l == "__DONE__" => break,
                    Ok(l) => {
                        if tx.send(l).is_err() {
                            break;
                        }
                    }
                    Err(_) => break,
                }
            }
        });
        Self {
            rx,
            wake_eof: Some(wake_eof),
            reader: Some(reader),
        }
    }

    async fn next_request(&mut self) -> Value {
        let line = recv_timeout(&mut self.rx, "запрос к фейковому awgm-fetch").await;
        serde_json::from_str(&line).expect("JSON-строка запроса awgm-fetch")
    }
}

impl Drop for FifoTap {
    fn drop(&mut self) {
        if let Some(mut f) = self.wake_eof.take() {
            let _ = f.write_all(b"__DONE__\n");
            let _ = f.flush();
        }
        if let Some(handle) = self.reader.take() {
            let _ = handle.join();
        }
    }
}

/// Управляемый фейковый `awgm-fetch` с двусторонним FIFO для HTTP-тестов (в т.ч. паузы и обрыва).
struct FetchServer {
    calls: Arc<Mutex<Vec<Value>>>,
    wake_req: Option<std::fs::File>,
    worker: Option<std::thread::JoinHandle<()>>,
}

impl FetchServer {
    fn install<F>(h: &mut H, responder: F) -> Self
    where
        F: Fn(&Value) -> (u16, String) + Send + Sync + 'static,
    {
        static NEXT_FS_ID: AtomicUsize = AtomicUsize::new(1);
        let id = NEXT_FS_ID.fetch_add(1, Ordering::Relaxed);
        let base_dir = h.d.join(format!("fs-{id}"));
        std::fs::create_dir(&base_dir).unwrap();
        let req_fifo = base_dir.join("req.fifo");
        let resp_fifo = base_dir.join("resp.fifo");
        for fifo in [&req_fifo, &resp_fifo] {
            let status = Command::new("mkfifo").arg(fifo).status().expect("mkfifo");
            assert!(status.success(), "mkfifo failed");
        }
        let req_rw = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&req_fifo)
            .expect("open req.fifo");
        let wake_req = req_rw.try_clone().expect("clone req.fifo");
        let mut resp_rw = OpenOptions::new()
            .read(true)
            .write(true)
            .open(&resp_fifo)
            .expect("open resp.fifo");

        h.install_fake_fetch_named(
            &format!("fake-fetch-{id}.sh"),
            &format!(
                "#!/bin/sh\n\
                 IFS= read -r line\n\
                 printf '%s\\n' \"$line\" > '{}'\n\
                 IFS= read -r rfile < '{}'\n\
                 cat \"$rfile\"\n",
                req_fifo.display(),
                resp_fifo.display()
            ),
        );

        let reply_dir = base_dir.join("replies");
        std::fs::create_dir(&reply_dir).unwrap();
        let calls = Arc::new(Mutex::new(Vec::new()));
        let calls_in = calls.clone();
        let seq = AtomicUsize::new(1);

        let worker = std::thread::spawn(move || {
            let br = BufReader::new(req_rw);
            for line in br.lines() {
                let Ok(line) = line else { break };
                if line == "__DONE__" {
                    break;
                }
                let req: Value = serde_json::from_str(&line).expect("HttpRequest JSON");
                calls_in.lock().unwrap().push(req.clone());
                let (status, body) = responder(&req);
                let n = seq.fetch_add(1, Ordering::Relaxed);
                let rfile = reply_dir.join(format!("r{n}.out"));
                let head = json!({"status": status, "headers": {}}).to_string();
                std::fs::write(&rfile, format!("{head}\n{body}")).unwrap();
                let _ = writeln!(resp_rw, "{}", rfile.display());
                let _ = resp_rw.flush();
            }
        });

        Self {
            calls,
            wake_req: Some(wake_req),
            worker: Some(worker),
        }
    }

    fn calls(&self) -> Vec<Value> {
        self.calls.lock().unwrap().clone()
    }
}

impl Drop for FetchServer {
    fn drop(&mut self) {
        if let Some(mut f) = self.wake_req.take() {
            let _ = f.write_all(b"__DONE__\n");
            let _ = f.flush();
        }
        if let Some(handle) = self.worker.take() {
            let res = handle.join();
            if !std::thread::panicking() {
                res.expect("поток FetchServer завершился с паникой");
            }
        }
    }
}

/// Прокси перед `FakeCore`: ядро, молчащее на запросы, чья первая строка начинается с `on`.
struct SilentCore {
    on: Arc<Mutex<&'static str>>,
    held: mpsc::UnboundedReceiver<()>,
    release: Arc<Notify>,
}

impl SilentCore {
    fn install(h: &mut H) -> Self {
        let back = h.env[ev::CORE_SOCK].clone();
        let front = h.d.join("front.sock");
        let l = tokio::net::UnixListener::bind(&front).unwrap();
        h.env.insert(ev::CORE_SOCK, front.to_string_lossy().into_owned());
        // До `hold` не совпадает ни с одним запросом.
        let on = Arc::new(Mutex::new("-"));
        let release = Arc::new(Notify::new());
        let (tx, held) = mpsc::unbounded_channel();
        let (on_in, release_in) = (on.clone(), release.clone());
        tokio::spawn(async move {
            while let Ok((mut c, _)) = l.accept().await {
                let (on, release, tx) = (on_in.clone(), release_in.clone(), tx.clone());
                let back = back.clone();
                tokio::spawn(async move {
                    let mut buf = vec![0u8; 64 * 1024];
                    let n = c.read(&mut buf).await.unwrap();
                    let prefix = on.lock().unwrap().as_bytes();
                    if buf[..n].starts_with(prefix) {
                        let _ = tx.send(());
                        release.notified().await;
                    }
                    let mut b = tokio::net::UnixStream::connect(&back).await.unwrap();
                    b.write_all(&buf[..n]).await.unwrap();
                    let _ = tokio::io::copy_bidirectional(&mut c, &mut b).await;
                });
            }
        });
        Self { on, held, release }
    }

    fn hold(&self, prefix: &'static str) {
        *self.on.lock().unwrap() = prefix;
    }
}

impl H {
    async fn new(name: &str) -> H {
        let d = TmpDir::new(name);
        std::fs::create_dir(d.join("data")).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        let p = |s: &str| d.join(s).to_string_lossy().into_owned();
        let env = HashMap::from([
            (ev::CORE_SOCK, p("c.sock")),
            (ev::MODULE_SOCK, p("m.sock")),
            (ev::MODULE_DIR, p("mod")),
            (ev::DATA_FILE, p("data/freevpn.json")),
            (ev::RUN_DIR, p("run")),
            (ev::CORE_VERSION, VERSION.to_owned()),
        ]);
        H {
            d,
            fake,
            env,
            iface_ipv4: Arc::default(),
            waits: WAITS,
            core_mode: Arc::default(),
            tunnels: Arc::default(),
        }
    }

    fn data(&self) -> PathBuf {
        self.d.join("data/freevpn.json")
    }

    fn sock(&self) -> PathBuf {
        self.d.join("m.sock")
    }

    /// Исполняемый файл пишет `install`: дескриптор записи этого процесса попал бы в чужой `fork`
    /// параллельного теста и дал бы ETXTBSY при запуске.
    fn install_fake_fetch(&mut self, script_body: &str) -> PathBuf {
        self.install_fake_fetch_named("fake-fetch.sh", script_body)
    }

    fn install_fake_fetch_named(&mut self, file_name: &str, script_body: &str) -> PathBuf {
        let src = self.d.join(format!("{file_name}.src"));
        let path = self.d.join(file_name);
        std::fs::write(&src, script_body).unwrap();
        let status = Command::new("install")
            .arg("-m755")
            .arg(&src)
            .arg(&path)
            .status()
            .expect("install -m755");
        assert!(status.success(), "install -m755 failed");
        self.env
            .insert(ev::FETCH, path.to_string_lossy().into_owned());
        path
    }

    fn install_fake_warpscout(&self, script_body: &str) -> PathBuf {
        let bin_dir = self.d.join("mod/bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let src = self.d.join("awgm-warpscout.src");
        let path = bin_dir.join("awgm-warpscout");
        std::fs::write(&src, script_body).unwrap();
        let status = Command::new("install")
            .arg("-m755")
            .arg(&src)
            .arg(&path)
            .status()
            .expect("install -m755");
        assert!(status.success(), "install -m755 failed");
        path
    }

    fn spawn(&self) -> Running {
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let ips = self.iface_ipv4.clone();
        let task = tokio::spawn(run_with(
            move |k| env.get(k).cloned(),
            async move {
                let _ = rx.await;
            },
            Arc::new(move || Ok(ips.lock().unwrap().clone())),
            self.waits,
        ));
        Running { task, stop }
    }

    async fn started(&self) -> Running {
        let mut ready = self.hits("POST", "/ready");
        let mut reads = self.hits("GET", "/tunnels");
        let mut m = self.spawn();
        tokio::time::timeout(TEST_WAIT_TIMEOUT, async {
            tokio::select! {
                _ = ready.recv() => {}
                c = &mut m.task => panic!("модуль вышел до ready: {c:?}"),
            }
        })
        .await
        .expect("таймаут запуска модуля до POST /ready");
        // Готовый модуль ещё раз читает туннели: не лежит ли какой (B67).
        while reads.try_recv().is_ok() {}
        recv_timeout(&mut reads, "сверка автоподмены на старте").await;
        m
    }

    fn hits(&self, method: &str, path: &str) -> mpsc::UnboundedReceiver<Recorded> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.fake.on(method, path, move |r| {
            let _ = tx.send(r.clone());
        });
        rx
    }

    async fn call(&self, method: &str, path: &str, version: Option<&str>, body: &str) -> (u16, Value) {
        let s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
            .await
            .unwrap();
        tokio::spawn(conn);
        let mut req = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost")
            .header("content-type", "application/json");
        if let Some(v) = version {
            req = req.header(HEADER_CORE_VERSION, v);
        }
        let resp = tx
            .send_request(req.body(Full::new(Bytes::from(body.to_owned()))).unwrap())
            .await
            .unwrap();
        let status = resp.status().as_u16();
        let b = resp.into_body().collect().await.unwrap().to_bytes();
        (
            status,
            if b.is_empty() {
                Value::Null
            } else {
                serde_json::from_slice(&b).unwrap()
            },
        )
    }

    async fn get(&self, path: &str) -> (u16, Value) {
        self.call("GET", path, Some(VERSION), "").await
    }

    async fn post(&self, path: &str, body: &Value) -> (u16, Value) {
        self.call("POST", path, Some(VERSION), &body.to_string())
            .await
    }

    /// Отправляет сырой HTTP/1.1 POST-запрос и возвращает сокет, чтобы тест мог оборвать его.
    async fn send_and_hold(&self, path: &str, body: &Value) -> tokio::net::UnixStream {
        let mut s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let payload = body.to_string();
        let raw = format!(
            "POST {path} HTTP/1.1\r\n\
             Host: localhost\r\n\
             Content-Type: application/json\r\n\
             {HEADER_CORE_VERSION}: {VERSION}\r\n\
             Content-Length: {}\r\n\
             \r\n\
             {payload}",
            payload.len()
        );
        s.write_all(raw.as_bytes()).await.unwrap();
        s.flush().await.unwrap();
        s
    }
}

fn tunnel_json(id: &str, name: &str, endpoint: &str, created_by: Option<&str>) -> Value {
    let _ = id
        .parse::<TunnelId>()
        .unwrap_or_else(|e| panic!("невалидный TunnelId в фикстуре: {e}"));
    let mut t: Value =
        serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["id"] = json!(id);
    t["name"] = json!(name);
    t["backend"] = json!("kernel");
    t["peer"]["publicKey"] = json!(WARP_PEER_PUBLIC_KEY);
    t["peer"]["endpoint"] = json!(endpoint);
    t["interface"]["addresses"] = json!(["172.16.0.2/32"]);
    if let Some(by) = created_by {
        t["createdBy"] = json!(by);
    } else if let Some(obj) = t.as_object_mut() {
        obj.remove("createdBy");
    }
    set_check(&mut t, "ok", None);
    t["check"]["settings"]["excludeColos"] = json!(["DME", "LED"]);
    t
}

/// Состояние проверки туннеля в ядре; `cause` — у провала.
fn set_check(t: &mut Value, state: &str, cause: Option<&str>) {
    let settings = t["check"]["settings"].clone();
    t["check"] = json!({
        "settings": settings,
        "state": state,
        "fails": if state == "down" { 3 } else { 0 },
        "target": "http://cp.cloudflare.com/cdn-cgi/trace",
        "last": {"at": 1_797_800_000, "ok": cause.is_none()},
    });
    if let Some(cause) = cause {
        t["check"]["last"]["cause"] = json!(cause);
    }
}

/// Правка `check` из тела запроса — по полям, как в ядре.
fn edit_check(t: &mut Value, body: &Value) {
    for (k, v) in body["check"].as_object().into_iter().flatten() {
        t["check"]["settings"][k] = v.clone();
    }
}

fn reg_ok_json(id: &str, token: &str) -> String {
    json!({
        "id": id,
        "token": token,
        "warp_enabled": true,
        "account": {"account_type": "free", "warp_plus": false, "license": ""},
        "config": {
            "client_id": "AQID",
            "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
            "interface": {"addresses": {"v4": "172.16.0.2", "v6": "2606:4700:110::2"}}
        }
    })
    .to_string()
}

fn reg_disabled_json(id: &str, token: &str) -> String {
    json!({
        "id": id,
        "token": token,
        "warp_enabled": false,
        "account": {"account_type": "free", "warp_plus": false, "license": ""},
        "config": {
            "client_id": "AQID",
            "peers": [{"public_key": WARP_PEER_PUBLIC_KEY}],
            "interface": {"addresses": {"v4": "172.16.0.2", "v6": "2606:4700:110::2"}}
        }
    })
    .to_string()
}

fn sample_acct(id: &str, token: &str, seed: [u8; 32]) -> WarpAccount {
    let (priv_k, pub_k) = awgm_mod_freevpn::warp::keypair_from_secret_bytes(seed);
    WarpAccount {
        id: id.to_owned(),
        token: token.to_owned(),
        private_key: priv_k,
        public_key: pub_k,
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: "172.16.0.2".to_owned(),
        address_v6: String::new(),
        client_id: "AQID".to_owned(),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token: true,
        imported: false,
        license: String::new(),
        created_at_unix: 100,
        token_origin: TokenOrigin::Official,
    }
}

fn has_error(lines: &[String], parts: &[&str]) -> bool {
    lines
        .iter()
        .any(|l| l.starts_with("E ") && parts.iter().all(|p| l.contains(p)))
}

async fn wait_event_reason(events_rx: &mut mpsc::UnboundedReceiver<Recorded>, reason: &str) {
    tokio::time::timeout(TEST_WAIT_TIMEOUT, async {
        loop {
            let ev = events_rx.recv().await.expect("событие POST /events");
            if ev.body["reason"] == reason {
                return;
            }
        }
    })
    .await
    .unwrap_or_else(|_| panic!("таймаут ожидания события POST /events reason={reason}"));
}

// Старт (старый сокет снят, 0600, /events -> /tunnels -> /ready),
// файл данных не создаётся до первой записи, SIGTERM выходит с 0 и оставляет сокет.
#[tokio::test]
async fn freevpn_b1_b7_start_order_and_sigterm() {
    let h = H::new("fv-b1").await;
    std::fs::write(h.sock(), b"old").unwrap();
    let (tx, mut seen) = mpsc::unbounded_channel();
    let sock = h.sock();
    h.fake.on("POST", "/ready", move |_| {
        let m = std::fs::metadata(&sock)
            .ok()
            .map(|m| (m.file_type().is_socket(), m.permissions().mode() & 0o777));
        let _ = tx.send(m);
    });
    let m = h.started().await;
    assert_eq!(
        recv_timeout(&mut seen, "POST /ready metadata").await,
        Some((true, 0o600))
    );
    let got: Vec<(String, String)> = h
        .fake
        .requests()
        .into_iter()
        .take(3)
        .map(|r| (r.method, r.path))
        .collect();
    assert_eq!(
        got,
        vec![
            ("GET".into(), "/events".into()),
            ("GET".into(), "/tunnels".into()),
            ("POST".into(), "/ready".into()),
        ]
    );
    assert!(!h.data().exists());
    assert_eq!(m.stop().await, exit::OK);
    assert!(h.sock().exists());
}

// Битый или более новый файл данных -> выход 78, файл не тронут, к ядру не подключается.
#[tokio::test]
async fn freevpn_b8_corrupt_or_newer_data_exits_78_untouched() {
    let h = H::new("fv-b8").await;
    let path = h.data().to_string_lossy().into_owned();
    for (bytes, parts) in [
        (&br#"{"schema":1,"owned":"#[..], vec![path.as_str(), "строка 1"]),
        (br#"{"schema":2}"#, vec![path.as_str(), "schema 2"]),
    ] {
        std::fs::write(h.data(), bytes).unwrap();
        awgm_proto::log::take_lines();
        let get = |k: &str| h.env.get(k).cloned();
        assert_eq!(
            tokio::time::timeout(TEST_WAIT_TIMEOUT, run(get, std::future::pending()))
                .await
                .expect("таймаут выхода exit::CONFIG"),
            exit::CONFIG
        );
        let lines = awgm_proto::log::take_lines();
        assert!(has_error(&lines, &parts), "{lines:?}");
        assert_eq!(std::fs::read(h.data()).unwrap(), bytes);
        assert!(!h.sock().exists());
    }
    assert!(h.fake.requests().is_empty());
}

// Неверная версия ядра -> 409; ready 409 -> 78; ready 500 -> 75; CoreGone -> 75; отказ сведения.
#[tokio::test]
async fn freevpn_b6_b9_b10_version_ready_and_core_gone() {
    let h = H::new("fv-b9").await;
    let m = h.started().await;
    let (s, v) = h.call("GET", "/api/m/freevpn/status", Some("0.0.0"), "").await;
    assert_eq!((s, v["code"].as_str()), (409, Some("version_mismatch")));
    let (s2, v2) = h.call("GET", "/api/m/freevpn/status", None, "").await;
    assert_eq!((s2, v2["code"].as_str()), (409, Some("version_mismatch")));
    h.fake.refuse_events(true);
    h.fake.drop_events();
    assert_eq!(
        tokio::time::timeout(TEST_WAIT_TIMEOUT, m.task)
            .await
            .expect("таймаут выхода после drop_events")
            .unwrap(),
        exit::CORE_GONE
    );

    let h409 = H::new("fv-b10a").await;
    h409.fake.rule(
        "POST",
        "/ready",
        409,
        json!({"code":"version_mismatch","message":"версия"}),
    );
    let m409 = h409.spawn();
    assert_eq!(
        tokio::time::timeout(TEST_WAIT_TIMEOUT, m409.task)
            .await
            .expect("таймаут выхода на ready 409")
            .unwrap(),
        exit::CONFIG
    );

    let h500 = H::new("fv-b10b").await;
    h500.fake.rule(
        "POST",
        "/ready",
        500,
        json!({"code":"internal","message":"сбой"}),
    );
    let m500 = h500.spawn();
    assert_eq!(
        tokio::time::timeout(TEST_WAIT_TIMEOUT, m500.task)
            .await
            .expect("таймаут выхода на ready 500")
            .unwrap(),
        exit::CORE_GONE
    );

    // Сведение на старте: ядро не отдало туннели -> 75; данные не записались -> 78.
    let init = ModuleData {
        owned: vec!["t-gone22".into()],
        ..ModuleData::default()
    };
    for (name, status, mode, code) in [
        ("fv-b10c", 500, 0o700, exit::CORE_GONE),
        ("fv-b10d", 200, 0o500, exit::CONFIG),
    ] {
        let h = H::new(name).await;
        h.fake.rule("GET", "/tunnels", status, json!([]));
        std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
        let dir = h.d.join("data");
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(mode)).unwrap();
        let got = tokio::time::timeout(TEST_WAIT_TIMEOUT, h.spawn().task).await;
        std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
        assert_eq!(got.expect("таймаут выхода на сведении").unwrap(), code, "{name}");
    }
}

// B62: стартовое сведение снимает устаревшие регистрации строго ПОСЛЕ POST /ready
// с использованием актуального `config.warpApiRoute`, событие tunnel.deleted снимает
// регистрацию выделенного туннеля и НЕ трогает основной слот.
#[tokio::test]
async fn freevpn_items_1_2_retire_after_ready_and_on_tunnel_deleted() {
    let mut h = H::new("fv-retire").await;
    let fifo_path = h.d.join("fetch.fifo");
    let mut tap = FifoTap::new(&fifo_path);
    let ready_seen = Arc::new(AtomicBool::new(false));
    let ready_flag = ready_seen.clone();
    h.fake.on("POST", "/ready", move |_| {
        ready_flag.store(true, Ordering::SeqCst);
    });

    h.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" > '{}'\nprintf '{{\"status\":204,\"headers\":{{}}}}\\n'\n",
        fifo_path.display()
    ));

    let primary = sample_acct("primary-keep", "tok-keep", [31u8; 32]);
    let stale = sample_acct("stale-gone", "tok-stale", [32u8; 32]);
    let dedicated = sample_acct("ded-del", "tok-ded", [33u8; 32]);

    let mut initial = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        tunnel_accounts: vec![
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-stalea".into(),
                account: stale,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaaa".into(),
                account: dedicated,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaab".into(),
                account: primary,
            },
        ],
        owned: vec!["t-stalea".into(), "t-aaaaaa".into(), "t-aaaaab".into()],
        ..ModuleData::default()
    };
    initial.config.warp_api_route =
        Some(FetchRoute::new("opkgtun3", &["1.1.1.1".to_owned()]).unwrap());
    std::fs::write(h.data(), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();

    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-aaaaaa", "WARP 1", "162.159.192.1:2408", Some("freevpn")),
            tunnel_json("t-aaaaab", "WARP 2", "162.159.192.2:2408", Some("freevpn")),
        ]),
    );

    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;

    let req1 = tap.next_request().await;
    assert!(
        ready_seen.load(Ordering::SeqCst),
        "запрос к Cloudflare не должен уходить до POST /ready"
    );
    assert_eq!(req1["method"], "DELETE");
    assert_eq!(
        req1["url"],
        "https://api.devices.cloudflare.com/v0a4005/reg/stale-gone"
    );
    assert_eq!(
        req1["interface"], "opkgtun3",
        "фоновая очередь снятия обязана использовать config.warpApiRoute"
    );
    assert_eq!(req1["dns"], json!(["1.1.1.1"]));
    assert_eq!(WARP_API_TIMEOUT_SEC, 15);
    assert_eq!(req1["timeoutSec"], 15);
    wait_event_reason(&mut events_rx, "account_retired").await;

    // Меняем config.warpApiRoute на лету: следующее снятие в очереди обязано взять новый маршрут.
    let (s_cfg, _) = h
        .post(
            "/api/m/freevpn/config",
            &json!({"warpApiRoute": {"ifname": "wg9", "dns": ["9.9.9.9"]}}),
        )
        .await;
    assert_eq!(s_cfg, 200);

    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-aaaaaa".parse::<TunnelId>().unwrap(),
    });
    let req2 = tap.next_request().await;
    assert_eq!(req2["method"], "DELETE");
    assert_eq!(
        req2["url"],
        "https://api.devices.cloudflare.com/v0a4005/reg/ded-del"
    );
    assert_eq!(
        req2["interface"], "wg9",
        "фоновая очередь снятия обязана брать обновлённый config.warpApiRoute"
    );
    assert_eq!(req2["dns"], json!(["9.9.9.9"]));
    wait_event_reason(&mut events_rx, "account_retired").await;

    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-aaaaab".parse::<TunnelId>().unwrap(),
    });
    loop {
        wait_event_reason(&mut events_rx, "tunnel_deleted").await;
        let (_s, st) = h.get("/api/m/freevpn/state").await;
        if st["owned"].as_array().unwrap().is_empty() {
            break;
        }
    }

    let (status, state) = h.get("/api/m/freevpn/state").await;
    assert_eq!(status, 200);
    assert_eq!(state["account"]["id"], "primary-keep");
    assert_eq!(state["owned"], json!([]));
    assert_eq!(state["tunnelAccounts"], json!([]));
    let disk_done: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        disk_done.pending_retire.is_empty(),
        "после подтверждённого DELETE очередь pendingRetire на диске должна быть пуста"
    );
    assert_eq!(m.stop().await, exit::OK);
    assert!(
        tap.rx.try_recv().is_err(),
        "основной слот не должен сниматься"
    );
}

// B18: туннель создан не модулем, но работает на ключе аккаунта — перевыпуск, удаление, повторное
// использование и импорт того же ключа отвечают 409 с именами туннелей, Cloudflare не тронут.
#[tokio::test]
async fn freevpn_b18_key_used_by_foreign_tunnels() {
    let mut h = H::new("fv-foreign-key").await;
    let fs = FetchServer::install(&mut h, |req| {
        assert_eq!(req["method"], "PATCH");
        (204, String::new())
    });
    let acct = sample_acct("prim-fk", "tok-fk", [63u8; 32]);
    let init = ModuleData {
        account: Some(acct.clone()),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let foreign = |id, name, by| {
        let mut t = tunnel_json(id, name, "198.51.100.1:51820", by);
        t["publicKey"] = json!(acct.public_key);
        t
    };
    // Ключ третьего туннеля другой: в отказе его быть не должно.
    let other = tunnel_json("t-other2", "Other", "198.51.100.2:51820", None);
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            foreign("t-manua2", "Manual", None),
            foreign("t-hello2", "Hello", Some("hello")),
            other.clone(),
        ]),
    );
    let m = h.started().await;

    let raw = json!({"id": "imp", "token": "tok-imp", "privateKey": acct.private_key}).to_string();
    for (path, body) in [
        ("account/register", json!({"force": true})),
        ("account/delete", json!({})),
        ("account/import", json!({"raw": raw})),
        (
            "apply",
            json!({"action": "create", "endpoint": "162.159.192.1:2408", "reuseAccount": true}),
        ),
    ] {
        let (status, v) = h.post(&format!("/api/m/freevpn/{path}"), &body).await;
        assert_eq!((status, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{path}: {v}");
        assert_eq!(v["details"], json!({"tunnels": ["Manual", "Hello"]}), "{path}");
    }
    assert!(fs.calls().is_empty());

    // Мешающих туннелей не стало — перевыпуск проходит.
    h.fake.rule("GET", "/tunnels", 200, json!([other]));
    let (status, v) = h
        .post("/api/m/freevpn/account/register", &json!({"force": true}))
        .await;
    assert_eq!(status, 200, "{v}");
    assert_ne!(v["publicKey"], json!(acct.public_key));
    assert_eq!(m.stop().await, exit::OK);
}

// B62: `tunnel.changed` приходит на каждый хук интерфейса — неудавшийся `DELETE` он не повторяет.
#[tokio::test]
async fn freevpn_tunnel_changed_does_not_repeat_failed_delete() {
    let mut h = H::new("fv-no-repeat").await;
    let fs = FetchServer::install(&mut h, |req| {
        assert_eq!(req["method"], "DELETE");
        if req["url"].as_str().unwrap().ends_with("/reg/stuck") {
            (503, "cf down".to_owned())
        } else {
            (204, String::new())
        }
    });
    let init = ModuleData {
        pending_retire: vec![
            sample_acct("stuck", "tok-stuck", [61u8; 32]),
            sample_acct("last", "tok-last", [60u8; 32]),
        ],
        owned: vec!["t-fresh2".into()],
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-fresh2".into(),
            account: sample_acct("fresh", "tok-fresh", [62u8; 32]),
        }],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([tunnel_json("t-fresh2", "WARP", "162.159.192.1:2408", Some("freevpn"))]),
    );
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    // Стартовый проход закончен: снят последний аккаунт списка.
    wait_event_reason(&mut events_rx, "account_retired").await;
    let id = "t-fresh2".parse::<TunnelId>().unwrap();
    for _ in 0..5 {
        h.fake.emit(CoreEvent::TunnelChanged { id: id.clone() });
        wait_event_reason(&mut events_rx, "tunnel_changed").await;
    }

    // Новое снятие: проход идёт по порядку, `fresh` — после `stuck`.
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted { id });
    wait_event_reason(&mut events_rx, "account_retired").await;
    let stuck = fs
        .calls()
        .iter()
        .filter(|c| c["url"].as_str().unwrap().ends_with("/reg/stuck"))
        .count();
    // Старт модуля и удалённый туннель — по запросу на основной и запасной хосты.
    assert_eq!(stuck, 4);
    assert_eq!(m.stop().await, exit::OK);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk.pending_retire.len(), 1);
    assert_eq!(disk.pending_retire[0].id, "stuck");
}

// B8, B62: импорт и создание сами замечают исчезнувший туннель и снимают его регистрацию, не
// дожидаясь `tunnel.deleted`; импорт снимает и прежний аккаунт.
#[tokio::test]
async fn freevpn_import_and_create_retire_stale_registrations() {
    let (new_priv, _) = awgm_mod_freevpn::warp::keypair_from_secret_bytes([57u8; 32]);
    let raw = json!({"id": "imp-new", "token": "tok-imp", "privateKey": new_priv}).to_string();
    let create =
        json!({"action": "create", "endpoint": "162.159.192.1:2408", "reuseAccount": true});
    for (n, path, body, gone) in [
        (0, "account/import", json!({"raw": raw}), vec!["ded", "prim"]),
        (1, "apply", create, vec!["ded"]),
    ] {
        let mut h = H::new(&format!("fv-stale-{n}")).await;
        let fs = FetchServer::install(&mut h, |req| {
            assert_eq!(req["method"], "DELETE");
            (204, String::new())
        });
        let init = ModuleData {
            account: Some(sample_acct("prim", "tok-prim", [58u8; 32])),
            owned: vec!["t-stale2".into()],
            tunnel_accounts: vec![TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-stale2".into(),
                account: sample_acct("ded", "tok-ded", [59u8; 32]),
            }],
            ..ModuleData::default()
        };
        std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
        let live = tunnel_json("t-stale2", "WARP", "162.159.192.1:2408", Some("freevpn"));
        h.fake.rule("GET", "/tunnels", 200, json!([live]));
        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-newaa2"}));
        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;

        h.fake.rule("GET", "/tunnels", 200, json!([]));
        let (status, v) = h.post(&format!("/api/m/freevpn/{path}"), &body).await;
        assert_eq!(status, 200, "{path}: {v}");
        for _ in &gone {
            wait_event_reason(&mut events_rx, "account_retired").await;
        }
        assert_eq!(m.stop().await, exit::OK);
        let deleted: Vec<String> = fs
            .calls()
            .iter()
            .map(|c| c["url"].as_str().unwrap().rsplit('/').next().unwrap().to_owned())
            .collect();
        assert_eq!(deleted, gone, "{path}");
    }
}

// B60: остановка отменяет запрос к Cloudflare раньше, чем ждёт закрытия сокета, — операция, которая
// его начала, модуль не держит.
#[tokio::test]
async fn freevpn_stop_cancels_cloudflare_request_of_open_operation() {
    let mut h = H::new("fv-stop-cancel").await;
    let (entered_tx, mut entered) = mpsc::unbounded_channel();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(gate);
    let _fs = FetchServer::install(&mut h, move |_| {
        entered_tx.send(()).unwrap();
        // Дольше срока остановки в тесте: ответ модулю помочь не должен.
        let _ = gate.lock().unwrap().recv_timeout(3 * TEST_WAIT_TIMEOUT);
        (503, String::new())
    });
    let m = h.started().await;
    let client = h
        .send_and_hold("/api/m/freevpn/account/register", &json!({}))
        .await;
    recv_timeout(&mut entered, "POST /reg").await;
    assert_eq!(m.stop().await, exit::OK);
    drop(client);
    release.send(()).unwrap();
}

// B63: `tunnel.deleted`, пришедший следом за `tunnel.changed`, не теряется при склейке событий.
#[tokio::test]
async fn freevpn_deleted_right_after_changed_is_not_lost() {
    let mut h = H::new("fv-changed-deleted").await;
    let fs = FetchServer::install(&mut h, |_| (204, String::new()));
    let held = sample_acct("held", "tok-h", [90u8; 32]);
    let init = ModuleData {
        pending_retire: vec![held.clone()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let mut manual = tunnel_json("t-manua2", "Manual", "198.51.100.1:51820", None);
    manual["publicKey"] = json!(held.public_key);
    h.fake.rule("GET", "/tunnels", 200, json!([manual]));
    let mut reads = h.hits("GET", "/tunnels");
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    // Сведение на старте и первый проход: запись удержана.
    for _ in 0..2 {
        recv_timeout(&mut reads, "GET /tunnels на старте").await;
    }
    wait_event_reason(&mut events_rx, "ready").await;

    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let id: TunnelId = "t-manua2".parse().unwrap();
    h.fake.emit(CoreEvent::TunnelChanged { id: id.clone() });
    h.fake.emit(CoreEvent::TunnelChanged { id: id.clone() });
    h.fake.emit(CoreEvent::TunnelDeleted { id });
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(fs.calls().len(), 1);
}

// B62: создание и правка туннеля будят снятие своим маршрутом.
#[tokio::test]
async fn freevpn_apply_retires_via_request_route() {
    for action in ["create", "swap"] {
        apply_retires_via_request_route(action).await;
    }
}

async fn apply_retires_via_request_route(action: &str) {
    let mut h = H::new(&format!("fv-{action}-route")).await;
    // Cloudflare доступен только через wg0.
    let fs = FetchServer::install(&mut h, |req| {
        if req["interface"] == "wg0" {
            (204, String::new())
        } else {
            (503, String::new())
        }
    });
    let init = ModuleData {
        account: Some(sample_acct("prim", "tok-prim", [91u8; 32])),
        pending_retire: vec![sample_acct("stuck", "tok-s", [92u8; 32])],
        owned: vec!["t-ownaa2".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let own = tunnel_json("t-ownaa2", "WARP", "162.159.192.9:2408", Some("freevpn"));
    h.fake.rule("GET", "/tunnels", 200, json!([own]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-newaa2"}));
    h.fake.rule("PUT", "/tunnels/t-ownaa2", 204, Value::Null);
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    let body = json!({
        "action": action, "endpoint": "162.159.192.1:2408", "reuseAccount": true,
        "targetId": "t-ownaa2", "ifname": "wg0", "dns": ["1.1.1.1"],
    });
    let (status, v) = h.post("/api/m/freevpn/apply", &body).await;
    assert_eq!(status, 200, "{action}: {v}");
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(m.stop().await, exit::OK);
    assert!(fs.calls().last().unwrap()["url"].as_str().unwrap().ends_with("/reg/stuck"));
}

// B62: снятие идёт маршрутом запроса, даже если запрос пришёл между готовностью модуля и ответом
// ядра на `/ready` — раньше запуска снятия.
#[tokio::test]
async fn freevpn_request_route_survives_ready_window() {
    let mut h = H::new("fv-ready-route").await;
    let fs = FetchServer::install(&mut h, |_| (204, String::new()));
    let mut core = SilentCore::install(&mut h);
    core.hold("POST /ready");
    let init = ModuleData {
        account: Some(sample_acct("prim", "tok-prim", [84u8; 32])),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let mut events_rx = h.hits("POST", "/events");
    let m = h.spawn();
    recv_timeout(&mut core.held, "POST /ready").await;

    let route = json!({"ifname": "wg0", "dns": ["1.1.1.1"]});
    let (status, v) = h.post("/api/m/freevpn/account/delete", &route).await;
    assert_eq!(status, 200, "{v}");
    assert!(fs.calls().is_empty(), "снятие раньше ответа на /ready");
    core.release.notify_one();
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(m.stop().await, exit::OK);
    let calls = fs.calls();
    assert_eq!(calls.len(), 1, "{calls:?}");
    assert_eq!(calls[0]["interface"], "wg0");
}

// B62: остаток неудачной регистрации снимается маршрутом той операции, что его нашла; отклонённый
// импорт снятие ждущих не будит, но найденный им остаток — будит.
#[tokio::test]
async fn freevpn_leftover_registration_retired_via_request_route() {
    let route = json!({"ifname": "wg0", "dns": ["1.1.1.1"]});
    for (n, (path, body, want, iface)) in [
        ("register", route.clone(), 200, json!("wg0")),
        ("delete", route, 200, json!("wg0")),
        ("import", json!({"raw": "мусор"}), 400, Value::Null),
    ]
    .into_iter()
    .enumerate()
    {
        let mut h = H::new(&format!("fv-leftover-{n}")).await;
        let broken = Arc::new(AtomicBool::new(true));
        let broken_in = broken.clone();
        let fs = FetchServer::install(&mut h, move |req| {
            let broken = broken_in.load(Ordering::SeqCst);
            match (req["method"].as_str().unwrap(), broken) {
                ("POST", true) => (200, reg_disabled_json("left", "tok-left")),
                ("POST", false) => (200, reg_ok_json("good", "tok-good")),
                ("PATCH", _) => (400, String::new()),
                (_, true) => (503, String::new()),
                (_, false) => (204, String::new()),
            }
        });
        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let (status, _) = h.post("/api/m/freevpn/account/register", &json!({})).await;
        assert_ne!(status, 200);
        let disk: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk.pending_register.as_ref().unwrap().id, "left");

        broken.store(false, Ordering::SeqCst);
        let before = fs.calls().len();
        let (status, v) = h.post(&format!("/api/m/freevpn/account/{path}"), &body).await;
        assert_eq!(status, want, "{path}: {v}");
        wait_event_reason(&mut events_rx, "account_retired").await;
        assert_eq!(m.stop().await, exit::OK);
        let deletes: Vec<Value> = fs.calls()[before..]
            .iter()
            .filter(|c| c["method"] == "DELETE")
            .map(|c| c["interface"].clone())
            .collect();
        assert_eq!(deletes, [iface], "{path}");
    }
}

// Остановка не ждёт ответа ядра: оно молчит на запрос снятия, сведения, HTTP-операции или события.
#[tokio::test]
async fn freevpn_stop_does_not_wait_for_silent_core() {
    for (n, (request, trigger)) in [
        ("GET /tunnels", "tunnel.deleted"),
        ("GET /tunnels", "tunnel.changed"),
        ("GET /tunnels", "account/delete"),
        ("POST /events", "tunnel.deleted"),
    ]
    .into_iter()
    .enumerate()
    {
        let mut h = H::new(&format!("fv-silent-{n}")).await;
        let _fs = FetchServer::install(&mut h, |req| panic!("запрос к Cloudflare: {req}"));
        let mut core = SilentCore::install(&mut h);
        let id: TunnelId = "t-silent".parse().unwrap();
        let init = ModuleData {
            owned: vec![id.to_string()],
            tunnel_accounts: vec![TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: id.to_string(),
                account: sample_acct("ded", "tok-ded", [85u8; 32]),
            }],
            ..ModuleData::default()
        };
        std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
        let live = tunnel_json("t-silent", "WARP", "162.159.192.1:2408", Some("freevpn"));
        h.fake.rule("GET", "/tunnels", 200, json!([live]));
        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut events_rx, "ready").await;

        core.hold(request);
        let mut client = None;
        match trigger {
            "tunnel.deleted" => h.fake.emit(CoreEvent::TunnelDeleted { id }),
            "tunnel.changed" => h.fake.emit(CoreEvent::TunnelChanged { id }),
            path => {
                let path = format!("/api/m/freevpn/{path}");
                client = Some(h.send_and_hold(&path, &json!({})).await);
            }
        }
        recv_timeout(&mut core.held, request).await;
        assert_eq!(m.stop().await, exit::OK, "{request} по {trigger}");
        drop(client);
        // Неснятая регистрация — на диске: снимет следующий запуск.
        let disk = std::fs::read_to_string(h.data()).unwrap();
        assert!(disk.contains("tok-ded"), "{request} по {trigger}");
    }
}

// B62: пачка `tunnel.deleted` при недоступном Cloudflare — не больше двух проходов снятия, а не
// по проходу на событие.
#[tokio::test]
async fn freevpn_burst_of_deleted_does_not_multiply_deletes() {
    let mut h = H::new("fv-burst").await;
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(Some(gate));
    let fs = FetchServer::install(&mut h, move |req| {
        // Первый `DELETE` держит проход, пока модуль не обработает все события.
        if let Some(gate) = gate.lock().unwrap().take() {
            let _ = gate.recv_timeout(TEST_WAIT_TIMEOUT);
        }
        // Удаётся только `last` и только последним сигналом — запросом с маршрутом.
        if req["url"].as_str().unwrap().ends_with("/reg/last") && req["interface"] == "wg0" {
            (204, String::new())
        } else {
            (503, "cf down".to_owned())
        }
    });
    let own = [("t-burst2", "r0"), ("t-burst3", "r1"), ("t-burst4", "r2"), ("t-burst5", "last")];
    let init = ModuleData {
        owned: own.iter().map(|(t, _)| (*t).into()).collect(),
        tunnel_accounts: (0u8..)
            .zip(own)
            .map(|(i, (t, reg))| TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: t.into(),
                account: sample_acct(reg, "tok-burst", [80 + i; 32]),
            })
            .collect(),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let live = own.map(|(t, _)| tunnel_json(t, t, "162.159.192.1:2408", Some("freevpn")));
    h.fake.rule("GET", "/tunnels", 200, json!(live));
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;

    h.fake.rule("GET", "/tunnels", 200, json!([]));
    for (t, _) in own {
        h.fake.emit(CoreEvent::TunnelDeleted { id: t.parse().unwrap() });
    }
    for _ in own {
        wait_event_reason(&mut events_rx, "tunnel_deleted").await;
    }
    let route = json!({"ifname": "wg0", "dns": ["1.1.1.1"]});
    let (status, v) = h.post("/api/m/freevpn/account/delete", &route).await;
    assert_eq!(status, 200, "{v}");
    release.send(()).unwrap();
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(m.stop().await, exit::OK);
    let calls = fs.calls();
    for reg in ["r0", "r1", "r2"] {
        let n = calls
            .iter()
            .filter(|c| c["url"].as_str().unwrap().ends_with(&format!("/reg/{reg}")))
            .count();
        // Проход — запрос на основной и запасной хосты.
        assert!((1..=4).contains(&n), "{reg}: {n}");
    }
}

// B63: регистрация ждёт в `pendingRetire`, пока её ключом пользуется туннель ядра, и снимается,
// когда его удалили: по `tunnel.deleted` чужого туннеля и по `connected` после обрыва событий.
#[tokio::test]
async fn freevpn_foreign_tunnel_holds_retire_until_deleted() {
    let mut h = H::new("fv-held").await;
    let fs = FetchServer::install(&mut h, |req| {
        assert_eq!(req["method"], "DELETE");
        (204, String::new())
    });
    let deleted = || -> Vec<String> {
        fs.calls()
            .iter()
            .map(|c| c["url"].as_str().unwrap().rsplit('/').next().unwrap().to_owned())
            .collect()
    };
    let pending = |h: &H| -> Vec<String> {
        let d: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        d.pending_retire.iter().map(|a| a.id.clone()).collect()
    };
    let by_office = sample_acct("by-office", "tok-b", [71u8; 32]);
    let by_manual = sample_acct("by-manual", "tok-m", [72u8; 32]);
    let old = sample_acct("old", "tok-old", [73u8; 32]);
    let gone = |id: &str, account: &WarpAccount| TunnelAccount {
        tunnel_mode: TargetMode::Kernel,
        tunnel_id: id.into(),
        account: account.clone(),
    };
    // Свои туннели t-gone22 и t-gone33 удалены, пока модуль не работал; ключ первого живёт в чужом.
    let init = ModuleData {
        account: Some(old.clone()),
        pending_retire: vec![by_office.clone()],
        owned: vec!["t-gone22".into(), "t-gone33".into()],
        tunnel_accounts: vec![
            gone("t-gone22", &by_manual),
            gone("t-gone33", &sample_acct("free", "tok-f", [74u8; 32])),
        ],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let foreign = |id, name, by, key: &str| {
        let mut t = tunnel_json(id, name, "198.51.100.1:51820", by);
        t["publicKey"] = json!(key);
        t
    };
    let office = foreign("t-office", "Office", Some("hello"), &by_office.public_key);
    let spare = foreign("t-spare2", "Spare", None, &old.public_key);
    let manual = foreign("t-manua2", "Manual", None, &by_manual.public_key);
    h.fake.rule("GET", "/tunnels", 200, json!([office, spare, manual]));
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;

    // `free` — последний в списке: до него проход пропустил удержанные.
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(deleted(), ["free"]);
    assert_eq!(pending(&h), ["by-office", "by-manual"]);

    // Импорт на место аккаунта, чей ключ занят: прежняя регистрация тоже ждёт.
    let (new_priv, _) = awgm_mod_freevpn::warp::keypair_from_secret_bytes([75u8; 32]);
    let raw = json!({"id": "imp", "token": "tok-imp", "privateKey": new_priv}).to_string();
    let mut reads = h.hits("GET", "/tunnels");
    let (status, v) = h
        .post("/api/m/freevpn/account/import", &json!({"raw": raw}))
        .await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(pending(&h), ["by-office", "by-manual", "old"]);
    // Ответы ядра меняем между проходами: чтение самого импорта и по одному на запись.
    for _ in 0..4 {
        recv_timeout(&mut reads, "GET /tunnels после импорта").await;
    }

    h.fake.rule("GET", "/tunnels", 200, json!([office, spare]));
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-manua2".parse().unwrap() });
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(deleted(), ["free", "by-manual"]);
    for _ in 0..3 {
        recv_timeout(&mut reads, "GET /tunnels после tunnel.deleted").await;
    }


    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.drop_events();
    for _ in 0..2 {
        wait_event_reason(&mut events_rx, "account_retired").await;
    }
    assert_eq!(deleted(), ["free", "by-manual", "by-office", "old"]);
    assert_eq!(m.stop().await, exit::OK);
    assert!(pending(&h).is_empty());
}

// B10: `.conf` с ключом регистрации, ждущей снятия, возвращает её в работу вместе с токеном и
// лицензией; пока её `DELETE` выполняется — 409.
#[tokio::test]
async fn freevpn_conf_import_revives_registration_waiting_for_retire() {
    let mut h = H::new("fv-revive").await;
    let (entered_tx, mut entered) = mpsc::unbounded_channel();
    let (release, gate) = std::sync::mpsc::channel::<()>();
    let gate = Mutex::new(Some(gate));
    let fs = FetchServer::install(&mut h, move |req| {
        assert_eq!(req["method"], "DELETE");
        if req["url"].as_str().unwrap().ends_with("/reg/last") {
            return (204, String::new());
        }
        if let Some(gate) = gate.lock().unwrap().take() {
            entered_tx.send(()).unwrap();
            let _ = gate.recv_timeout(TEST_WAIT_TIMEOUT);
        }
        (503, "cf down".to_owned())
    });
    let mut waiting = sample_acct("waiting", "tok-w", [95u8; 32]);
    waiting.license = "LIC-W".into();
    waiting.account_type = "unlimited".into();
    waiting.warp_plus = true;
    let init = ModuleData {
        pending_retire: vec![waiting.clone(), sample_acct("last", "tok-l", [96u8; 32])],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    recv_timeout(&mut entered, "DELETE /reg/waiting").await;

    let conf = format!(
        "[Interface]\nPrivateKey = {}\nAddress = 172.16.0.7/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n",
        waiting.private_key
    );
    let body = json!({"raw": conf});
    let (status, v) = h.post("/api/m/freevpn/account/import", &body).await;
    assert_eq!(status, 409, "{v}");
    release.send(()).unwrap();
    // `last` снимается после `waiting`: его `DELETE` уже закончился отказом.
    wait_event_reason(&mut events_rx, "account_retired").await;

    let (status, v) = h.post("/api/m/freevpn/account/import", &body).await;
    assert_eq!(status, 200, "{v}");
    assert_eq!(m.stop().await, exit::OK);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let got = disk.account.as_ref().unwrap();
    assert_eq!((got.id.as_str(), got.token.as_str()), ("waiting", "tok-w"));
    assert_eq!((got.license.as_str(), got.account_type.as_str()), ("LIC-W", "unlimited"));
    assert!(got.warp_plus && got.has_token);
    assert_eq!(got.token_origin, TokenOrigin::Official);
    assert_eq!(got.address_v4, "172.16.0.7");
    assert!(disk.pending_retire.is_empty());
    // Два хоста на `waiting` и один `last`: ставшую рабочей регистрацию больше не снимают.
    assert_eq!(fs.calls().len(), 3);
}

// B63: занятость ключа читается перед каждым `DELETE` — чужой туннель появился, пока снималась
// предыдущая запись. О пропущенном — одна строка журнала на проход, с именами всех туннелей.
#[tokio::test]
async fn freevpn_key_is_checked_before_each_delete() {
    let mut h = H::new("fv-key-each").await;
    let by_office = sample_acct("by-office", "tok-o", [86u8; 32]);
    let second = sample_acct("second", "tok-2", [87u8; 32]);
    let foreign = |id, name, acct: &WarpAccount| {
        let mut t = tunnel_json(id, name, "198.51.100.1:51820", None);
        t["publicKey"] = json!(acct.public_key);
        t
    };
    let office = foreign("t-office", "Office", &by_office);
    let manual = foreign("t-manua2", "Manual", &second);
    h.fake.rule("GET", "/tunnels", 200, json!([office]));
    let fake = h.fake.clone();
    let fs = FetchServer::install(&mut h, move |req| {
        if req["url"].as_str().unwrap().ends_with("/reg/first") {
            fake.rule("GET", "/tunnels", 200, json!([office, manual]));
        }
        (204, String::new())
    });
    let init = ModuleData {
        pending_retire: vec![
            by_office,
            sample_acct("first", "tok-1", [88u8; 32]),
            second,
            sample_acct("last", "tok-l", [89u8; 32]),
        ],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    awgm_proto::log::take_lines();
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    for _ in 0..2 {
        wait_event_reason(&mut events_rx, "account_retired").await;
    }
    assert_eq!(m.stop().await, exit::OK);

    let calls = fs.calls();
    let deleted: Vec<&str> = calls
        .iter()
        .map(|c| c["url"].as_str().unwrap().rsplit('/').next().unwrap())
        .collect();
    assert_eq!(deleted, ["first", "last"]);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let left: Vec<&str> = disk.pending_retire.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(left, ["by-office", "second"]);
    let lines = awgm_proto::log::take_lines();
    let held: Vec<&String> = lines.iter().filter(|l| l.contains("ключами")).collect();
    assert_eq!(
        held,
        ["I регистрации WARP не сняты: их ключами пользуются туннели: Manual, Office"]
    );
}

// B63: ядро не ответило на `GET /tunnels` — проход пропущен, запись цела и снова сверяется с
// туннелями на следующем проходе.
#[tokio::test]
async fn freevpn_core_failure_skips_retire_and_keeps_records() {
    let mut h = H::new("fv-core-fail").await;
    let fs = FetchServer::install(&mut h, |req| {
        assert_eq!(req["method"], "DELETE");
        (204, String::new())
    });
    let first = sample_acct("first", "tok-1", [76u8; 32]);
    let own = |id: &str, account: &WarpAccount| TunnelAccount {
        tunnel_mode: TargetMode::Kernel,
        tunnel_id: id.into(),
        account: account.clone(),
    };
    let init = ModuleData {
        owned: vec!["t-first2".into(), "t-second".into()],
        tunnel_accounts: vec![
            own("t-first2", &first),
            own("t-second", &sample_acct("second", "tok-2", [77u8; 32])),
        ],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    let live = |id| tunnel_json(id, "WARP", "162.159.192.1:2408", Some("freevpn"));
    h.fake.rule("GET", "/tunnels", 200, json!([live("t-first2"), live("t-second")]));
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;

    let mut reads = h.hits("GET", "/tunnels");
    h.fake.rule(
        "GET",
        "/tunnels",
        500,
        json!({"code": "internal", "message": "core busy"}),
    );
    awgm_proto::log::take_lines();
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-first2".parse().unwrap() });
    recv_timeout(&mut reads, "GET /tunnels перед снятием").await;

    // Ядро отвечает снова: ключ `first` теперь у чужого туннеля, снимается только `second`.
    let mut manual = tunnel_json("t-manua2", "Manual", "198.51.100.1:51820", None);
    manual["publicKey"] = json!(first.public_key);
    h.fake.rule("GET", "/tunnels", 200, json!([manual]));
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-second".parse().unwrap() });
    wait_event_reason(&mut events_rx, "account_retired").await;
    let urls: Vec<Value> = fs.calls().iter().map(|c| c["url"].clone()).collect();
    assert_eq!(urls.len(), 1, "{urls:?}");
    assert!(urls[0].as_str().unwrap().ends_with("/reg/second"), "{urls:?}");
    let lines = awgm_proto::log::take_lines();
    assert!(
        lines.iter().any(|l| l.starts_with("W ") && l.contains("core busy")),
        "{lines:?}"
    );
    assert_eq!(m.stop().await, exit::OK);
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk.pending_retire.len(), 1);
    assert_eq!(disk.pending_retire[0].id, "first");
}

// Сквозной HTTP API WARP: state, targets (link.kernel), частичный config, импорт с маршрутом
// в warpApiRoute, лицензия + пустая лицензия 400, addressV4 при создании, reuse + 409,
// swap с сохранением qlen и persistentKeepalive, один PUT при переименовании + чужой 403,
// export, local_public_key после сброса, delete с проверкой снятия warpApiRoute.
#[tokio::test]
async fn freevpn_http_api_end_to_end_warp() {
    let mut h = H::new("fv-e2e").await;
    let fs = FetchServer::install(&mut h, |req| match req["method"].as_str().unwrap_or("") {
        "PUT" => (200, "{}".to_owned()),
        "GET" => (
            200,
            json!({"account_type":"unlimited","warp_plus":true,"quota":100}).to_string(),
        ),
        "DELETE" => (204, String::new()),
        _ => (200, "{}".to_owned()),
    });

    let foreign = tunnel_json("t-forgn2", "Foreign WARP", "162.159.192.9:2408", None);
    let mut orphan_own = tunnel_json("t-orphna", "Old After Reset", "162.159.192.8:2408", Some("freevpn"));
    orphan_own["interface"]["addresses"] = json!(["172.16.0.55/32"]);
    h.fake
        .rule("GET", "/tunnels", 200, json!([foreign.clone(), orphan_own.clone()]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-ownaaa"}));
    h.fake.rule("PUT", "/tunnels/t-ownaaa", 204, Value::Null);

    let m = h.started().await;

    let (s, st) = h.get("/api/m/freevpn/status").await;
    assert_eq!(
        (s, st["module"].as_str(), st["ready"].as_bool()),
        (200, Some("freevpn"), Some(true))
    );

    // Частичный POST /config и отказ на неподдерживаемый профиль сигнатуры.
    let (s_bad, v_bad) = h
        .post(
            "/api/m/freevpn/config",
            &json!({"awg": {"signatureProfile": "stun"}}),
        )
        .await;
    assert_eq!((s_bad, v_bad["code"].as_str()), (400, Some("freevpn.invalid_input")));

    let (s_c1, c1) = h
        .post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"}))
        .await;
    assert_eq!(s_c1, 200);
    assert_eq!(c1["scanInterface"], "eth3");
    assert_eq!(c1["awg"]["signatureProfile"], "quic_initial");

    let (s_c2, c2) = h
        .post("/api/m/freevpn/config", &json!({"awg": {"jc": 6}}))
        .await;
    assert_eq!(s_c2, 200);
    assert_eq!(c2["scanInterface"], "eth3", "второе сохранение не затёрло scanInterface");
    let (s_c3, _) = h
        .post("/api/m/freevpn/config", &json!({"scanInterface": ""}))
        .await;
    assert_eq!(s_c3, 200);
    assert_eq!(c2["awg"]["jc"], 6);

    // Импорт с маршрутом (ifname, dns) сохраняет маршрут в config.warpApiRoute.
    let (priv_k, _pub_k) = awgm_mod_freevpn::warp::keypair_from_secret_bytes([41u8; 32]);
    let import_json = json!({
        "id": "imp-e2e",
        "token": "tok-e2e",
        "privateKey": priv_k
    })
    .to_string();
    let (s_imp, imp) = h
        .post(
            "/api/m/freevpn/account/import",
            &json!({"raw": import_json, "ifname": "opkgtun3", "dns": ["1.1.1.1"]}),
        )
        .await;
    assert_eq!(s_imp, 200);
    assert_eq!(imp["hasToken"], true);
    assert_eq!(imp["tokenOrigin"], "official");
    let (_s_st, st_after_imp) = h.get("/api/m/freevpn/state").await;
    assert_eq!(
        st_after_imp["config"]["warpApiRoute"],
        json!({"ifname": "opkgtun3", "dns": ["1.1.1.1"]}),
        "маршрут при импорте должен сохраниться в warpApiRoute"
    );

    // Пустая лицензия -> 400.
    let (s_empty_lic, v_empty_lic) = h
        .post("/api/m/freevpn/account/license", &json!({"license": "   "}))
        .await;
    assert_eq!(
        (s_empty_lic, v_empty_lic["code"].as_str()),
        (400, Some("freevpn.invalid_input"))
    );

    // Лицензия берёт сохранённый warpApiRoute.
    let (s_lic, lic) = h
        .post("/api/m/freevpn/account/license", &json!({"license": "WARP-PLUS-KEY"}))
        .await;
    assert_eq!(s_lic, 200);
    assert_eq!(lic["warpPlus"], true);
    let lic_calls = fs.calls();
    assert_eq!(lic_calls[0]["interface"], "opkgtun3");
    assert_eq!(lic_calls[0]["dns"], json!(["1.1.1.1"]));
    assert_eq!(WARP_API_TIMEOUT_SEC, 15);
    assert_eq!(lic_calls[0]["timeoutSec"], 15);

    // Занятый addressV4 (172.16.0.55) при создании отклоняется 409 freevpn.address_in_use.
    let (s_addr_busy, v_addr_busy) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.1:2408",
                "mode": "kernel",
                "addressV4": "172.16.0.55",
                "reuseAccount": true
            }),
        )
        .await;
    assert_eq!(
        (s_addr_busy, v_addr_busy["code"].as_str()),
        (409, Some("freevpn.address_in_use"))
    );

    // orphan_own (createdBy=freevpn, но нет в tunnelAccounts) НЕ блокирует reuseAccount=true.
    let (s_cr, cr) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.1:2408",
                "mode": "kernel",
                "name": "WARP",
                "protocol": "awg",
                "reuseAccount": true
            }),
        )
        .await;
    assert_eq!(s_cr, 200);
    assert_eq!(cr["tunnelId"], "t-ownaaa");
    assert_eq!(cr["accountReused"], true);

    // Обновляем список туннелей в фейке: теперь t-ownaaa жив с qlen=1000 и persistentKeepalive="25-35".
    let mut own = tunnel_json("t-ownaaa", "WARP", "162.159.192.1:2408", Some("freevpn"));
    own["interface"]["awg"]["qlen"] = json!(1000);
    own["peer"]["persistentKeepalive"] = json!("25-35");
    h.fake.rule("GET", "/tunnels", 200, json!([foreign, orphan_own.clone(), own.clone()]));

    // Второй reuseAccount=true на том же ключе -> 409 freevpn.key_in_use.
    let (s_dup, dup) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.2:2408",
                "mode": "kernel",
                "reuseAccount": true
            }),
        )
        .await;
    assert_eq!((s_dup, dup["code"].as_str()), (409, Some("freevpn.key_in_use")));

    // Swap на чужой туннель -> 403 freevpn.not_owned.
    let (s_for, v_for) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-forgn2",
                "endpoint": "162.159.192.3:2408"
            }),
        )
        .await;
    assert_eq!((s_for, v_for["code"].as_str()), (403, Some("freevpn.not_owned")));

    // Swap на собственный туннель с protocol=awg сохраняет qlen=1000, persistentKeepalive="25-35"
    // и применяет global AWG.
    let mut put_hits = h.hits("PUT", "/tunnels/t-ownaaa");
    let (s_sw, sw) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-ownaaa",
                "endpoint": "162.159.192.4:2408",
                "protocol": "awg"
            }),
        )
        .await;
    assert_eq!(s_sw, 200);
    assert_eq!(sw["endpoint"], "162.159.192.4:2408");
    let put = recv_timeout(&mut put_hits, "PUT /tunnels/t-ownaaa").await;
    assert_eq!(put.body["interface"]["awg"]["qlen"], 1000, "swap awg обязан сохранить qlen");
    assert_eq!(put.body["interface"]["awg"]["jc"], 6);
    assert_eq!(put.body["interface"]["awg"]["jmin"], 40);
    assert_eq!(put.body["interface"]["awg"]["h1"], "1");
    assert_eq!(put.body["peer"]["endpoint"], "162.159.192.4:2408");
    assert_eq!(
        put.body["peer"]["persistentKeepalive"], "25-35",
        "swap awg обязан сохранить persistentKeepalive"
    );
    assert!(put.body.get("name").is_none());

    // Swap с protocol=wg также сохраняет qlen=1000 и persistentKeepalive="25-35".
    let (s_wg, _) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-ownaaa",
                "endpoint": "162.159.192.5:2408",
                "protocol": "wg"
            }),
        )
        .await;
    assert_eq!(s_wg, 200);
    let put_wg = recv_timeout(&mut put_hits, "PUT /tunnels/t-ownaaa wg").await;
    assert_eq!(put_wg.body["interface"]["awg"]["qlen"], 1000, "swap wg обязан сохранить qlen");
    assert_eq!(put_wg.body["interface"]["awg"]["jc"], 0);
    assert_eq!(
        put_wg.body["peer"]["persistentKeepalive"], "25-35",
        "swap wg обязан сохранить persistentKeepalive"
    );

    // Swap на другую площадку — ОДИН PUT, имя туннеля прежнее.
    let puts_before_rename = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-ownaaa")
        .count();
    let (s_ren, sw_ren) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-ownaaa",
                "endpoint": "162.159.192.6:2408",
                "colo": "FRA"
            }),
        )
        .await;
    assert_eq!(s_ren, 200);
    assert_eq!(sw_ren["name"], "WARP");
    assert_eq!(sw_ren["endpoint"], "162.159.192.6:2408");
    let put_ren = recv_timeout(&mut put_hits, "единый PUT /tunnels/t-ownaaa").await;
    assert_eq!(put_ren.body["name"], Value::Null);
    assert_eq!(put_ren.body["peer"]["endpoint"], "162.159.192.6:2408");
    assert_eq!(put_ren.body["peer"]["persistentKeepalive"], "25-35");
    let puts_after_rename = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-ownaaa")
        .count();
    assert_eq!(
        puts_after_rename - puts_before_rename,
        1,
        "смена сервера с новым именем обязана делать ровно один PUT"
    );

    // GET /targets отдаёт link.kernel ("opkgtun3"), а не link.ndms ("OpkgTun3").
    let (s_t, targets) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s_t, 200);
    assert!(targets["usedIpv4"].as_array().unwrap().contains(&json!("172.16.0.2")));
    let target_items = targets["targets"].as_array().unwrap();
    assert!(
        !target_items.is_empty(),
        "список targets не должен быть пустым"
    );
    for item in target_items {
        assert_eq!(item["iface"], "opkgtun3", "iface должен быть link.kernel");
    }
    let source_items = targets["obfuscationSources"].as_array().unwrap();
    assert!(
        !source_items.is_empty(),
        "список obfuscationSources не должен быть пустым"
    );
    for src in source_items {
        assert_eq!(src["iface"], "opkgtun3", "obfuscationSource.iface должен быть link.kernel");
    }

    // Export .conf возвращает конфиг.
    let (s_exp, exp) = h
        .post(
            "/api/m/freevpn/export",
            &json!({"endpoint": "162.159.192.4:2408", "colo": "FRA"}),
        )
        .await;
    assert_eq!(s_exp, 200);
    assert_eq!(exp["filename"], "warp-fra.conf");

    // Удаление аккаунта пока ключ занят -> 409 freevpn.key_in_use.
    let (s_del_busy, del_busy) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
    assert_eq!((s_del_busy, del_busy["code"].as_str()), (409, Some("freevpn.key_in_use")));

    // Сброс warpApiRoute в настройках немедленно снимает маршрут для последующего DELETE.
    let (s_clr, _) = h
        .post("/api/m/freevpn/config", &json!({"warpApiRoute": null}))
        .await;
    assert_eq!(s_clr, 200);

    // В ядре остался orphan_own (без записи в tunnelAccounts), но t-ownaaa удалён -> delete 200.
    h.fake.rule("GET", "/tunnels", 200, json!([orphan_own]));
    let mut events_rx = h.hits("POST", "/events");
    let (s_del, del) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
    assert_eq!((s_del, del["deleted"].as_bool()), (200, Some(true)));
    wait_event_reason(&mut events_rx, "account_retired").await;
    let del_call = fs.calls().into_iter().last().unwrap();
    assert_eq!(del_call["method"], "DELETE");
    assert!(
        del_call.get("interface").is_none() || del_call["interface"].is_null(),
        "после сброса warpApiRoute запрос DELETE не должен привязываться к старому маршруту: {del_call}"
    );
    let disk_after_del: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        disk_after_del.pending_retire.is_empty(),
        "после успешного DELETE удалённый аккаунт убирается из pendingRetire"
    );

    assert_eq!(m.stop().await, exit::OK);
}

// Тесты выделенного аккаунта при создании: reuseAccount=false через HTTP, отказ ядра с откатом,
// неопределённый отказ (оба исхода, игнорирование чужих туннелей без `createdBy == "freevpn"`,
// хвост pendingCreate без ложного 409) и восстановление после падения (включая переименованный туннель).
#[tokio::test]
async fn freevpn_apply_create_dedicated_rollback_ambiguous_and_crash_recovery() {
    let mut h = H::new("fv-ded-http").await;
    let reg_seq = Arc::new(AtomicUsize::new(0));
    let reg_seq_in = reg_seq.clone();
    let fs = FetchServer::install(&mut h, move |req| {
        let m = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        match m {
            "POST" if url.ends_with("/reg") => {
                let n = reg_seq_in.fetch_add(1, Ordering::Relaxed) + 1;
                (200, reg_ok_json(&format!("ded-{n}"), &format!("tok-{n}")))
            }
            "PUT" => (200, "{}".to_owned()),
            "GET" => (
                200,
                json!({"account_type": "unlimited", "warp_plus": true, "quota": 500}).to_string(),
            ),
            "DELETE" => (204, String::new()),
            _ => (200, "{}".to_owned()),
        }
    });

    let mut primary = sample_acct("prim-1", "tok-p1", [61u8; 32]);
    primary.warp_plus = true;
    primary.account_type = "unlimited".to_owned();
    primary.license = "PAID-KEY-1".to_owned();
    let init = ModuleData {
        account: Some(primary.clone()),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    // 1. Успешный reuseAccount=false через HTTP (с переносом лицензии и сборкой CreateBody напрямую).
    let mut post_hits = h.hits("POST", "/tunnels");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-dedaaa"}));

    let m = h.started().await;
    let (s1, v1) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.1:2408",
                "colo": "HEL",
                "mode": "kernel",
                "protocol": "awg",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s1, 200);
    assert_eq!(v1["tunnelId"], "t-dedaaa");
    assert_eq!(v1["name"], "WARP HEL");
    assert_eq!(v1["accountReused"], false);
    assert!(v1.get("warnings").is_none());
    let create_req = recv_timeout(&mut post_hits, "POST /tunnels").await;
    assert_ne!(
        create_req.body["interface"]["privateKey"],
        primary.private_key,
        "при reuseAccount=false туннель получает отдельный ключ"
    );
    assert_eq!(create_req.body["backend"], "kernel");
    assert_eq!(create_req.body["enabled"], true, "созданный по кнопке туннель сразу включён");
    let (_st_s, st1) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st1["tunnelAccounts"][0]["tunnelId"], "t-dedaaa");
    assert_eq!(st1["tunnelAccounts"][0]["account"]["id"], "ded-1");
    assert_eq!(st1["tunnelAccounts"][0]["account"]["warpPlus"], true);

    // 2. Определённый отказ ядра (400) -> откат временной регистрации через DELETE /reg/ded-2.
    let tun1 = tunnel_json("t-dedaaa", "WARP HEL", "162.159.192.1:2408", Some("freevpn"));
    h.fake.rule("GET", "/tunnels", 200, json!([tun1.clone()]));
    h.fake.rule(
        "POST",
        "/tunnels",
        400,
        json!({"code": "invalid_body", "message": "bad tunnel"}),
    );
    let (s2, v2) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.2:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!((s2, v2["code"].as_str()), (400, Some("freevpn.router_refused")));
    assert!(
        fs.calls()
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/ded-2")),
        "при определённом отказе ядра временная регистрация должна быть снята"
    );
    let disk_after_400: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        disk_after_400.pending_create.is_none(),
        "при определённом отказе ядра pendingCreate должен быть снят с диска"
    );

    // 3. Неопределённый отказ ядра (500), но туннель появился в ядре (переименованный пользователем),
    //    причём в списке ядра ПЕРЕД ним стоят чужие туннели (без createdBy и от другого модуля).
    let fake_amb = h.fake.clone();
    let tun1_amb = tun1.clone();
    h.fake.on("POST", "/tunnels", move |_| {
        let foreign_manual =
            tunnel_json("t-forgnx", "Manual New", "198.51.100.11:51820", None);
        let foreign_other_mod =
            tunnel_json("t-hellox", "Other Module", "198.51.100.12:51820", Some("hello"));
        let created_renamed =
            tunnel_json("t-ambiga", "Renamed Immediately", "1.2.3.4:51820", Some("freevpn"));
        fake_amb.rule(
            "GET",
            "/tunnels",
            200,
            json!([tun1_amb.clone(), foreign_manual, foreign_other_mod, created_renamed]),
        );
    });
    h.fake.rule(
        "POST",
        "/tunnels",
        500,
        json!({"code": "internal", "message": "timeout"}),
    );
    let post_count_before = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.path == "/tunnels")
        .count();
    let (s3, v3) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.3:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s3, 200);
    assert_eq!(v3["tunnelId"], "t-ambiga");
    let post_count_after = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "POST" && r.path == "/tunnels")
        .count();
    assert_eq!(
        post_count_after - post_count_before,
        1,
        "при неопределённом сбое повторного POST /tunnels быть не должно"
    );
    assert!(
        !fs.calls()
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/ded-3")),
        "созданный туннель найден — его регистрацию снимать нельзя"
    );
    assert_eq!(m.stop().await, exit::OK);

    // 4. Неопределённый отказ ядра (500), наш туннель НЕ появился, но в ядре есть чужие туннели
    //    (createdBy=None и createdBy="hello") -> чужие не захватываются, откат DELETE;
    //    а затем 500 на POST и 500 на GET -> хвост pendingCreate сводится следующим POST /apply без 409.
    let mut h2 = H::new("fv-amb-none").await;
    let reg_seq2 = Arc::new(AtomicUsize::new(0));
    let reg_seq2_in = reg_seq2.clone();
    let (del_amb2_tx, mut del_amb2_rx) = mpsc::unbounded_channel::<()>();
    let fs2 = FetchServer::install(&mut h2, move |req| match req["method"].as_str().unwrap_or("") {
        "POST" => {
            let n = reg_seq2_in.fetch_add(1, Ordering::Relaxed) + 1;
            (200, reg_ok_json(&format!("amb-{n}"), &format!("tok-a{n}")))
        }
        "DELETE" => {
            if req["url"].as_str().is_some_and(|u| u.ends_with("/reg/amb-2")) {
                let _ = del_amb2_tx.send(());
            }
            (204, String::new())
        }
        _ => (200, "{}".to_owned()),
    });
    std::fs::write(
        h2.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(sample_acct("p2", "tp2", [62u8; 32])),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    let foreign_tunnels = json!([
        tunnel_json("t-forgn6", "User Created", "198.51.100.1:51820", None),
        tunnel_json("t-other6", "Other Mod", "198.51.100.2:51820", Some("hello")),
    ]);
    // В начальном GET /tunnels чужих ещё нет — они появляются во время POST /tunnels,
    // поэтому не попадают в known_ids и по-настоящему проверяют фильтр `createdBy == "freevpn"`.
    h2.fake.rule("GET", "/tunnels", 200, json!([]));
    h2.fake.rule(
        "POST",
        "/tunnels",
        500,
        json!({"code": "internal", "message": "boom"}),
    );
    let post_step2 = Arc::new(AtomicUsize::new(0));
    let fake_h2 = h2.fake.clone();
    let foreign_on_post = foreign_tunnels.clone();
    h2.fake.on("POST", "/tunnels", move |_| {
        let step = post_step2.fetch_add(1, Ordering::SeqCst);
        if step == 0 {
            fake_h2.rule("GET", "/tunnels", 200, foreign_on_post.clone());
        } else if step == 1 {
            fake_h2.rule(
                "GET",
                "/tunnels",
                500,
                json!({"code": "internal", "message": "still down"}),
            );
        }
    });
    let m2 = h2.started().await;
    let (s4, v4) = h2
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.4:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(
        (s4, v4["code"].as_str()),
        (502, Some("freevpn.tunnels_unavailable"))
    );
    assert!(
        fs2.calls()
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/amb-1")),
        "туннель не появился при перечитывании — временная регистрация должна откатиться"
    );
    let disk_after_amb1: ModuleData =
        serde_json::from_slice(&std::fs::read(h2.data()).unwrap()).unwrap();
    assert!(
        disk_after_amb1.owned.is_empty() && disk_after_amb1.tunnel_accounts.is_empty(),
        "чужие туннели без createdBy=freevpn не должны захватываться при поиске создания"
    );

    // Отказ POST 500 + GET 500 -> pendingCreate остаётся, но следующий /apply сводит его без 409.
    let (s5, _) = h2
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.5:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s5, 502);
    let disk_mid: ModuleData =
        serde_json::from_slice(&std::fs::read(h2.data()).unwrap()).unwrap();
    assert_eq!(
        disk_mid.pending_create.as_ref().map(|p| p.account.id.as_str()),
        Some("amb-2")
    );

    // Ядро ожило (туннель так и не создался, чужие остались): следующее /apply сводит хвост amb-2 без 409.
    h2.fake.rule("GET", "/tunnels", 200, foreign_tunnels);
    h2.fake.rule("POST", "/tunnels", 201, json!({"id": "t-recaac"}));
    let (s6, v6) = h2
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.6:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s6, 200, "хвост pendingCreate не должен давать вечный 409: {v6}");
    assert_eq!(v6["tunnelId"], "t-recaac");
    recv_timeout(&mut del_amb2_rx, "DELETE /reg/amb-2 при сведении хвоста").await;
    assert_eq!(m2.stop().await, exit::OK);
    assert!(
        fs2.calls()
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/amb-2")),
        "брошенный хвост amb-2 должен сняться при сведении"
    );

    // 5. Восстановление после падения (старт модуля с pendingCreate на диске):
    //    Подслучай A: туннель был создан до падения и переименован пользователем; перед ним в списке
    //    ядра стоит чужой туннель без createdBy, который обязан быть проигнорирован.
    let mut h3 = H::new("fv-crash-rec").await;
    let fifo_c = h3.d.join("crash.fifo");
    let mut tap_c = FifoTap::new(&fifo_c);
    h3.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" > '{}'\nprintf '{{\"status\":204,\"headers\":{{}}}}\\n'\n",
        fifo_c.display()
    ));
    let crashed_acct = sample_acct("crash-ok", "tok-crash-ok", [63u8; 32]);
    std::fs::write(
        h3.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(sample_acct("prim-c", "tok-pc", [64u8; 32])),
            owned: vec!["t-oldaaa".into()],
            pending_create: Some(PendingCreate {
                account: crashed_acct,
                temp_created: true,
            }),
            places: [("t-oldaaa".to_owned(), unknown_place("162.159.192.1:2408"))].into(),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    let mut renamed =
        tunnel_json("t-renamd", "User Renamed It", "198.51.100.9:51820", Some("freevpn"));
    renamed["enabled"] = json!(false);
    // Создан с сервером в Домодедово: этого города в списке проверки нет.
    renamed["check"]["settings"]["excludeColos"] = json!(["LED"]);
    h3.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-oldaaa", "Old", "162.159.192.1:2408", Some("freevpn")),
            tunnel_json("t-forgn5", "Foreign First", "198.51.100.8:51820", None),
            renamed,
        ]),
    );
    let m3 = h3.started().await;
    let (_s, st3) = h3.get("/api/m/freevpn/state").await;
    assert!(st3["owned"].as_array().unwrap().contains(&json!("t-renamd")));
    assert!(!st3["owned"].as_array().unwrap().contains(&json!("t-forgn5")));
    assert_eq!(st3["tunnelAccounts"][0]["tunnelId"], "t-renamd");
    assert_eq!(disk_json(&h3)["places"]["t-renamd"]["colo"], "DME");
    assert_eq!(st3["tunnelAccounts"][0]["account"]["id"], "crash-ok");
    assert_eq!(m3.stop().await, exit::OK);
    assert!(
        tap_c.rx.try_recv().is_err(),
        "переименованный созданный туннель не должен считаться брошенным"
    );
    assert!(
        h3.fake
            .requests()
            .iter()
            .all(|r| r.method == "GET" || !r.path.starts_with("/tunnels")),
        "найденный по createdBy туннель пользователь успел выключить — модуль его не трогает"
    );

    //    Подслучай B: нашего туннеля в ядре нет (есть только чужие) -> чужой не захватывается,
    //    брошенная регистрация снимается после POST /ready.
    let mut h4 = H::new("fv-crash-aban").await;
    let fifo_a = h4.d.join("aban.fifo");
    let mut tap_a = FifoTap::new(&fifo_a);
    h4.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" > '{}'\nprintf '{{\"status\":204,\"headers\":{{}}}}\\n'\n",
        fifo_a.display()
    ));
    std::fs::write(
        h4.data(),
        serde_json::to_vec_pretty(&ModuleData {
            pending_create: Some(PendingCreate {
                account: sample_acct("crash-lost", "tok-lost", [65u8; 32]),
                temp_created: true,
            }),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h4.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-forgn7", "Foreign Only", "198.51.100.7:51820", None),
            tunnel_json("t-other7", "Other Mod", "198.51.100.17:51820", Some("hello")),
        ]),
    );
    let m4 = h4.started().await;
    let del_req = tap_a.next_request().await;
    assert_eq!(del_req["method"], "DELETE");
    assert!(del_req["url"].as_str().unwrap().ends_with("/reg/crash-lost"));
    let (_s4, st4) = h4.get("/api/m/freevpn/state").await;
    assert_eq!(st4["owned"], json!([]));
    assert_eq!(st4["tunnelAccounts"], json!([]));
    assert_eq!(m4.stop().await, exit::OK);
}

// Обрыв HTTP-соединения клиентом во время запроса к Cloudflare НЕ прерывает
// регистрацию, перевыпуск ключа (PATCH) и создание туннеля — задачи в tokio::spawn
// доводят запись до конца (ожидание строго по событиям, без `sleep`).
#[tokio::test]
async fn freevpn_client_disconnect_completes_mutations() {
    let mut h = H::new("fv-disconn").await;
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<(String, String)>();
    let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let reg_n = Arc::new(AtomicUsize::new(0));
    let reg_n_in = reg_n.clone();

    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("").to_owned();
        let url = req["url"].as_str().unwrap_or("").to_owned();
        if method == "DELETE" {
            return (204, String::new());
        }
        let _ = entered_tx.send((method.clone(), url));
        let _ = release_rx.lock().unwrap().recv();
        if method == "PATCH" {
            (204, String::new())
        } else {
            let n = reg_n_in.fetch_add(1, Ordering::Relaxed) + 1;
            (200, reg_ok_json(&format!("surv-{n}"), &format!("tok-s{n}")))
        }
    });
    // `release_tx` объявлен после `fs`, чтобы при любой панике канал закрывался раньше `FetchServer::drop`.
    let release_tx = release_tx_init;

    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-survva"}));
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    wait_event_reason(&mut events_rx, "ready").await;

    // 1. Обрыв POST /account/register на пустом слоте: клиент закрывает сокет до ответа Cloudflare.
    let sock1 = h.send_and_hold("/api/m/freevpn/account/register", &json!({})).await;
    let (m1, u1) = recv_timeout(&mut entered_rx, "POST /reg").await;
    assert_eq!(m1, "POST");
    assert!(u1.ends_with("/reg"));
    drop(sock1);
    let (s_ping1, _) = h.get("/api/m/freevpn/status").await;
    assert_eq!(s_ping1, 200);
    release_tx.send(()).unwrap();
    wait_event_reason(&mut events_rx, "account_registered").await;

    let (s_st, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st["account"]["id"], "surv-1");
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let old_acct = disk.account.unwrap();
    assert_eq!(old_acct.token, "tok-s1");
    let old_pub = old_acct.public_key.clone();

    // 2. Обрыв POST /account/register {force:true} во время PATCH /reg/{id} (ротация через pendingKey).
    let sock_rot = h
        .send_and_hold("/api/m/freevpn/account/register", &json!({"force": true}))
        .await;
    let (m_rot, u_rot) = recv_timeout(&mut entered_rx, "PATCH /reg/surv-1").await;
    assert_eq!(m_rot, "PATCH");
    assert!(u_rot.ends_with("/reg/surv-1"));
    let disk_pre_patch: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        disk_pre_patch.account.unwrap().public_key,
        old_pub,
        "рабочий аккаунт не должен перезаписываться до подтверждения PATCH"
    );
    let pk_mid = disk_pre_patch
        .pending_key
        .expect("новый ключ обязан быть записан в pendingKey до PATCH");
    assert_ne!(pk_mid.public_key, old_pub);
    drop(sock_rot);
    let (s_ping_rot, _) = h.get("/api/m/freevpn/status").await;
    assert_eq!(s_ping_rot, 200);
    release_tx.send(()).unwrap();
    wait_event_reason(&mut events_rx, "account_registered").await;

    let patch_call = fs
        .calls()
        .into_iter()
        .find(|c| c["method"] == "PATCH")
        .expect("запрос PATCH /reg/surv-1");
    let patch_body: Value = serde_json::from_str(patch_call["body"].as_str().unwrap()).unwrap();
    let expected_rot_pub = patch_body["key"].as_str().unwrap().to_owned();
    let disk_after_rot: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let rot_acct = disk_after_rot.account.unwrap();
    assert_eq!(rot_acct.id, "surv-1");
    assert_eq!(rot_acct.public_key, expected_rot_pub);
    assert_ne!(rot_acct.public_key, old_pub);
    assert!(disk_after_rot.pending_key.is_none());

    // 3. Обрыв POST /apply (create, reuseAccount=false): клиент закрывает сокет во время POST /reg.
    let sock2 = h
        .send_and_hold(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.1:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    let (m2, u2) = recv_timeout(&mut entered_rx, "POST /reg create").await;
    assert_eq!(m2, "POST");
    assert!(u2.ends_with("/reg"));
    drop(sock2);
    let (s_ping2, _) = h.get("/api/m/freevpn/status").await;
    assert_eq!(s_ping2, 200);
    release_tx.send(()).unwrap();
    wait_event_reason(&mut events_rx, "apply_create").await;

    let (_, st2) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st2["owned"], json!(["t-survva"]));
    assert_eq!(st2["tunnelAccounts"][0]["account"]["id"], "surv-2");

    // Следующий POST /apply работает штатно и НЕ отвечает 409.
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([tunnel_json("t-survva", "WARP", "162.159.192.1:2408", Some("freevpn"))]),
    );
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-survv2"}));
    release_tx.send(()).unwrap();
    let (s_next, v_next) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.2:2408",
                "mode": "kernel",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s_next, 200);
    assert_eq!(v_next["tunnelId"], "t-survv2");

    assert_eq!(m.stop().await, exit::OK);
}

// Реальный рабочий путь сериализации `op_lock` и цикла `/events`:
// - во время реального POST /apply (reuseAccount=false), остановленного на PATCH warp_enabled
//   уже ПОСЛЕ записи pendingCreate на диск и держащего op_lock:
//   * POST /export отвечает 200 немедленно (не ждёт op_lock);
//   * цикл /events не блокируется ни на converge, ни на tunnel.deleted — доказано повторным
//     GET /events после drop_events() пока op_lock всё ещё захвачен;
//   * converge и tunnel.deleted реально ждут op_lock (нет GET /tunnels, нет событий,
//     pendingCreate и t-olddel не тронуты до освобождения op_lock), а после освобождения
//     корректно отрабатывают без ложного снятия живых регистраций.
#[tokio::test]
async fn freevpn_converge_waits_for_op_lock_without_blocking_events() {
    let mut h = H::new("fv-real-oplock").await;
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
    let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let reg_seq = Arc::new(AtomicUsize::new(0));
    let reg_seq_in = reg_seq.clone();
    let (del_old_tx, mut del_old_rx) = mpsc::unbounded_channel::<()>();

    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        match method {
            "POST" => {
                let n = reg_seq_in.fetch_add(1, Ordering::Relaxed) + 1;
                (
                    200,
                    reg_disabled_json(&format!("in-flight-{n}"), &format!("tok-flight-{n}")),
                )
            }
            "PATCH" => {
                let _ = entered_tx.send("PATCH".to_owned());
                let _ = release_rx.lock().unwrap().recv();
                (204, String::new())
            }
            "DELETE" => {
                if req["url"]
                    .as_str()
                    .is_some_and(|u| u.ends_with("/reg/old-del-acc"))
                {
                    let _ = del_old_tx.send(());
                }
                (204, String::new())
            }
            _ => (204, String::new()),
        }
    });
    // `release_tx` объявлен после `fs`, чтобы при панике канал закрывался раньше `FetchServer::drop`.
    let release_tx = release_tx_init;

    let tun_olddel = tunnel_json("t-olddel", "Old Del", "162.159.192.9:2408", Some("freevpn"));
    let tun_newaaa = tunnel_json("t-newaaa", "WARP 1", "162.159.192.1:2408", Some("freevpn"));
    let tun_newaab = tunnel_json("t-newaab", "WARP 2", "162.159.192.2:2408", Some("freevpn"));

    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(sample_acct("prim-op", "tok-op", [71u8; 32])),
            owned: vec!["t-olddel".into()],
            tunnel_accounts: vec![TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-olddel".into(),
                account: sample_acct("old-del-acc", "tok-old-del", [72u8; 32]),
            }],
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([tun_olddel.clone()]));

    let post_step = Arc::new(AtomicUsize::new(0));
    let fake_after_create = h.fake.clone();
    let tun_old_hook = tun_olddel.clone();
    let tun_1_hook = tun_newaaa.clone();
    let tun_2_hook = tun_newaab.clone();
    h.fake.on("POST", "/tunnels", move |_| {
        let step = post_step.fetch_add(1, Ordering::SeqCst);
        if step == 0 {
            fake_after_create.rule(
                "GET",
                "/tunnels",
                200,
                json!([tun_old_hook.clone(), tun_1_hook.clone()]),
            );
        } else {
            fake_after_create.rule(
                "GET",
                "/tunnels",
                200,
                json!([tun_1_hook.clone(), tun_2_hook.clone()]),
            );
        }
    });
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-newaaa"}));

    let mut get_events_hits = h.hits("GET", "/events");
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    recv_timeout(&mut get_events_hits, "начальный GET /events").await;
    wait_event_reason(&mut events_rx, "ready").await;

    let spawn_apply_create = |sock_path: PathBuf, endpoint: &'static str| {
        tokio::spawn(async move {
            let s = tokio::net::UnixStream::connect(sock_path).await.unwrap();
            let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
                .await
                .unwrap();
            tokio::spawn(conn);
            let body = json!({
                "action": "create",
                "endpoint": endpoint,
                "mode": "kernel",
                "reuseAccount": false
            })
            .to_string();
            let req = hyper::Request::builder()
                .method("POST")
                .uri("/api/m/freevpn/apply")
                .header("host", "localhost")
                .header("content-type", "application/json")
                .header(HEADER_CORE_VERSION, VERSION)
                .body(Full::new(Bytes::from(body)))
                .unwrap();
            let resp = tx.send_request(req).await.unwrap();
            let status = resp.status().as_u16();
            let bytes = resp.into_body().collect().await.unwrap().to_bytes();
            (status, serde_json::from_slice::<Value>(&bytes).unwrap())
        })
    };

    // Фаза 1: пауза на PATCH warp_enabled (pendingCreate уже на диске, op_lock занят).
    let create_task_1 = spawn_apply_create(h.sock(), "162.159.192.1:2408");
    assert_eq!(recv_timeout(&mut entered_rx, "PATCH фаза 1").await, "PATCH");

    let disk_mid1: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        disk_mid1.pending_create.as_ref().map(|p| p.account.id.as_str()),
        Some("in-flight-1"),
        "pendingCreate обязан быть записан на диск до паузы на PATCH"
    );

    // Пока op_lock занят, /export обязан ответить немедленно без ожидания op_lock.
    let (s_exp, exp) = h
        .post(
            "/api/m/freevpn/export",
            &json!({"endpoint": "162.159.192.1:2408", "colo": "HEL"}),
        )
        .await;
    assert_eq!(s_exp, 200);
    assert_eq!(exp["filename"], "warp-hel.conf");

    let tunnels_before = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "GET" && r.path == "/tunnels")
        .count();

    // Шлём TunnelChanged и рвём поток событий: цикл /events обязан переподключиться
    // новым GET /events пока op_lock всё ещё захвачен, а converge обязан ждать op_lock.
    h.fake.emit(CoreEvent::TunnelChanged {
        id: "t-newaaa".parse::<TunnelId>().unwrap(),
    });
    h.fake.drop_events();
    recv_timeout(
        &mut get_events_hits,
        "повторный GET /events при занятом op_lock (converge)",
    )
    .await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }

    assert!(
        events_rx.try_recv().is_err(),
        "converge не должен завершаться и публиковать события, пока op_lock занят"
    );
    let tunnels_during = h
        .fake
        .requests()
        .iter()
        .filter(|r| r.method == "GET" && r.path == "/tunnels")
        .count();
    // Одно чтение — сверка автоподмены при переподключении (B67): `op_lock` ей не нужен.
    assert!(
        tunnels_during <= tunnels_before + 1,
        "converge не должен вызывать GET /tunnels, пока op_lock занят"
    );
    let disk_still1: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        disk_still1.pending_create.as_ref().map(|p| p.account.id.as_str()),
        Some("in-flight-1"),
        "converge не должен трогать pendingCreate активного создания"
    );

    release_tx.send(()).unwrap();
    let (s_cr1, v_cr1) = tokio::time::timeout(TEST_WAIT_TIMEOUT, create_task_1)
        .await
        .expect("таймаут create_task_1")
        .unwrap();
    assert_eq!(s_cr1, 200);
    assert_eq!(v_cr1["tunnelId"], "t-newaaa");
    wait_event_reason(&mut events_rx, "connected").await;
    // Дренируем возможное событие apply_create, пришедшее после connected, до фазы 2.
    while events_rx.try_recv().is_ok() {}

    // Фаза 2: пауза на втором PATCH -> проверяем, что tunnel.deleted тоже ждёт op_lock
    // и не блокирует цикл /events.
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-newaab"}));
    let create_task_2 = spawn_apply_create(h.sock(), "162.159.192.2:2408");
    assert_eq!(recv_timeout(&mut entered_rx, "PATCH фаза 2").await, "PATCH");

    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-olddel".parse::<TunnelId>().unwrap(),
    });
    h.fake.drop_events();
    recv_timeout(
        &mut get_events_hits,
        "третий GET /events при занятом op_lock (tunnel.deleted)",
    )
    .await;
    for _ in 0..8 {
        tokio::task::yield_now().await;
    }

    assert!(
        events_rx.try_recv().is_err(),
        "tunnel.deleted не должен публиковать событие, пока op_lock занят"
    );
    let disk_still2: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        disk_still2.owned.iter().any(|id| id == "t-olddel"),
        "tunnel.deleted не должен менять данные, пока op_lock занят"
    );

    release_tx.send(()).unwrap();
    let (s_cr2, v_cr2) = tokio::time::timeout(TEST_WAIT_TIMEOUT, create_task_2)
        .await
        .expect("таймаут create_task_2")
        .unwrap();
    assert_eq!(s_cr2, 200);
    assert_eq!(v_cr2["tunnelId"], "t-newaab");

    wait_event_reason(&mut events_rx, "tunnel_deleted").await;
    wait_event_reason(&mut events_rx, "connected").await;

    let (_s, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["owned"], json!(["t-newaaa", "t-newaab"]));
    assert_eq!(st["tunnelAccounts"].as_array().unwrap().len(), 2);

    recv_timeout(&mut del_old_rx, "DELETE /reg/old-del-acc").await;
    assert_eq!(m.stop().await, exit::OK);

    let calls = fs.calls();
    assert!(
        calls
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/old-del-acc")),
        "регистрация удалённого туннеля t-olddel должна быть снята"
    );
    assert!(
        !calls.iter().any(|c| {
            c["method"] == "DELETE"
                && (c["url"].as_str().unwrap().ends_with("/reg/in-flight-1")
                    || c["url"].as_str().unwrap().ends_with("/reg/in-flight-2"))
        }),
        "живые созданные регистрации не должны сниматься"
    );
}

// Если после неопределённого сбоя POST /tunnels на диске остался хвост `pending_create`
// (reuseAccount=true) и туннель уже жив в ядре, `account/delete`, `account/register {force:true}`,
// `account/import` и `apply swap` обязаны свести `pending_create` под `op_lock` до проверок
// занятости ключа и владения, не уничтожая регистрацию живого туннеля.
#[tokio::test]
async fn freevpn_pending_create_reconciled_before_account_ops_and_swap() {
    async fn setup_pending_live(name: &str, seed: [u8; 32]) -> (H, FetchServer, Running) {
        let mut h = H::new(name).await;
        let fs = FetchServer::install(&mut h, |req| match req["method"].as_str().unwrap_or("") {
            "DELETE" | "PATCH" => (204, String::new()),
            "POST" => (200, reg_ok_json("unexpected-reg", "tok-unexp")),
            _ => (200, "{}".to_owned()),
        });
        let primary = sample_acct("prim-bl1", "tok-bl1", seed);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(primary),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule(
            "POST",
            "/tunnels",
            500,
            json!({"code": "internal", "message": "ambiguous"}),
        );
        let fake_down = h.fake.clone();
        let break_once = Arc::new(AtomicBool::new(true));
        h.fake.on("POST", "/tunnels", move |_| {
            if break_once.swap(false, Ordering::SeqCst) {
                fake_down.rule(
                    "GET",
                    "/tunnels",
                    500,
                    json!({"code": "internal", "message": "core unreachable"}),
                );
            }
        });

        let m = h.started().await;
        let (s_fail, _) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "create",
                    "endpoint": "162.159.192.1:2408",
                    "mode": "kernel",
                    "reuseAccount": true
                }),
            )
            .await;
        assert_eq!(s_fail, 502);
        let disk_mid: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_mid.pending_create.is_some());
        assert!(disk_mid.owned.is_empty());
        assert!(disk_mid.tunnel_accounts.is_empty());

        // Ядро ожило с уже созданным туннелем t-liveaa, но событие TunnelChanged ещё не дошло.
        h.fake.rule(
            "GET",
            "/tunnels",
            200,
            json!([tunnel_json(
                "t-liveaa",
                "WARP",
                "162.159.192.1:2408",
                Some("freevpn")
            )]),
        );
        (h, fs, m)
    }

    // 1. account/delete обязан вернуть 409 key_in_use и не слать DELETE /reg/prim-bl1.
    {
        let (h, fs, m) = setup_pending_live("fv-bl1-del", [73u8; 32]).await;
        let (s, v) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
        assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")));
        assert!(
            fs.calls().is_empty(),
            "регистрация живого туннеля не должна удаляться: {:?}",
            fs.calls()
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.pending_create.is_none());
        assert_eq!(disk.owned, vec!["t-liveaa"]);
        assert_eq!(disk.tunnel_accounts.len(), 1);
        assert_eq!(disk.tunnel_accounts[0].tunnel_id, "t-liveaa");
        assert!(disk.account.is_some());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. account/register {force:true} обязан вернуть 409 key_in_use и не слать PATCH /reg/prim-bl1.
    {
        let (h, fs, m) = setup_pending_live("fv-bl1-reg", [74u8; 32]).await;
        let (s, v) = h
            .post("/api/m/freevpn/account/register", &json!({"force": true}))
            .await;
        assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")));
        assert!(
            fs.calls().is_empty(),
            "ключ живого туннеля не должен перевыпускаться: {:?}",
            fs.calls()
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.pending_create.is_none());
        assert_eq!(disk.owned, vec!["t-liveaa"]);
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. account/import нового аккаунта не должен снимать регистрацию старого, занятого t-liveaa.
    {
        let (h, fs, m) = setup_pending_live("fv-bl1-imp", [75u8; 32]).await;
        let (new_priv, _) = awgm_mod_freevpn::warp::keypair_from_secret_bytes([76u8; 32]);
        let import_raw = json!({
            "id": "imp-bl1-new",
            "token": "tok-imp-new",
            "privateKey": new_priv
        })
        .to_string();
        let (s, v) = h
            .post("/api/m/freevpn/account/import", &json!({"raw": import_raw}))
            .await;
        assert_eq!(s, 200);
        assert_eq!(v["id"], "imp-bl1-new");
        assert!(
            fs.calls().is_empty(),
            "прежняя регистрация занята живым t-liveaa и не должна сниматься: {:?}",
            fs.calls()
        );
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.pending_create.is_none());
        assert_eq!(disk.account.unwrap().id, "imp-bl1-new");
        assert_eq!(disk.tunnel_accounts.len(), 1);
        assert_eq!(disk.tunnel_accounts[0].account.id, "prim-bl1");
        assert_eq!(m.stop().await, exit::OK);
    }

    // 4. apply swap на t-liveaa до converge обязан свести pending_create и вернуть 200 (не 403).
    {
        let (h, _fs, m) = setup_pending_live("fv-bl1-swap", [77u8; 32]).await;
        h.fake.rule("PUT", "/tunnels/t-liveaa", 204, Value::Null);
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "swap",
                    "mode": "kernel",
                    "targetId": "t-liveaa",
                    "endpoint": "162.159.192.9:2408"
                }),
            )
            .await;
        assert_eq!(s, 200, "swap не должен давать ложный 403 not_owned: {v}");
        assert_eq!(v["endpoint"], "162.159.192.9:2408");
        let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk.pending_create.is_none());
        assert_eq!(disk.owned, vec!["t-liveaa"]);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Остановка модуля (`SIGTERM`) во время `force`-регистрации:
// 1. Реально дренирует отцепленный `spawn_op` до выхода `run()`: после отката `DELETE 204` на
//    первом хосте и паузы на втором хосте `pendingRegister` ещё лежит на диске до `SIGTERM`, а
//    после `m.stop()` обязан быть уже очищен на диске (без изменения `old-keep`).
// 2. При остановке до успешного `DELETE` (пауза на `PATCH`) рабочий аккаунт сохраняется, а
//    неснятый черновик `pendingRegister` с токеном остаётся на диске и снимается после перезапуска.
#[tokio::test]
async fn freevpn_sigterm_drains_detached_spawn_op_before_exit() {
    use tokio::io::AsyncWriteExt;

    // 1. Проверка реального дренажа диска при SIGTERM: до m.stop() на диске лежит pendingRegister,
    //    после m.stop() отцепленный spawn_op обязан успеть очистить его до возврата run().
    {
        let mut h = H::new("fv-sigterm-drain").await;
        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));

        let fs = FetchServer::install(&mut h, move |req| {
            let m = req["method"].as_str().unwrap_or("");
            let url = req["url"].as_str().unwrap_or("");
            match (m, url) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    (200, reg_disabled_json("half-prim", "tok-half-prim"))
                }
                ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/half-prim") => {
                    (503, "primary patch fail".to_owned())
                }
                ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/half-prim") => {
                    (204, String::new())
                }
                ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
                    let _ = entered_tx.send("POST_ALT".to_owned());
                    let _ = release_rx.lock().unwrap().recv();
                    (200, reg_ok_json("alt-never", "tok-alt-never"))
                }
                _ => panic!("неожиданный запрос: {req}"),
            }
        });
        let release_tx = release_tx_init;

        let mut old = sample_acct("old-keep", "", [80u8; 32]);
        old.has_token = false;
        old.imported = true;
        old.token_origin = TokenOrigin::Unknown;
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(old),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));

        let m = h.started().await;
        let mut sock = h
            .send_and_hold("/api/m/freevpn/account/register", &json!({"force": true}))
            .await;
        assert_eq!(
            recv_timeout(&mut entered_rx, "POST alt /reg").await,
            "POST_ALT"
        );

        let disk_mid: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(
            disk_mid.pending_register.as_ref().map(|a| a.id.as_str()),
            Some("half-prim"),
            "до SIGTERM черновик half-prim всё ещё должен лежать на диске"
        );

        let _ = sock.shutdown().await;
        drop(sock);
        assert_eq!(m.stop().await, exit::OK);

        // К моменту возврата `run()` отцепленный `spawn_op` обязан довести `cleanup_failed_new_registration`
        // и очистить уже подтверждённо удалённый черновик `pending_register`.
        let disk_after: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(
            disk_after.account.as_ref().map(|a| a.id.as_str()),
            Some("old-keep"),
            "рабочий аккаунт обязан сохраниться"
        );
        assert!(
            disk_after.pending_register.is_none(),
            "run() обязан дождаться дренажа spawn_op и очистки pendingRegister до выхода"
        );
        drop(release_tx);
        drop(fs);
    }

    // 2. Остановка до успешного DELETE (пауза на PATCH): рабочий слот не затёрт, неснятый черновик
    //    остаётся на диске с токеном, а после перезапуска снимается через run_retire_worker.
    let mut h = H::new("fv-sigterm-unretired").await;
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
    let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let fs = FetchServer::install(&mut h, move |req| {
        match req["method"].as_str().unwrap_or("") {
            "POST" => (200, reg_disabled_json("half-new", "tok-half")),
            "PATCH" => {
                let _ = entered_tx.send("PATCH".to_owned());
                let _ = release_rx.lock().unwrap().recv();
                (204, String::new())
            }
            _ => (204, String::new()),
        }
    });
    // `release_tx` объявлен после `fs`, чтобы при выходе/панике закрывался раньше `FetchServer::drop`.
    let release_tx = release_tx_init;

    let mut old = sample_acct("old-keep", "", [81u8; 32]);
    old.has_token = false;
    old.imported = true;
    old.token_origin = TokenOrigin::Unknown;
    let old_pub = old.public_key.clone();
    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(old),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));

    let m = h.started().await;
    let mut sock = h
        .send_and_hold("/api/m/freevpn/account/register", &json!({"force": true}))
        .await;
    assert_eq!(
        recv_timeout(&mut entered_rx, "PATCH warp_enabled").await,
        "PATCH"
    );

    let disk_mid: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        disk_mid.account.as_ref().map(|a| a.id.as_str()),
        Some("old-keep"),
        "рабочий аккаунт не должен затираться во время force-регистрации"
    );
    assert_eq!(
        disk_mid.pending_register.as_ref().map(|a| a.id.as_str()),
        Some("half-new"),
        "черновик half-new обязан лежать в pendingRegister до PATCH"
    );

    let _ = sock.shutdown().await;
    drop(sock);
    assert_eq!(m.stop().await, exit::OK);

    let disk_after: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let kept = disk_after
        .account
        .expect("прежний рабочий аккаунт обязан сохраниться на диске");
    assert_eq!(kept.id, "old-keep");
    assert_eq!(kept.public_key, old_pub);
    let draft_after = disk_after
        .pending_register
        .expect("черновик half-new обязан остаться на диске до подтверждённого DELETE");
    assert_eq!(draft_after.id, "half-new");
    assert_eq!(draft_after.token, "tok-half");
    drop(release_tx);
    drop(fs);

    // После перезапуска модуль переносит черновик `half-new` в `pendingRetire`, снимает его
    // через `DELETE /reg/half-new` после `/ready` и очищает диск, не трогая `old-keep`.
    let (del_tx, mut del_rx) = mpsc::unbounded_channel::<String>();
    let fs2 = FetchServer::install(&mut h, move |req| {
        if req["method"] == "DELETE" {
            let _ = del_tx.send(req["url"].as_str().unwrap_or("").to_owned());
            (204, String::new())
        } else {
            panic!("неожиданный запрос после перезапуска: {req}");
        }
    });
    let mut events_rx2 = h.hits("POST", "/events");
    let m2 = h.started().await;
    let del_url = recv_timeout(&mut del_rx, "DELETE /reg/half-new после перезапуска").await;
    assert!(del_url.ends_with("/reg/half-new"), "{del_url}");
    wait_event_reason(&mut events_rx2, "account_retired").await;
    assert_eq!(m2.stop().await, exit::OK);

    let disk_final: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk_final.account.unwrap().id, "old-keep");
    assert!(disk_final.pending_register.is_none());
    assert!(disk_final.pending_retire.is_empty());
    assert_eq!(fs2.calls().len(), 1);
}

// Сквозная проверка надёжности:
// 1. Неудачный `DELETE` при откате `warp_create` оставляет `pendingCreate` с токеном на диске,
//    а последующее сведение снимает регистрацию через `run_retire_worker` с `config.warpApiRoute`.
// 2. Брошенные `abandoned`-регистрации после отката+fallback на запасной хост ставятся в `run_retire_worker`
//    и снимаются с `config.warpApiRoute` (для `/account/register` и для `/apply create`).
// 3. `converge` до `/ready` сохраняет токены в `pendingRetire` на диске при отказе `/ready` и при
//    неудачном `DELETE` в `run_retire_worker`, убирая запись только после подтверждённого `DELETE`.
// 4. Остановка модуля во время `PATCH` ротации сохраняет рабочий аккаунт и `pendingKey`, а после
//    перезапуска рабочий ключ доступен и следующий `force: true` переиспользует тот же `pendingKey`.
#[tokio::test]
async fn freevpn_failed_delete_abandoned_retire_route_and_stop_recovery() {
    // 1. Неудачный DELETE при откате warp_create (POST /tunnels 400 + DELETE 503) оставляет
    //    pendingCreate на диске до успешного DELETE через reconcile_pending_create + run_retire_worker.
    {
        let mut h = H::new("fv-faildel-http").await;
        let allow_delete = Arc::new(AtomicBool::new(false));
        let allow_delete_in = allow_delete.clone();
        let (del_ok_tx, mut del_ok_rx) = mpsc::unbounded_channel::<Value>();
        let _fs = FetchServer::install(&mut h, move |req| {
            let m = req["method"].as_str().unwrap_or("");
            let url = req["url"].as_str().unwrap_or("");
            match m {
                "POST" if url.ends_with("/reg") => {
                    (200, reg_ok_json("faildel-1", "tok-faildel-1"))
                }
                "DELETE" if url.ends_with("/reg/faildel-1") => {
                    if allow_delete_in.load(Ordering::SeqCst) {
                        let _ = del_ok_tx.send(req.clone());
                        (204, String::new())
                    } else {
                        (503, "delete unavailable".to_owned())
                    }
                }
                _ => (200, "{}".to_owned()),
            }
        });
        let mut init = ModuleData {
            account: Some(sample_acct("prim-fd", "tok-pfd", [82u8; 32])),
            ..ModuleData::default()
        };
        init.config.warp_api_route =
            Some(FetchRoute::new("opkgtun3", &["1.1.1.1".to_owned()]).unwrap());
        std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule(
            "POST",
            "/tunnels",
            400,
            json!({"code": "invalid_body", "message": "bad"}),
        );

        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut events_rx, "ready").await;

        let (s_err, v_err) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "create",
                    "endpoint": "162.159.192.1:2408",
                    "mode": "kernel",
                    "reuseAccount": false
                }),
            )
            .await;
        assert_eq!((s_err, v_err["code"].as_str()), (400, Some("freevpn.router_refused")));

        let disk_after_fail: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let kept = disk_after_fail
            .pending_create
            .expect("при неудачном DELETE запись pendingCreate с токеном обязана остаться на диске");
        assert_eq!(kept.account.id, "faildel-1");
        assert_eq!(kept.account.token, "tok-faildel-1");

        // Сеть восстановилась: событие TunnelChanged запускает converge -> reconcile_pending_create -> run_retire_worker.
        allow_delete.store(true, Ordering::SeqCst);
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-aaaaaa".parse::<TunnelId>().unwrap(),
        });
        let del_req = recv_timeout(&mut del_ok_rx, "повторный DELETE /reg/faildel-1").await;
        assert_eq!(del_req["interface"], "opkgtun3");
        assert_eq!(del_req["dns"], json!(["1.1.1.1"]));
        wait_event_reason(&mut events_rx, "account_retired").await;

        let disk_clean: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_clean.pending_create.is_none());
        assert!(disk_clean.pending_retire.is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 2. `abandoned` после сбоя PATCH + DELETE на основном хосте и успеха на запасном хосте
    //    ставится в run_retire_worker и снимается с `config.warpApiRoute` (для register и для apply create).
    {
        let mut h = H::new("fv-abandoned-q").await;
        let reg_n = AtomicUsize::new(0);
        let (abn_del_tx, mut abn_del_rx) = mpsc::unbounded_channel::<Value>();
        let _fs = FetchServer::install(&mut h, move |req| {
            let m = req["method"].as_str().unwrap_or("");
            let url = req["url"].as_str().unwrap_or("");
            match (m, url) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    let n = reg_n.fetch_add(1, Ordering::Relaxed) + 1;
                    (
                        200,
                        reg_disabled_json(&format!("abn-{n}"), &format!("tok-abn-{n}")),
                    )
                }
                ("PATCH", u) if u.starts_with(API_BASE_PRIMARY) => {
                    (503, "primary patch down".to_owned())
                }
                ("DELETE", u) if u.starts_with(API_BASE_PRIMARY) => {
                    (503, "primary delete down".to_owned())
                }
                ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
                    let n = reg_n.load(Ordering::Relaxed);
                    (
                        200,
                        reg_ok_json(&format!("alt-ok-{n}"), &format!("tok-alt-{n}")),
                    )
                }
                ("DELETE", u) if u.starts_with(API_BASE_ALT) => {
                    let _ = abn_del_tx.send(req.clone());
                    (204, String::new())
                }
                _ => panic!("неожиданный вызов: {req}"),
            }
        });
        let mut init = ModuleData::default();
        init.config.warp_api_route =
            Some(FetchRoute::new("opkgtun3", &["1.1.1.1".to_owned()]).unwrap());
        std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-abnaaa"}));

        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        wait_event_reason(&mut events_rx, "ready").await;

        // 2a. POST /account/register -> primary PATCH/DELETE 503 -> alt OK -> abn-1 уходит в run_retire_worker.
        let (s_reg, v_reg) = h.post("/api/m/freevpn/account/register", &json!({})).await;
        assert_eq!(s_reg, 200);
        assert_eq!(v_reg["id"], "alt-ok-1");
        let del_abn1 = recv_timeout(&mut abn_del_rx, "DELETE /reg/abn-1 из run_retire_worker").await;
        assert_eq!(del_abn1["url"], format!("{API_BASE_ALT}/reg/abn-1"));
        assert_eq!(del_abn1["interface"], "opkgtun3");
        assert_eq!(del_abn1["dns"], json!(["1.1.1.1"]));
        wait_event_reason(&mut events_rx, "account_retired").await;

        // 2b. POST /apply create (reuseAccount=false) -> primary PATCH/DELETE 503 -> alt OK -> abn-2 в run_retire_worker.
        let (s_cr, v_cr) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "create",
                    "endpoint": "162.159.192.1:2408",
                    "mode": "kernel",
                    "reuseAccount": false
                }),
            )
            .await;
        assert_eq!(s_cr, 200);
        assert_eq!(v_cr["tunnelId"], "t-abnaaa");
        let del_abn2 = recv_timeout(&mut abn_del_rx, "DELETE /reg/abn-2 из run_retire_worker").await;
        assert_eq!(del_abn2["url"], format!("{API_BASE_ALT}/reg/abn-2"));
        assert_eq!(del_abn2["interface"], "opkgtun3");
        assert_eq!(del_abn2["dns"], json!(["1.1.1.1"]));
        wait_event_reason(&mut events_rx, "account_retired").await;

        let disk_done: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_done.pending_retire.is_empty());
        assert_eq!(m.stop().await, exit::OK);
    }

    // 3. `converge` до `/ready` сохраняет устаревшие аккаунты в `pendingRetire` на диске:
    //    при отказе `/ready` (500) и при отказе `DELETE` (503) токен не теряется,
    //    а снимается и стирается только после подтверждённого `DELETE` (204).
    {
        let mut h = H::new("fv-preready-retire").await;
        let stale = sample_acct("pre-ready-stale", "tok-pre-ready", [83u8; 32]);
        let sentinel = sample_acct("pre-ready-sentinel", "tok-pre-sent", [85u8; 32]);
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-dead22".into(), "t-sent22".into()],
                tunnel_accounts: vec![
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-dead22".into(),
                        account: stale,
                    },
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-sent22".into(),
                        account: sentinel,
                    },
                ],
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule(
            "POST",
            "/ready",
            500,
            json!({"code": "internal", "message": "ready failed"}),
        );

        let fs_none = FetchServer::install(&mut h, |req| {
            panic!("до /ready запросов к Cloudflare быть не должно: {req}")
        });
        let m1 = h.spawn();
        assert_eq!(
            tokio::time::timeout(TEST_WAIT_TIMEOUT, m1.task)
                .await
                .expect("таймаут выхода при ready 500")
                .unwrap(),
            exit::CORE_GONE
        );
        assert!(fs_none.calls().is_empty());
        drop(fs_none);

        let disk_after_500: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_after_500.tunnel_accounts.is_empty());
        assert_eq!(disk_after_500.pending_retire.len(), 2);
        assert_eq!(disk_after_500.pending_retire[0].id, "pre-ready-stale");
        assert_eq!(disk_after_500.pending_retire[0].token, "tok-pre-ready");

        // Второй запуск: /ready = 204, DELETE для pre-ready-stale возвращает 503 на обоих хостах,
        // а следующий за ним в FIFO-очереди sentinel получает 204 и публикует `account_retired`,
        // гарантируя завершение обоих HTTP 503 до `m2.stop()`.
        h.fake.rule("POST", "/ready", 204, Value::Null);
        let (tried_tx, mut tried_rx) = mpsc::unbounded_channel::<String>();
        let fs_503 = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if req["method"] == "DELETE" && url.ends_with("/reg/pre-ready-stale") {
                let _ = tried_tx.send(url.to_owned());
                (503, "cf down".to_owned())
            } else if req["method"] == "DELETE" && url.ends_with("/reg/pre-ready-sentinel") {
                (204, String::new())
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });
        let mut events_rx2 = h.hits("POST", "/events");
        let m2 = h.started().await;
        let u1 = recv_timeout(&mut tried_rx, "попытка DELETE 1 (primary)").await;
        let u2 = recv_timeout(&mut tried_rx, "попытка DELETE 2 (alt)").await;
        assert_eq!(u1, format!("{API_BASE_PRIMARY}/reg/pre-ready-stale"));
        assert_eq!(u2, format!("{API_BASE_ALT}/reg/pre-ready-stale"));
        wait_event_reason(&mut events_rx2, "account_retired").await;
        assert_eq!(m2.stop().await, exit::OK);
        drop(fs_503);

        let disk_after_del_503: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_after_del_503.pending_retire.len(), 1);
        assert_eq!(disk_after_del_503.pending_retire[0].id, "pre-ready-stale");

        // Третий запуск: DELETE возвращает 204 -> запись убирается с диска.
        let (ok_tx, mut ok_rx) = mpsc::unbounded_channel::<String>();
        let _fs_204 = FetchServer::install(&mut h, move |req| {
            if req["method"] == "DELETE" {
                let _ = ok_tx.send(req["url"].as_str().unwrap_or("").to_owned());
                (204, String::new())
            } else {
                panic!("неожиданный вызов: {req}");
            }
        });
        let mut events_rx = h.hits("POST", "/events");
        let m3 = h.started().await;
        let u_ok = recv_timeout(&mut ok_rx, "успешный DELETE /reg/pre-ready-stale").await;
        assert!(u_ok.ends_with("/reg/pre-ready-stale"));
        wait_event_reason(&mut events_rx, "account_retired").await;
        assert_eq!(m3.stop().await, exit::OK);

        let disk_clean: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_clean.pending_retire.is_empty());
    }

    // 4. Остановка модуля во время PATCH ротации: рабочий ключ не потерян, pendingKey сохранён,
    //    после перезапуска экспорт использует рабочий ключ, а повторный force=true шлёт тот же pendingKey.
    {
        let mut h = H::new("fv-stop-patch-pk").await;
        let old = sample_acct("rot-stop-1", "tok-rot-stop", [84u8; 32]);
        let old_priv = old.private_key.clone();
        let old_pub = old.public_key.clone();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(old),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));

        let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let fs1 = FetchServer::install(&mut h, move |req| {
            assert_eq!(req["method"], "PATCH");
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            let _ = entered_tx.send(body["key"].as_str().unwrap().to_owned());
            let _ = release_rx.lock().unwrap().recv();
            (204, String::new())
        });
        let release_tx = release_tx_init;

        let m1 = h.started().await;
        let sock = h
            .send_and_hold("/api/m/freevpn/account/register", &json!({"force": true}))
            .await;
        let key1 = recv_timeout(&mut entered_rx, "PATCH key1").await;
        assert_ne!(key1, old_pub);
        drop(sock);
        assert_eq!(m1.stop().await, exit::OK);
        drop(release_tx);
        drop(fs1);

        let disk_mid: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(
            disk_mid.account.as_ref().unwrap().public_key,
            old_pub,
            "после остановки на PATCH основной слот обязан сохранить рабочий ключ"
        );
        assert_eq!(
            disk_mid.pending_key.as_ref().map(|pk| pk.public_key.as_str()),
            Some(key1.as_str()),
            "после остановки на PATCH новый ключ обязан остаться в pendingKey"
        );

        // Перезапуск: экспорт всё ещё отдаёт рабочий старый ключ, а повторный force=true шлёт key1.
        let key1_in = key1.clone();
        let fs2 = FetchServer::install(&mut h, move |req| {
            assert_eq!(req["method"], "PATCH");
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            assert_eq!(
                body["key"], key1_in,
                "повторный перевыпуск после остановки обязан отправить прежний pendingKey"
            );
            (204, String::new())
        });
        let m2 = h.started().await;
        let (s_exp, exp) = h
            .post(
                "/api/m/freevpn/export",
                &json!({"endpoint": "162.159.192.1:2408"}),
            )
            .await;
        assert_eq!(s_exp, 200);
        assert!(
            exp["content"].as_str().unwrap().contains(&old_priv),
            "до подтверждения PATCH рабочий ключ остаётся действующим"
        );

        let (s_rot, rot) = h
            .post("/api/m/freevpn/account/register", &json!({"force": true}))
            .await;
        assert_eq!(s_rot, 200);
        assert_eq!(rot["publicKey"], key1);
        assert_eq!(fs2.calls().len(), 1);
        let disk_done: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_done.account.unwrap().public_key, key1);
        assert!(disk_done.pending_key.is_none());
        assert_eq!(m2.stop().await, exit::OK);
    }
}

// Сквозные регрессии B4 и B5:
// 1. Повторный импорт того же аккаунта во время уже летящего `DELETE /reg/{id}` отклоняется `409`,
//    не позволяя импортировать уничтожаемую на сервере регистрацию.
// 2. Повторный импорт аккаунта из `pendingRetire` до начала его `DELETE` в `run_retire_worker`
//    полностью отменяет снятие (запрос `DELETE` для повторно импортированного аккаунта не уходит).
// 3. Остановка модуля (`SIGTERM`) во время `PUT /account` при `POST /apply create` с платной
//    лицензией не создаёт бесплатный туннель в ядре (`0` вызовов `POST /tunnels`), сохраняет
//    `pendingCreate` на диске, а после перезапуска снимает неиспользованную регистрацию.
#[tokio::test]
async fn freevpn_b4_b5_retire_reimport_race_and_cancel_no_unlicensed_tunnel() {
    // 1. Повторный импорт во время летящего DELETE -> 409 freevpn.conflict.
    {
        let mut h = H::new("fv-b4-inflight").await;
        let acct = sample_acct("race-1", "tok-race-1", [86u8; 32]);
        let reimport_raw = json!({
            "id": acct.id,
            "token": acct.token,
            "privateKey": acct.private_key,
        })
        .to_string();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(acct),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));

        let (del_entered_tx, mut del_entered_rx) = mpsc::unbounded_channel::<()>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let _fs = FetchServer::install(&mut h, move |req| {
            assert_eq!(req["method"], "DELETE");
            assert!(req["url"].as_str().unwrap().ends_with("/reg/race-1"));
            // Маршрут запроса на удаление действует и на снятие регистрации.
            assert_eq!((&req["interface"], &req["dns"]), (&json!("wg7"), &json!(["9.9.9.9"])));
            let _ = del_entered_tx.send(());
            let _ = release_rx.lock().unwrap().recv();
            (204, String::new())
        });
        let release_tx = release_tx_init;

        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        let sock_path = h.sock();
        let del_task = tokio::spawn(async move {
            let s = tokio::net::UnixStream::connect(sock_path).await.unwrap();
            let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
                .await
                .unwrap();
            tokio::spawn(conn);
            let req = hyper::Request::builder()
                .method("POST")
                .uri("/api/m/freevpn/account/delete")
                .header("host", "localhost")
                .header("content-type", "application/json")
                .header(HEADER_CORE_VERSION, VERSION)
                .body(Full::new(Bytes::from(r#"{"ifname":"wg7","dns":["9.9.9.9"]}"#)))
                .unwrap();
            let resp = tx.send_request(req).await.unwrap();
            resp.status().as_u16()
        });

        recv_timeout(&mut del_entered_rx, "вход DELETE /reg/race-1").await;
        let (s_imp, v_imp) = h
            .post("/api/m/freevpn/account/import", &json!({"raw": reimport_raw}))
            .await;
        assert_eq!(
            (s_imp, v_imp["code"].as_str()),
            (409, Some("freevpn.conflict")),
            "повторный импорт аккаунта во время летящего DELETE обязан вернуть 409: {v_imp}"
        );
        let (_s_st, st_mid) = h.get("/api/m/freevpn/state").await;
        assert!(st_mid["account"].is_null());

        release_tx.send(()).unwrap();
        let del_status = tokio::time::timeout(TEST_WAIT_TIMEOUT, del_task)
            .await
            .expect("таймаут account/delete")
            .unwrap();
        assert_eq!(del_status, 200);
        wait_event_reason(&mut events_rx, "account_retired").await;
        assert_eq!(m.stop().await, exit::OK);
        let disk_done: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_done.account.is_none());
        assert!(disk_done.pending_retire.is_empty());
    }

    // 2. Повторный импорт ДО запуска DELETE в run_retire_worker отменяет DELETE полностью.
    //    Третий сторожевой элемент `tail-1` в FIFO-очереди гарантирует, что run_retire_worker
    //    детерминированно прошёл мимо `reimp-1` до вызова `m.stop()`.
    {
        let mut h = H::new("fv-b4-reimport-skip").await;
        let blk = sample_acct("blk-1", "tok-blk-1", [87u8; 32]);
        let reimp = sample_acct("reimp-1", "tok-reimp-1", [88u8; 32]);
        let tail = sample_acct("tail-1", "tok-tail-1", [90u8; 32]);
        let reimport_raw = json!({
            "id": reimp.id,
            "token": reimp.token,
            "privateKey": reimp.private_key,
        })
        .to_string();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                owned: vec!["t-blka22".into(), "t-reim22".into(), "t-tail22".into()],
                tunnel_accounts: vec![
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-blka22".into(),
                        account: blk,
                    },
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-reim22".into(),
                        account: reimp,
                    },
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-tail22".into(),
                        account: tail,
                    },
                ],
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));

        let (blk_entered_tx, mut blk_entered_rx) = mpsc::unbounded_channel::<()>();
        let (tail_del_tx, mut tail_del_rx) = mpsc::unbounded_channel::<()>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let fs = FetchServer::install(&mut h, move |req| {
            let url = req["url"].as_str().unwrap_or("");
            if req["method"] == "DELETE" && url.ends_with("/reg/blk-1") {
                let _ = blk_entered_tx.send(());
                let _ = release_rx.lock().unwrap().recv();
                (204, String::new())
            } else if req["method"] == "DELETE" && url.ends_with("/reg/tail-1") {
                let _ = tail_del_tx.send(());
                (204, String::new())
            } else {
                panic!("DELETE для повторно импортированного reimp-1 не должен отправляться: {req}");
            }
        });
        let release_tx = release_tx_init;

        let mut events_rx = h.hits("POST", "/events");
        let m = h.started().await;
        recv_timeout(&mut blk_entered_rx, "пауза run_retire_worker на DELETE /reg/blk-1").await;

        let (s_imp, v_imp) = h
            .post("/api/m/freevpn/account/import", &json!({"raw": reimport_raw}))
            .await;
        assert_eq!(s_imp, 200, "повторный импорт ожидающего в очереди аккаунта: {v_imp}");
        assert_eq!(v_imp["id"], "reimp-1");

        release_tx.send(()).unwrap();
        wait_event_reason(&mut events_rx, "account_retired").await;
        recv_timeout(&mut tail_del_rx, "сторожевой DELETE /reg/tail-1 после пропуска reimp-1").await;
        wait_event_reason(&mut events_rx, "account_retired").await;
        assert_eq!(m.stop().await, exit::OK);

        let calls = fs.calls();
        assert_eq!(
            calls.len(),
            2,
            "должны уйти только DELETE /reg/blk-1 и сторожевой /reg/tail-1 без reimp-1: {calls:?}"
        );
        assert!(calls[0]["url"].as_str().unwrap().ends_with("/reg/blk-1"));
        assert!(calls[1]["url"].as_str().unwrap().ends_with("/reg/tail-1"));
        let disk_done: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert_eq!(disk_done.account.unwrap().id, "reimp-1");
        assert!(disk_done.pending_retire.is_empty());
    }

    // 3. B5: SIGTERM во время PUT /account в POST /apply create не создаёт бесплатный туннель.
    {
        let mut h = H::new("fv-b5-cancel-create").await;
        let mut paid = sample_acct("paid-b5-http", "tok-pb5-http", [89u8; 32]);
        paid.warp_plus = true;
        paid.account_type = "unlimited".to_owned();
        paid.license = "PAID-B5-HTTP".to_owned();
        std::fs::write(
            h.data(),
            serde_json::to_vec_pretty(&ModuleData {
                account: Some(paid),
                ..ModuleData::default()
            })
            .unwrap(),
        )
        .unwrap();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-bfiv22"}));

        let (put_entered_tx, mut put_entered_rx) = mpsc::unbounded_channel::<()>();
        let (release_tx_init, release_rx) = std::sync::mpsc::channel::<()>();
        let release_rx = Arc::new(Mutex::new(release_rx));
        let fs1 = FetchServer::install(&mut h, move |req| {
            let m = req["method"].as_str().unwrap_or("");
            let url = req["url"].as_str().unwrap_or("");
            match m {
                "POST" if url.ends_with("/reg") => (200, reg_ok_json("b5-tun", "tok-b5-tun")),
                "PUT" if url.ends_with("/reg/b5-tun/account") => {
                    let _ = put_entered_tx.send(());
                    let _ = release_rx.lock().unwrap().recv();
                    (200, "{}".to_owned())
                }
                _ => panic!("неожиданный вызов: {req}"),
            }
        });
        let release_tx = release_tx_init;

        let m1 = h.started().await;
        let sock = h
            .send_and_hold(
                "/api/m/freevpn/apply",
                &json!({
                    "action": "create",
                    "endpoint": "162.159.192.1:2408",
                    "mode": "kernel",
                    "reuseAccount": false
                }),
            )
            .await;
        recv_timeout(&mut put_entered_rx, "PUT /reg/b5-tun/account").await;
        drop(sock);
        assert_eq!(m1.stop().await, exit::OK);
        drop(release_tx);
        drop(fs1);

        let created_posts = h
            .fake
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == "/tunnels")
            .count();
        assert_eq!(
            created_posts, 0,
            "при остановке во время переноса лицензии туннель в ядре не должен создаваться"
        );
        let disk_mid: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        let kept = disk_mid
            .pending_create
            .expect("pendingCreate обязан остаться на диске для снятия при перезапуске");
        assert_eq!(kept.account.id, "b5-tun");
        assert_eq!(kept.account.token, "tok-b5-tun");

        // После перезапуска неиспользованная регистрация b5-tun снимается через run_retire_worker.
        let (del_tx, mut del_rx) = mpsc::unbounded_channel::<String>();
        let _fs2 = FetchServer::install(&mut h, move |req| {
            if req["method"] == "DELETE" {
                let _ = del_tx.send(req["url"].as_str().unwrap_or("").to_owned());
                (204, String::new())
            } else {
                panic!("неожиданный вызов после перезапуска: {req}");
            }
        });
        let mut events_rx2 = h.hits("POST", "/events");
        let m2 = h.started().await;
        let del_url = recv_timeout(&mut del_rx, "DELETE /reg/b5-tun после перезапуска").await;
        assert!(del_url.ends_with("/reg/b5-tun"), "{del_url}");
        wait_event_reason(&mut events_rx2, "account_retired").await;
        assert_eq!(m2.stop().await, exit::OK);

        let disk_clean: ModuleData =
            serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
        assert!(disk_clean.pending_create.is_none());
        assert!(disk_clean.pending_retire.is_empty());
    }
}

// Сквозная регрессия C1 / B5: `POST /account/register` с `force: true` и `relayUrl` при
// устаревшем туннеле `reuseAccount = true` в `tunnel_accounts` не отправляет `DELETE`
// для сохранённой платной регистрации WARP+, тогда как сторонний устаревший выделенный
// аккаунт штатно снимается через `run_retire_worker`.
#[tokio::test]
async fn freevpn_c1_b5_paid_register_with_stale_tunnel_skips_old_delete() {
    let mut h = H::new("fv-c1-b5-stale").await;
    let mut old_paid = sample_acct("old-paid", "tok-old-paid", [91u8; 32]);
    old_paid.warp_plus = true;
    old_paid.account_type = "unlimited".to_owned();
    old_paid.license = "LIC-C1-HTTP".to_owned();
    let ded_stale = sample_acct("ded-stale", "tok-ded-stale", [92u8; 32]);

    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(old_paid.clone()),
            owned: vec!["t-dead22".into(), "t-ded222".into()],
            tunnel_accounts: vec![
                TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-dead22".into(),
                    account: old_paid,
                },
                TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-ded222".into(),
                    account: ded_stale,
                },
            ],
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();

    // На старте оба туннеля ещё живы, поэтому `converge` сохраняет обе записи в `tunnel_accounts`.
    let t_reuse = tunnel_json("t-dead22", "WARP Reuse", "162.159.192.1:2408", Some("freevpn"));
    let t_ded = tunnel_json("t-ded222", "WARP Ded", "162.159.192.2:2408", Some("freevpn"));
    h.fake.rule("GET", "/tunnels", 200, json!([t_reuse, t_ded]));

    let (ded_del_tx, mut ded_del_rx) = mpsc::unbounded_channel::<()>();
    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        match method {
            "POST" if url == "https://relay.example/v0a4005/reg" => {
                (200, reg_ok_json("fresh-c1", "tok-fresh-c1"))
            }
            "DELETE" if url.ends_with("/reg/ded-stale") => {
                let _ = ded_del_tx.send(());
                (204, String::new())
            }
            _ => panic!("DELETE для платной old-paid (или лишний запрос) запрещён: {req}"),
        }
    });

    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    // Дожидаемся публикации `ready`, чтобы `run_retire_worker` гарантированно уже стартовала.
    wait_event_reason(&mut events_rx, "ready").await;

    // Оба туннеля удалены в ядре, но `tunnel.deleted` / `converge` ещё не очистили `tunnel_accounts`.
    h.fake.rule("GET", "/tunnels", 200, json!([]));

    let (s_reg, v_reg) = h
        .post(
            "/api/m/freevpn/account/register",
            &json!({"force": true, "relayUrl": "https://relay.example"}),
        )
        .await;
    assert_eq!(s_reg, 200, "перевыпуск через relay обязан завершиться 200: {v_reg}");
    assert_eq!(v_reg["id"], "fresh-c1");

    recv_timeout(&mut ded_del_rx, "сторожевой DELETE /reg/ded-stale из run_retire_worker").await;
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert_eq!(m.stop().await, exit::OK);

    let calls = fs.calls();
    assert_eq!(
        calls.len(),
        2,
        "должны уйти только POST /reg на relay и DELETE /reg/ded-stale без DELETE /reg/old-paid: {calls:?}"
    );
    assert_eq!(calls[0]["method"], "POST");
    assert_eq!(calls[0]["url"], "https://relay.example/v0a4005/reg");
    assert_eq!(calls[1]["method"], "DELETE");
    assert!(calls[1]["url"].as_str().unwrap().ends_with("/reg/ded-stale"));

    let disk_done: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk_done.account.unwrap().id, "fresh-c1");
    assert!(disk_done.owned.is_empty());
    assert!(disk_done.tunnel_accounts.is_empty());
    assert!(disk_done.pending_retire.is_empty());
}

// Хук удаления `awgm-mod-freevpn uninstall` завершается с кодом 0 (MODULES.md §4).
#[test]
fn freevpn_uninstall_hook_exits_zero() {
    let status = Command::new(env!("CARGO_BIN_EXE_awgm-mod-freevpn"))
        .arg("uninstall")
        .status()
        .expect("запуск awgm-mod-freevpn uninstall");
    assert!(status.success(), "uninstall вернул {status}");
}

// Манифест валиден и совпадает с кодом, пункт меню ведёт на страницу модуля; прямых println!/eprintln!/dbg! нет.
#[test]
fn freevpn_manifest_matches_code_and_logs_only_via_log() {
    let raw = include_bytes!("../manifest.json");
    let m = Manifest::parse(&stamp(raw, VERSION).unwrap()).unwrap();
    assert_eq!(m.name.as_str(), NAME);
    assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
    assert_eq!(
        m.executors,
        [Executor {
            name: "warpscout".into(),
            path: "bin/awgm-warpscout".into(),
        }]
    );
    assert_eq!(m.resources, [RESOURCE_STATE]);
    assert_eq!(m.streams, [STREAM_SCAN, STREAM_FIND_JUNK, STREAM_GET_WARP]);
    assert_eq!(
        m.menu,
        [MenuItem {
            section: Section::Shell(ShellSection::Internet),
            id: "freevpn".into(),
            href: "/free-vpn".into(),
            label: L10n {
                ru: "Бесплатные VPN".into(),
                en: "Free VPN".into(),
            },
            order: 300,
        }]
    );
    assert_eq!(m.title, m.menu[0].label, "модуль и страница зовутся одинаково");
    assert_eq!(m.ui.routes, ["/free-vpn"]);
    assert_eq!(
        m.capabilities,
        [
            Capability::TunnelsRead,
            Capability::TunnelsWrite,
            Capability::NdmsRead,
        ]
    );
    assert_eq!(m.schema, DATA_SCHEMA_VERSION);

    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let forbidden = ["println", "eprintln", "print", "eprint", "dbg"];
    let mut files = 0usize;
    let mut dirs = vec![src];
    while let Some(dir) = dirs.pop() {
        for entry in std::fs::read_dir(&dir).unwrap() {
            let p = entry.unwrap().path();
            if p.is_dir() {
                dirs.push(p);
            } else if p.extension().is_some_and(|e| e == "rs") {
                let code = std::fs::read_to_string(&p).unwrap();
                for mac in forbidden {
                    assert!(
                        !code.contains(&format!("{mac}!(")),
                        "запрещённый макрос {mac}! в {}",
                        p.display()
                    );
                }
                files += 1;
            }
        }
    }
    assert!(files >= 14);
}

// Сквозной HTTP e2e сканера (B20–B30, B38, B40, B42):
// - GET /targets отдаёт link.kernel (opkgtun3, не OpkgTun3), defaultRoute, routes;
// - POST /scan/start при занятом ключе туннеля регистрирует и сохраняет отдельный scanAccount;
// - инвалидации freevpn.state публикуются всегда (scan_started / scan_finished), а потоки — только при viewers;
// - POST /apply (swap) и POST /export применяют переданную маску `awg`.
#[tokio::test]
async fn freevpn_scanner_items_8_9_11_12_http_e2e() {
    let mut h = H::new("fv-scan-e2e").await;
    let stdin_log = h.d.join("warpscout-stdin.jsonl");
    let fetch_fifo = h.d.join("scan-fetch.fifo");
    let mut fetch_tap = FifoTap::new(&fetch_fifo);

    // Фейковый awgm-fetch регистрирует отдельный слот scanAccount и отмечает вызов в FIFO.
    h.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r line\nprintf '%s\\n' \"$line\" > '{}'\nprintf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"scan-slot-1\",\"token\":\"tok-scan-1\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n",
        fetch_fifo.display(),
        WARP_PEER_PUBLIC_KEY,
    ));

    // Фейковый awgm-warpscout записывает stdin JSON в файл и выдаёт 1 hit + done.
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\nprintf '{{\"type\":\"start\",\"total\":1}}\\n'\nprintf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.5:2408\",\"handshake_ms\":22,\"ping_ms\":35,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\nprintf '{{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":40}}\\n'\n",
        stdin_log.display(),
    ));

    let primary = sample_acct("prim-1", "tok-prim-1", [61u8; 32]);
    let primary_priv = primary.private_key.clone();
    let primary_pub = primary.public_key.clone();
    let initial = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-own223".into(),
            account: primary,
        }],
        owned: vec!["t-own223".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();

    let mut own_tun = tunnel_json("t-own223", "WARP", "162.159.192.1:2408", Some("freevpn"));
    own_tun["link"] = json!({"ndms": "OpkgTun3", "kernel": "opkgtun3"});
    own_tun["publicKey"] = json!(primary_pub);
    own_tun["defaultRoute"] = json!(false);
    h.fake.rule("GET", "/tunnels", 200, json!([own_tun]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-own222"}));
    h.fake.rule("PUT", "/tunnels/t-own223", 204, Value::Null);

    let m = h.started().await;

    // 1. GET /state показывает scannerAvailable=true и пустые scanner/findJunk.
    let (s_st, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st["scannerAvailable"], true);
    assert_eq!(st["scanner"]["running"], false);
    assert_eq!(st["findJunk"]["best"], Value::Null);

    // 2. GET /targets отдаёт link.kernel ("opkgtun3", не "OpkgTun3") и routes.
    let (s_tgt, tgt) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s_tgt, 200);
    assert_eq!(tgt["targets"][0]["iface"], "opkgtun3");
    assert_eq!(tgt["obfuscationSources"][0]["iface"], "opkgtun3");
    assert_eq!(tgt["routes"][0]["name"], "opkgtun3");
    assert_eq!(tgt["routes"][0]["kind"], "warp");
    assert_eq!(tgt["routes"][0]["tunnelId"], "t-own223");

    // 3. При viewers=false запуск скана регистрирует отдельный scanAccount
    //    и публикует invalidate(freevpn.state) для scan_started и scan_finished без stream-событий.
    let mut events_rx = h.hits("POST", "/events");
    let (s_scan, scan_res) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({
                "endpoints": ["162.159.192.5:2408"],
                "maxHits": 5
            }),
        )
        .await;
    assert_eq!(s_scan, 200);
    assert_eq!(scan_res["running"], true);
    assert_eq!(scan_res["runId"], 1);

    let fetch_req = fetch_tap.next_request().await;
    assert_eq!(fetch_req["method"], "POST");
    assert_eq!(
        fetch_req["url"],
        "https://api.devices.cloudflare.com/v0a4005/reg"
    );

    let mut saw_started = false;
    let mut saw_finished = false;
    let mut saw_stream_without_viewers = false;
    while !saw_finished {
        let ev = recv_timeout(&mut events_rx, "событие скана").await;
        if ev.body.get("stream").is_some() {
            saw_stream_without_viewers = true;
        }
        if ev.body["resource"] == RESOURCE_STATE {
            if ev.body["reason"] == "scan_started" {
                saw_started = true;
            }
            if ev.body["reason"] == "scan_finished" {
                saw_finished = true;
            }
        }
    }
    assert!(saw_started, "ожидалась инвалидация scan_started");
    assert!(!saw_stream_without_viewers, "без viewers поток публиковаться не должен");

    // Ключ в stdin awgm-warpscout — отдельный scanAccount, НЕ ключ занятого туннеля.
    let logged_lines: Vec<String> = std::fs::read_to_string(&stdin_log)
        .unwrap()
        .lines()
        .map(str::to_owned)
        .collect();
    assert_eq!(logged_lines.len(), 1);
    let sent_params: Value = serde_json::from_str(&logged_lines[0]).unwrap();
    assert_ne!(
        sent_params["private_key"].as_str(),
        Some(primary_priv.as_str()),
        "скан должен идти ключом отдельного scanAccount, не прерывая туннель"
    );
    assert_eq!(sent_params["tunnel_ip"], "172.16.0.3");

    // 4. Повторный скан при viewers=true переиспользует сохранённый scanAccount без сети
    //    и публикует поток freevpn.scan.
    h.fake.emit(CoreEvent::Viewers { present: true });
    h.fake.emit(CoreEvent::Connected {
        core_version: VERSION.to_owned(),
        instance_id: "sync-viewers".to_owned(),
    });
    loop {
        let ev = recv_timeout(&mut events_rx, "синхронизация viewers").await;
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "connected" {
            break;
        }
    }

    let (_s, state_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(state_after["scanner"]["hits"][0]["endpoint"], "162.159.192.5:2408");
    assert_eq!(state_after["scanner"]["hits"][0]["colo"], "HEL");

    let (s_scan2, _) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.5:2408"]}),
        )
        .await;
    assert_eq!(s_scan2, 200);
    let mut saw_stream_with_viewers = false;
    loop {
        let ev = recv_timeout(&mut events_rx, "событие второго скана").await;
        if ev.body["stream"] == STREAM_SCAN {
            saw_stream_with_viewers = true;
        }
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "scan_finished" {
            break;
        }
    }
    assert!(saw_stream_with_viewers, "при viewers=true ожидался поток freevpn.scan");
    assert!(
        fetch_tap.rx.try_recv().is_err(),
        "повторный скан обязан переиспользовать сохранённый scanAccount"
    );

    // 5. POST /apply (swap) и POST /export применяют переданную маску `awg`.
    let hit_awg = json!({
        "signatureProfile": "custom",
        "jc": 6,
        "jmin": 25,
        "jmax": 75,
        "i1": "<b 0xdeadbeef>",
        "timingJitter": true
    });
    let mut put_hits = h.hits("PUT", "/tunnels/t-own223");
    let (s_sw, _) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap",
                "mode": "kernel",
                "targetId": "t-own223",
                "endpoint": "162.159.192.5:2408",
                "protocol": "awg",
                "awg": hit_awg
            }),
        )
        .await;
    assert_eq!(s_sw, 200);
    let put = recv_timeout(&mut put_hits, "PUT /tunnels/t-own223").await;
    assert_eq!(put.body["interface"]["awg"]["jc"], 6);
    assert_eq!(put.body["interface"]["awg"]["jmin"], 25);
    assert_eq!(put.body["interface"]["awg"]["jmax"], 75);
    assert_eq!(put.body["interface"]["awg"]["i1"], "<b 0xdeadbeef>");

    let (s_exp, exp) = h
        .post(
            "/api/m/freevpn/export",
            &json!({
                "endpoint": "162.159.192.5:2408",
                "colo": "HEL",
                "protocol": "awg",
                "awg": hit_awg
            }),
        )
        .await;
    assert_eq!(s_exp, 200);
    let conf = exp["content"].as_str().unwrap();
    assert!(conf.contains("Jc = 6"), "{conf}");
    assert!(conf.contains("I1 = <b 0xdeadbeef>"), "{conf}");

    assert_eq!(m.stop().await, exit::OK);
}

// B40, B43: kernel-имена интерфейсов и маршрут по умолчанию в GET /targets и POST /scan/start:
// - GET /targets читает NDMS-интерфейсы и show/ip/route, возвращает WAN-маршруты (kind="wan",
//   defaultRoute=true на ppp0) и исключает protected-туннели и LAN-бриджи из routes;
// - POST /scan/start при пустом ifname передаёт default WAN ("ppp0", не "") в stdin awgm-warpscout;
// - IPv6 endpoint в POST /scan/start отклоняется 400 freevpn.invalid_input.
#[tokio::test]
async fn freevpn_targets_ndms_default_wan_routes_and_protected_excluded() {
    let h = H::new("fv-ndms-wan").await;
    let stdin_log = h.d.join("warpscout-wan.jsonl");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\nprintf '{{\"type\":\"start\",\"total\":1}}\\n'\nprintf '{{\"type\":\"done\",\"scanned\":1,\"hits\":0,\"elapsed_ms\":10}}\\n'\n",
        stdin_log.display(),
    ));

    let primary = sample_acct("wan-prim", "tok-wan-prim", [63u8; 32]);
    let own_acct = sample_acct("wan-own", "tok-wan-own", [64u8; 32]);
    let own_pub = own_acct.public_key.clone();
    let initial = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-own223".into(),
            account: own_acct,
        }],
        owned: vec!["t-own223".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();

    let mut own_tun = tunnel_json("t-own223", "WARP Own", "162.159.192.1:2408", Some("freevpn"));
    own_tun["link"] = json!({"ndms": "OpkgTun3", "kernel": "opkgtun3"});
    own_tun["publicKey"] = json!(own_pub);
    own_tun["defaultRoute"] = json!(false);

    let mut foreign_tun = tunnel_json("t-for444", "WARP Foreign", "162.159.192.2:2408", None);
    foreign_tun["link"] = json!({"ndms": "OpkgTun4", "kernel": "opkgtun4"});
    foreign_tun["defaultRoute"] = json!(false);

    let mut err_tun = tunnel_json("t-err555", "WARP Broken", "162.159.192.3:2408", Some("freevpn"));
    err_tun["state"] = json!("error");
    err_tun["reason"] = json!("handshake failed");
    err_tun["stale"] = json!(true);
    err_tun["defaultRoute"] = json!(false);

    h.fake
        .rule("GET", "/tunnels", 200, json!([own_tun, foreign_tun, err_tun]));
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([
            {
                "id": "PPPoE0",
                "type": "PPPoE",
                "description": "ISP PPPoE",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "198.51.100.7",
                "kernel": "ppp0"
            },
            {
                "id": "GigabitEthernet0/Vlan2",
                "type": "Vlan",
                "description": "ISP VLAN",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "203.0.113.5",
                "kernel": "eth3.2"
            },
            {
                "id": "GigabitEthernet1",
                "type": "GigabitEthernet",
                "description": "Backup ISP",
                "state": "down",
                "linkUp": false,
                "conf": "running",
                "address": "",
                "kernel": "eth3"
            },
            {
                "id": "Bridge0",
                "type": "Bridge",
                "description": "Home",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "192.168.1.1",
                "kernel": "br0"
            },
            {
                "id": "OpkgTun3",
                "type": "OpkgTun",
                "description": "WARP Own",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "172.16.0.2",
                "kernel": "opkgtun3"
            }
        ]),
    );
    h.fake.rule(
        "GET",
        "/ndms/rci/show/ip/route",
        200,
        json!([
            {"destination": "0.0.0.0/0", "gateway": "198.51.100.1", "interface": "PPPoE0"}
        ]),
    );

    let m = h.started().await;

    let (s_tgt, tgt) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s_tgt, 200);
    let routes = tgt["routes"].as_array().expect("routes array");
    let wan_ppp = routes
        .iter()
        .find(|r| r["name"] == "ppp0")
        .expect("ожидался WAN-маршрут ppp0");
    assert_eq!(wan_ppp["kind"], "wan");
    assert_eq!(wan_ppp["label"], "ISP PPPoE");
    assert_eq!(wan_ppp["up"], true);
    assert_eq!(wan_ppp["defaultRoute"], true);
    assert_eq!(wan_ppp["tunnelId"], "");

    let wan_vlan = routes
        .iter()
        .find(|r| r["name"] == "eth3.2")
        .expect("ожидался VLAN WAN-маршрут eth3.2");
    assert_eq!(wan_vlan["kind"], "wan");
    assert_eq!(wan_vlan["label"], "ISP VLAN");
    assert_eq!(wan_vlan["up"], true);

    let wan_eth = routes
        .iter()
        .find(|r| r["name"] == "eth3")
        .expect("ожидался резервный WAN-маршрут eth3");
    assert_eq!(wan_eth["kind"], "wan");
    assert_eq!(wan_eth["up"], false);
    assert_eq!(wan_eth["defaultRoute"], false);

    // `/targets` отдаёт `state`, `reason` и `stale` из ответа ядра.
    let err_t = tgt["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == "t-err555")
        .expect("ожидался туннель t-err555 в /targets");
    assert_eq!(err_t["running"], false);
    assert_eq!(err_t["state"], "error");
    assert_eq!(err_t["reason"], "handshake failed");
    assert_eq!(err_t["stale"], true);

    assert!(routes.iter().any(|r| r["name"] == "opkgtun3" && r["kind"] == "warp"));
    assert!(
        !routes.iter().any(|r| r["name"] == "br0"),
        "LAN-бридж не должен попадать в routes: {routes:?}"
    );
    assert!(
        !routes.iter().any(|r| r["name"] == "opkgtun4"),
        "защищённый чужой туннель не должен попадать в routes: {routes:?}"
    );

    // IPv6 endpoint в POST /scan/start -> 400 freevpn.invalid_input.
    let (s_v6, err_v6) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["[2606:4700:d0::a29f:c001]:2408"]}),
        )
        .await;
    assert_eq!(s_v6, 400);
    assert_eq!(err_v6["code"], "freevpn.invalid_input");

    // POST /scan/start без ifname -> в awgm-warpscout уходит ifname="ppp0" (default WAN).
    let mut events_rx = h.hits("POST", "/events");
    let (s_sc, _) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.5:2408"]}),
        )
        .await;
    assert_eq!(s_sc, 200);
    loop {
        let ev = recv_timeout(&mut events_rx, "событие scan_finished").await;
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "scan_finished" {
            break;
        }
    }
    let logged = std::fs::read_to_string(&stdin_log).unwrap();
    let sent: Value = serde_json::from_str(logged.lines().next().unwrap()).unwrap();
    assert_eq!(sent["ifname"], "ppp0");

    assert_eq!(m.stop().await, exit::OK);
}

// B46–B50: единая операция «Получить WARP» с нуля:
// - POST /get-warp/start с пустым телом {} сразу возвращает 200 до завершения Cloudflare (переживает обрыв клиента);
// - регистрирует основной аккаунт и сохраняет его на диск;
// - передаёт в awgm-warpscout exclude_colos=["DME","LED"] по умолчанию и default WAN ifname="ppp0";
// - выбирает лучший узел по ping_ms, создаёт туннель POST /tunnels с "enabled": true;
// - публикует freevpn.state (started/stage/finished) и поток freevpn.get_warp при viewers=true без секретов.
#[tokio::test]
async fn freevpn_get_warp_end_to_end_empty_to_tunnel_default_colos_and_disconnect() {
    let mut h = H::new("fv-gw-e2e").await;
    let stdin_log = h.d.join("gw-stdin.jsonl");
    let entered_fifo = h.d.join("gw-entered.fifo");
    let release_fifo = h.d.join("gw-release.fifo");
    for fifo in [&entered_fifo, &release_fifo] {
        let st = Command::new("mkfifo").arg(fifo).status().expect("mkfifo");
        assert!(st.success());
    }
    let entered_rw = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&entered_fifo)
        .unwrap();
    let mut release_rw = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&release_fifo)
        .unwrap();

    let secret_tok = "tok-gw-prim-secret-1";
    h.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r _line\nprintf 'IN\\n' > '{}'\nread -r _go < '{}'\nprintf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-prim-1\",\"token\":\"{}\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n",
        entered_fifo.display(),
        release_fifo.display(),
        secret_tok,
        WARP_PEER_PUBLIC_KEY,
    ));

    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\nprintf '{{\"type\":\"start\",\"total\":2}}\\n'\nprintf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.8:2408\",\"handshake_ms\":25,\"ping_ms\":42,\"colo\":\"ARN\",\"loc\":\"SE\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\nprintf '{{\"type\":\"hit\",\"endpoint\":\"162.159.192.9:2408\",\"handshake_ms\":14,\"ping_ms\":19,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\nprintf '{{\"type\":\"done\",\"scanned\":2,\"hits\":2,\"elapsed_ms\":30}}\\n'\n",
        stdin_log.display(),
    ));

    live_core(&h, "t-gwaaaa", json!([]), |_| true);
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([
            {
                "id": "PPPoE0",
                "type": "PPPoE",
                "description": "ISP",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "198.51.100.7",
                "kernel": "ppp0"
            }
        ]),
    );
    h.fake.rule(
        "GET",
        "/ndms/rci/show/ip/route",
        200,
        json!([
            {"destination": "0.0.0.0/0", "gateway": "198.51.100.1", "interface": "PPPoE0"}
        ]),
    );

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");
    let mut create_hits = h.hits("POST", "/tunnels");

    // Включаем viewers=true и синхронизируемся по событию connected.
    h.fake.emit(CoreEvent::Viewers { present: true });
    h.fake.emit(CoreEvent::Connected {
        core_version: VERSION.to_owned(),
        instance_id: "gw-sync".to_owned(),
    });
    loop {
        let ev = recv_timeout(&mut events_rx, "синхронизация viewers").await;
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "connected" {
            break;
        }
    }

    // 1. Запускаем «Получить WARP» с пустым телом {}: ответ приходит немедленно, пока fetch ждёт FIFO.
    let (s_start, started) = h.post("/api/m/freevpn/get-warp/start", &json!({})).await;
    assert_eq!(s_start, 200);
    assert_eq!(started["running"], true);
    assert_eq!(started["stage"], "account");
    assert_eq!(started["step"], 1);
    assert_eq!(started["totalSteps"], 4);
    assert_eq!(started["runId"], 1);

    // Клиентское HTTP-соединение уже закрыто (h.call завершён), а фоновая задача доходит до awgm-fetch.
    let wait_entered = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let mut br = BufReader::new(entered_rw);
        let _ = br.read_line(&mut line);
        line
    });
    assert_eq!(wait_entered.await.unwrap().trim(), "IN");

    // Отпускаем регистрацию Cloudflare — задача завершает все 4 стадии сама.
    release_rw.write_all(b"GO\n").unwrap();
    release_rw.flush().unwrap();

    let mut saw_started = false;
    let mut saw_stage = false;
    let mut saw_stream = false;
    let mut all_events = Vec::new();
    loop {
        let ev = recv_timeout(&mut events_rx, "событие операции get-warp").await;
        if ev.body["stream"] == STREAM_GET_WARP {
            saw_stream = true;
        }
        if ev.body["resource"] == RESOURCE_STATE {
            if ev.body["reason"] == "get_warp_started" {
                saw_started = true;
            }
            if ev.body["reason"] == "get_warp_stage" {
                saw_stage = true;
            }
            if ev.body["reason"] == "get_warp_finished" {
                all_events.push(ev.body);
                break;
            }
        }
        all_events.push(ev.body);
    }
    assert!(saw_started, "ожидалась инвалидация get_warp_started");
    assert!(saw_stage, "ожидалась инвалидация get_warp_stage");
    assert!(saw_stream, "при viewers=true ожидался поток freevpn.get_warp");
    assert!(
        !all_events
            .iter()
            .any(|e| e["resource"] == RESOURCE_STATE && e["reason"] == "get_warp_progress"),
        "инвалидация freevpn.state не должна отправляться на каждый прогресс get-warp"
    );

    // 2. Проверяем stdin awgm-warpscout: exclude_colos=["DME","LED"] и default WAN ifname="ppp0".
    let logged = std::fs::read_to_string(&stdin_log).unwrap();
    let sent: Value = serde_json::from_str(logged.lines().next().unwrap()).unwrap();
    assert_eq!(sent["exclude_colos"], json!(["DME", "LED"]));
    assert_eq!(sent["ifname"], "ppp0");
    let created_priv = sent["private_key"].as_str().unwrap().to_owned();
    assert!(!created_priv.is_empty());

    // 3. Проверяем POST /tunnels: лучший узел (HEL, 19 мс), автоимя "WARP HEL", "enabled": true.
    let create_req = recv_timeout(&mut create_hits, "POST /tunnels").await;
    assert_eq!(create_req.body["name"], "WARP HEL");
    assert_eq!(create_req.body["backend"], "kernel");
    assert_eq!(create_req.body["enabled"], true);
    assert_eq!(create_req.body["peer"]["endpoint"], "162.159.192.9:2408");
    assert_eq!(create_req.body["interface"]["addresses"], json!(["172.16.0.2/32"]));

    // 4. Проверяем GET /state и отсутствие секретов в состоянии и событиях.
    let (s_st, st_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st_after["account"]["id"], "gw-prim-1");
    assert_eq!(st_after["owned"], json!(["t-gwaaaa"]));
    assert_eq!(st_after["getWarp"]["stage"], "done");
    assert_eq!(st_after["getWarp"]["running"], false);
    assert_eq!(st_after["getWarp"]["step"], 4);
    assert_eq!(st_after["getWarp"]["totalSteps"], 4);
    assert_eq!(st_after["getWarp"]["accountCreated"], true);
    assert_eq!(
        st_after["getWarp"]["selectedHit"]["endpoint"],
        "162.159.192.9:2408"
    );
    let gw_hits = st_after["getWarp"]["hits"]
        .as_array()
        .expect("getWarp.hits обязан хранить несколько лучших находок");
    assert_eq!(gw_hits.len(), 2);
    assert_eq!(gw_hits[0]["endpoint"], "162.159.192.9:2408");
    assert_eq!(gw_hits[1]["endpoint"], "162.159.192.8:2408");
    assert_eq!(st_after["getWarp"]["result"]["tunnelId"], "t-gwaaaa");
    assert_eq!(st_after["getWarp"]["result"]["accountReused"], true);

    let state_dump = st_after.to_string();
    assert!(!state_dump.contains(&created_priv));
    assert!(!state_dump.contains(secret_tok));
    for ev_body in &all_events {
        let s = ev_body.to_string();
        assert!(!s.contains(&created_priv), "приватный ключ попал в событие: {s}");
        assert!(!s.contains(secret_tok), "токен попал в событие: {s}");
    }

    assert_eq!(m.stop().await, exit::OK);
}

// B46–B50: адаптивный подбор маскировки (стадия masking) + занятый ключ основного аккаунта:
// - регистрируется отдельный scanAccount, первый туннель не прерывается;
// - 1-й прогон даёт 0 находок → включается стадия masking → 2-й прогон находит узел;
// - победившая маска сохраняется в config.awg и применяется в POST /tunnels с "enabled": true;
// - для второго туннеля заводится отдельный аккаунт со свободным IPv4 (172.16.0.3) и переносом лицензии;
// - при viewers=false поток freevpn.get_warp не публикуется.
#[tokio::test]
async fn freevpn_get_warp_adaptive_masking_and_occupied_key_second_tunnel() {
    let mut h = H::new("fv-gw-adapt").await;
    let fetch_cnt = h.d.join("fetch-cnt.txt");
    let scout_cnt = h.d.join("scout-cnt.txt");
    let paid_license = "LIC-WARP-PLUS-SECRET-99";
    let tok_scan = "tok-gw-scan-secret";
    let tok_tun2 = "tok-gw-tun2-secret";

    h.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r line\nc=$(cat '{}' 2>/dev/null || echo 0)\nc=$((c+1))\necho \"$c\" > '{}'\ncase \"$line\" in\n  *'\"method\":\"POST\"'*)\n    if [ \"$c\" -eq 1 ]; then\n      printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-scan-1\",\"token\":\"{}\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    else\n      printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"id\":\"gw-tun2-1\",\"token\":\"{}\",\"warp_enabled\":true,\"account\":{{\"account_type\":\"free\",\"warp_plus\":false}},\"config\":{{\"client_id\":\"AQID\",\"peers\":[{{\"public_key\":\"{}\"}}],\"interface\":{{\"addresses\":{{\"v4\":\"172.16.0.2\",\"v6\":\"2606:4700:110::2\"}}}}}}}}\\n'\n    fi\n    ;;\n  *'\"method\":\"PUT\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\n  *'\"method\":\"GET\"'*)\n    printf '{{\"status\":200,\"headers\":{{}}}}\\n{{\"account_type\":\"unlimited\",\"warp_plus\":true}}\\n'\n    ;;\nesac\n",
        fetch_cnt.display(),
        fetch_cnt.display(),
        tok_scan,
        WARP_PEER_PUBLIC_KEY,
        tok_tun2,
        WARP_PEER_PUBLIC_KEY,
    ));

    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nc=$(cat '{}' 2>/dev/null || echo 0)\nc=$((c+1))\necho \"$c\" > '{}'\nif [ \"$c\" -eq 1 ]; then\n  printf '{{\"type\":\"start\",\"total\":1}}\\n'\n  printf '{{\"type\":\"done\",\"scanned\":1,\"hits\":0,\"elapsed_ms\":10}}\\n'\nelse\n  printf '{{\"type\":\"start\",\"total\":1}}\\n'\n  printf '{{\"type\":\"hit\",\"endpoint\":\"162.159.193.7:2408\",\"handshake_ms\":18,\"ping_ms\":28,\"colo\":\"FRA\",\"loc\":\"DE\",\"warp\":\"on\",\"tg_ok\":true}}\\n'\n  printf '{{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":15}}\\n'\nfi\n",
        scout_cnt.display(),
        scout_cnt.display(),
    ));

    let mut primary = sample_acct("gw-prim-existing", "tok-prim-existing", [71u8; 32]);
    primary.warp_plus = true;
    primary.account_type = "unlimited".to_owned();
    primary.license = paid_license.to_owned();
    let primary_pub = primary.public_key.clone();
    let initial = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-own224".into(),
            account: primary,
        }],
        owned: vec!["t-own224".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();

    let mut own_tun = tunnel_json("t-own224", "WARP FRA", "162.159.192.1:2408", Some("freevpn"));
    own_tun["publicKey"] = json!(primary_pub);
    live_core(&h, "t-gw2222", json!([own_tun]), |_| true);

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");
    let mut create_hits = h.hits("POST", "/tunnels");

    let (s_start, _) = h
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"endpoints": ["162.159.193.7:2408"]}),
        )
        .await;
    assert_eq!(s_start, 200);

    let mut saw_stream_without_viewers = false;
    loop {
        let ev = recv_timeout(&mut events_rx, "событие get-warp").await;
        if ev.body.get("stream").is_some() {
            saw_stream_without_viewers = true;
        }
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "get_warp_finished" {
            break;
        }
    }
    assert!(
        !saw_stream_without_viewers,
        "без viewers поток freevpn.get_warp публиковаться не должен"
    );

    let create_req = recv_timeout(&mut create_hits, "POST /tunnels").await;
    assert_eq!(create_req.body["name"], "WARP FRA 2", "имя первого туннеля занято");
    assert_eq!(create_req.body["enabled"], true);
    assert_eq!(create_req.body["peer"]["endpoint"], "162.159.193.7:2408");
    assert_eq!(
        create_req.body["interface"]["addresses"],
        json!(["172.16.0.3/32"]),
        "второй туннель должен получить свободный неконфликтующий IPv4"
    );
    // Первый кандидат после умолчания `quic_initial` — `dns`.
    let i1 = create_req.body["interface"]["awg"]["i1"].as_str().unwrap().to_owned();
    assert!(i1.starts_with("<r 2><b 0x0100"), "{i1}");

    let (s_st, st_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st_after["getWarp"]["stage"], "done");
    assert_eq!(st_after["getWarp"]["maskAttempt"], 1);
    assert!(st_after["getWarp"]["maskTotal"].as_u64().unwrap() >= 1);
    assert_eq!(st_after["getWarp"]["result"]["tunnelId"], "t-gw2222");
    assert_eq!(st_after["getWarp"]["result"]["accountReused"], false);
    assert_eq!(st_after["config"]["awg"]["signatureProfile"], "dns");
    assert_eq!(st_after["config"]["awg"]["i1"], i1.as_str());
    assert_eq!(st_after["config"]["awg"]["jc"], create_req.body["interface"]["awg"]["jc"]);
    assert_eq!(st_after["owned"], json!(["t-own224", "t-gw2222"]));

    // Секреты (лицензия и токены) не утекли в GET /state.
    let dump = st_after.to_string();
    assert!(!dump.contains(paid_license));
    assert!(!dump.contains(tok_scan));
    assert!(!dump.contains(tok_tun2));

    assert_eq!(m.stop().await, exit::OK);
}

// B46, B50: вычистка нормализованного `relayUrl` (с `/v0a4005` при завершающем `/`) из ошибок
// операции «Получить WARP» + отклонение всех HTTP-мутаций `account/*` и `apply create` кодом
// `409 freevpn.scanner_busy` во время активной операции.
#[tokio::test]
async fn get_warp_redacts_normalized_relay_url_and_blocks_account_mutations_via_http() {
    let mut h = H::new("fv-gw-priv-http").await;
    let raw_relay = "https://relay.example.org/top-secret-path/";
    let norm_relay = "https://relay.example.org/top-secret-path/v0a4005";

    h.install_fake_fetch(&format!(
        "#!/bin/sh\nread -r _line\nprintf 'connect failed to %s/reg (raw %s)\\n' '{}' '{}' >&2\nexit 10\n",
        norm_relay,
        raw_relay,
    ));
    h.install_fake_warpscout(
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );
    h.fake.rule("GET", "/tunnels", 200, json!([]));

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");

    // 1. Ошибка сети, содержащая нормализованный и сырой relayUrl, полностью редактируется.
    let (s_start, _) = h
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"relayUrl": raw_relay}),
        )
        .await;
    assert_eq!(s_start, 200);
    loop {
        let ev = recv_timeout(&mut events_rx, "событие get_warp_finished").await;
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "get_warp_finished" {
            break;
        }
    }
    let (s_st, st_fail) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st_fail["getWarp"]["stage"], "failed");
    assert_eq!(st_fail["getWarp"]["failedStage"], "account");
    let err_msg = st_fail["getWarp"]["error"].as_str().unwrap();
    assert!(
        err_msg.contains("<redacted>"),
        "ожидалась замена relayUrl на <redacted>: {err_msg}"
    );
    assert!(
        !err_msg.contains("relay.example.org")
            && !err_msg.contains("top-secret-path")
            && !err_msg.contains("/v0a4005"),
        "нормализованный или сырой relayUrl утёк в ошибку: {err_msg}"
    );
    assert_eq!(m.stop().await, exit::OK);

    // 2. Во время активного get-warp все мутации account/* и apply(create) отклоняются 409 scanner_busy.
    let mut h2 = H::new("fv-gw-busy-http").await;
    let busy_fifo = h2.d.join("gw-http-busy.fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&busy_fifo)
            .status()
            .unwrap()
            .success()
    );
    let busy_rw = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&busy_fifo)
        .unwrap();

    h2.install_fake_fetch("#!/bin/sh\nread -r _line\nexit 10\n");
    h2.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nprintf 'BUSY_HTTP\\n' > '{}'\nprintf '{{\"type\":\"start\",\"total\":5}}\\n'\nexec sleep 30\n",
        busy_fifo.display(),
    ));
    let primary = sample_acct("gw-busy-prim", "tok-busy-prim", [77u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        ..ModuleData::default()
    };
    std::fs::write(h2.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    h2.fake.rule("GET", "/tunnels", 200, json!([]));

    let m2 = h2.started().await;
    let (s_go, _) = h2
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(s_go, 200);
    let wait_busy = tokio::task::spawn_blocking(move || {
        let mut line = String::new();
        let mut br = BufReader::new(busy_rw);
        let _ = br.read_line(&mut line);
        line
    });
    assert_eq!(wait_busy.await.unwrap().trim(), "BUSY_HTTP");

    for (path, body) in [
        ("/api/m/freevpn/account/register", json!({"force": true})),
        (
            "/api/m/freevpn/account/import",
            json!({"raw": format!("[Interface]\nPrivateKey = {}\nAddress = 172.16.0.2/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\nEndpoint = 162.159.192.1:2408\n", primary.private_key)}),
        ),
        (
            "/api/m/freevpn/account/license",
            json!({"license": "AAAA-BBBB-CCCC"}),
        ),
        (
            "/api/m/freevpn/account/address",
            json!({"address": "172.16.0.9"}),
        ),
        ("/api/m/freevpn/account/delete", json!({})),
        (
            "/api/m/freevpn/apply",
            json!({"action": "create", "mode": "kernel", "endpoint": "162.159.192.6:2408", "protocol": "awg", "reuseAccount": true}),
        ),
    ] {
        let (code, resp) = h2.post(path, &body).await;
        assert_eq!(
            code, 409,
            "ожидался 409 на {path} во время get-warp, получено {code}: {resp}"
        );
        assert_eq!(resp["code"], "freevpn.scanner_busy", "{path}: {resp}");
    }

    let (s_stop, stop_body) = h2.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
    assert_eq!(s_stop, 200);
    assert_eq!(stop_body["stopped"], true);

    assert_eq!(m2.stop().await, exit::OK);
}

// B25, B34, B48: HTTP-ручки `/scan/stop`, `/find-junk/stop` и `/get-warp/stop` принимают
// необязательное поле `runId`; устаревший `runId` не останавливает новый активный прогон и не
// снимает защиту его ключа, а совпадающий `runId` останавливает прогон штатно.
#[tokio::test]
async fn freevpn_stop_endpoints_respect_optional_run_id() {
    let mut h = H::new("fv-stop-runid").await;
    let ready_fifo = h.d.join("stop-runid-ready.fifo");
    assert!(
        Command::new("mkfifo")
            .arg(&ready_fifo)
            .status()
            .unwrap()
            .success()
    );
    let ready_rw = OpenOptions::new()
        .read(true)
        .write(true)
        .open(&ready_fifo)
        .unwrap();
    let ready_reader = Arc::new(Mutex::new(BufReader::new(ready_rw)));

    h.install_fake_fetch("#!/bin/sh\nread -r _line\nexit 10\n");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nprintf 'READY\\n' > '{}'\nprintf '{{\"type\":\"start\",\"total\":3}}\\n'\nexec sleep 30\n",
        ready_fifo.display(),
    ));
    let primary = sample_acct("stop-rid-prim", "tok-stop-rid", [81u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));

    let m = h.started().await;

    let wait_ready = |reader: Arc<Mutex<BufReader<std::fs::File>>>| async move {
        let line = tokio::task::spawn_blocking(move || {
            let mut s = String::new();
            let _ = reader.lock().unwrap().read_line(&mut s);
            s
        })
        .await
        .unwrap();
        assert_eq!(line.trim(), "READY");
    };

    // 1. /scan/stop с устаревшим runId не трогает новый прогон и защиту ключа.
    let (code, s1) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(code, 200, "scan1: {s1}");
    let r1 = s1["runId"].as_u64().unwrap();
    wait_ready(ready_reader.clone()).await;
    let (code, _) = h
        .post("/api/m/freevpn/scan/stop", &json!({"runId": r1}))
        .await;
    assert_eq!(code, 200);

    let (code, s2) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(code, 200, "scan2: {s2}");
    let r2 = s2["runId"].as_u64().unwrap();
    assert!(r2 > r1);
    wait_ready(ready_reader.clone()).await;

    let (code, body) = h
        .post("/api/m/freevpn/scan/stop", &json!({"runId": r1}))
        .await;
    assert_eq!(code, 200);
    assert_eq!(body["stopped"], true);

    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["scanner"]["running"], true, "новый скан не должен был остановиться: {st}");
    assert_eq!(st["scanner"]["runId"], r2);
    let (del_code, del_body) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
    assert_eq!(del_code, 409, "ключ активного скана должен оставаться защищённым: {del_body}");
    assert_eq!(del_body["code"], "freevpn.key_in_use");

    let (code, _) = h
        .post("/api/m/freevpn/scan/stop", &json!({"runId": r2}))
        .await;
    assert_eq!(code, 200);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["scanner"]["running"], false);
    assert_eq!(st["scanner"]["aborted"], true);

    // 2. /find-junk/stop с устаревшим runId не останавливает новый прогон.
    let (code, fj1) = h
        .post(
            "/api/m/freevpn/find-junk/start",
            &json!({"maxAttempts": 1, "perSubnet": 1}),
        )
        .await;
    assert_eq!(code, 200, "fj1: {fj1}");
    let fj_r1 = fj1["runId"].as_u64().unwrap();
    wait_ready(ready_reader.clone()).await;
    let (code, _) = h
        .post("/api/m/freevpn/find-junk/stop", &json!({"runId": fj_r1}))
        .await;
    assert_eq!(code, 200);

    let (code, fj2) = h
        .post(
            "/api/m/freevpn/find-junk/start",
            &json!({"maxAttempts": 1, "perSubnet": 1}),
        )
        .await;
    assert_eq!(code, 200, "fj2: {fj2}");
    let fj_r2 = fj2["runId"].as_u64().unwrap();
    assert!(fj_r2 > fj_r1);
    wait_ready(ready_reader.clone()).await;

    let (code, _) = h
        .post("/api/m/freevpn/find-junk/stop", &json!({"runId": fj_r1}))
        .await;
    assert_eq!(code, 200);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["findJunk"]["running"], true, "новый find-junk не должен остановиться: {st}");
    assert_eq!(st["findJunk"]["runId"], fj_r2);

    let (code, _) = h
        .post("/api/m/freevpn/find-junk/stop", &json!({"runId": fj_r2}))
        .await;
    assert_eq!(code, 200);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["findJunk"]["running"], false);
    assert_eq!(st["findJunk"]["aborted"], true);

    // 3. /get-warp/stop с устаревшим runId не останавливает новую операцию.
    let (code, gw1) = h
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(code, 200, "gw1: {gw1}");
    let gw_r1 = gw1["runId"].as_u64().unwrap();
    wait_ready(ready_reader.clone()).await;
    let (code, _) = h
        .post("/api/m/freevpn/get-warp/stop", &json!({"runId": gw_r1}))
        .await;
    assert_eq!(code, 200);

    let (code, gw2) = h
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(code, 200, "gw2: {gw2}");
    let gw_r2 = gw2["runId"].as_u64().unwrap();
    assert!(gw_r2 > gw_r1);
    wait_ready(ready_reader.clone()).await;

    let (code, _) = h
        .post("/api/m/freevpn/get-warp/stop", &json!({"runId": gw_r1}))
        .await;
    assert_eq!(code, 200);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["getWarp"]["running"], true, "новый get-warp не должен остановиться: {st}");
    assert_eq!(st["getWarp"]["runId"], gw_r2);

    let (code, _) = h
        .post("/api/m/freevpn/get-warp/stop", &json!({"runId": gw_r2}))
        .await;
    assert_eq!(code, 200);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["getWarp"]["running"], false);

    assert_eq!(m.stop().await, exit::OK);
}

// B62: если неудачная попытка регистрации `scanAccount` не смогла откатить промежуточную
// регистрацию и записала её в `pendingRetire`, фоновая задача `retire_worker` будится сразу
// без ожидания перезапуска модуля или нового события ядра.
#[tokio::test]
async fn freevpn_scan_account_abandoned_attempt_wakes_retire_worker() {
    let mut h = H::new("fv-scan-retire-wake").await;
    let post_count = Arc::new(AtomicUsize::new(0));
    let del_count = Arc::new(AtomicUsize::new(0));
    let post_c = post_count.clone();
    let del_c = del_count.clone();

    let fetch = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        if method == "POST" && url.ends_with("/reg") {
            let n = post_c.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                (200, reg_disabled_json("abandoned-scan-1", "tok-abandoned-1"))
            } else {
                (503, String::new())
            }
        } else if method == "PATCH" && url.ends_with("/reg/abandoned-scan-1") {
            (503, String::new())
        } else if method == "DELETE" && url.ends_with("/reg/abandoned-scan-1") {
            let n = del_c.fetch_add(1, Ordering::SeqCst) + 1;
            if n == 1 {
                // Первая попытка отката внутри register_persisted_slot падает -> уходит в pendingRetire.
                (503, String::new())
            } else {
                // Пробуждённый retire_worker снимает запись.
                (204, String::new())
            }
        } else {
            (500, String::new())
        }
    });

    h.install_fake_warpscout(
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );

    let primary = sample_acct("scan-wake-prim", "tok-scan-wake", [82u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    // Два чужих туннеля с ключом primary -> фолбэк запрещён, сканер обязан заводить scanAccount.
    let mut t1 = tunnel_json("t-wakeaa", "ForeignA", "162.159.192.1:2408", None);
    t1["publicKey"] = json!(primary.public_key);
    let mut t2 = tunnel_json("t-wakeab", "ForeignB", "162.159.192.2:2408", None);
    t2["publicKey"] = json!(primary.public_key);
    h.fake.rule("GET", "/tunnels", 200, json!([t1, t2]));

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");

    let (code, body) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(code, 409, "ожидался 409 при сбое регистрации scanAccount: {body}");
    assert_eq!(body["code"], "freevpn.key_in_use");

    // Ждём события `account_retired` от немедленно пробуждённого retire_worker (без рестарта).
    loop {
        let ev = recv_timeout(&mut events_rx, "событие account_retired после сбоя scanAccount").await;
        if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "account_retired" {
            break;
        }
    }

    assert!(
        del_count.load(Ordering::SeqCst) >= 2,
        "retire_worker должен был выполнить повторный DELETE для abandoned-scan-1"
    );
    let saved: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        saved.pending_retire.is_empty(),
        "после пробуждения retire_worker очередь pendingRetire должна опустеть: {:?}",
        saved.pending_retire
    );

    assert_eq!(m.stop().await, exit::OK);
    drop(fetch);
}

// Регрессии п. 4, п. 5, п. 14, п. 15:
// - VLAN WAN (`GigabitEthernet0/Vlan2` -> `eth3.2`) выбирается как default WAN даже при активном
//   WARP-туннеле с `defaultRoute: true`;
// - `POST /apply` (`action="create"`, пустой `addressV4`) подбирает свободный IPv4 (`172.16.0.3/32`),
//   если `172.16.0.2` уже занят другим туннелем;
// - ошибка 400 от ядра возвращается человеку без префикса `code:` (`"bad tunnel"`).
#[tokio::test]
async fn freevpn_vlan_default_wan_ignores_default_route_warp_apply_ipv4_and_clean_error() {
    let mut h = H::new("fv-vlan-apply").await;
    let stdin_log = h.d.join("vlan-scan.jsonl");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\nprintf '{{\"type\":\"start\",\"total\":1}}\\n'\nprintf '{{\"type\":\"done\",\"scanned\":1,\"hits\":0,\"elapsed_ms\":10}}\\n'\n",
        stdin_log.display(),
    ));
    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        if method == "POST" && url.ends_with("/reg") {
            (200, reg_ok_json("apply-ip2", "tok-apply-ip2"))
        } else if method == "DELETE" {
            (204, String::new())
        } else {
            (500, String::new())
        }
    });

    let primary = sample_acct("vln-prim", "tok-vln-prim", [83u8; 32]);
    let own_acct = sample_acct("vln-own", "tok-vln-own", [84u8; 32]);
    let own_pub = own_acct.public_key.clone();
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-vlnaaa".into(),
            account: own_acct,
        }],
        owned: vec!["t-vlnaaa".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    // Работающий WARP-туннель с defaultRoute=true и адресом 172.16.0.2/32.
    let mut warp_def = tunnel_json("t-vlnaaa", "WARP Def", "162.159.192.1:2408", Some("freevpn"));
    warp_def["link"] = json!({"ndms": "OpkgTun3", "kernel": "opkgtun3"});
    warp_def["publicKey"] = json!(own_pub);
    warp_def["defaultRoute"] = json!(true);
    warp_def["interface"]["addresses"] = json!(["172.16.0.2/32"]);

    h.fake.rule("GET", "/tunnels", 200, json!([warp_def]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-vlnaab"}));
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([
            {
                "id": "GigabitEthernet0/Vlan1",
                "type": "Vlan",
                "description": "Home LAN VLAN",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "",
                "kernel": "eth2.1"
            },
            {
                "id": "GigabitEthernet0/Vlan2",
                "type": "Vlan",
                "description": "ISP VLAN",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "203.0.113.5",
                "kernel": "eth3.2"
            },
            {
                "id": "OpkgTun3",
                "type": "OpkgTun",
                "description": "WARP Def",
                "state": "up",
                "linkUp": true,
                "conf": "running",
                "address": "172.16.0.2",
                "kernel": "opkgtun3"
            }
        ]),
    );
    // Даже если системный маршрут 0.0.0.0/0 указывает на туннель OpkgTun3, default_wan берёт WAN eth3.2.
    h.fake.rule(
        "GET",
        "/ndms/rci/show/ip/route",
        200,
        json!([
            {"destination": "0.0.0.0/0", "gateway": "", "interface": "OpkgTun3"}
        ]),
    );

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");
    let mut create_hits = h.hits("POST", "/tunnels");

    // 1. Безадресный мостовой LAN-VLAN `eth2.1` не попадает в маршруты, а скан без явного ifname
    //    идёт через ISP VLAN WAN `eth3.2`, а не через defaultRoute WARP `opkgtun3`.
    let (s_tgt, tgt_body) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s_tgt, 200);
    let route_names: Vec<&str> = tgt_body["routes"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|r| r["name"].as_str())
        .collect();
    assert!(
        !route_names.contains(&"eth2.1"),
        "безадресный мостовой LAN-VLAN не должен попадать в WAN routes: {route_names:?}"
    );
    assert!(route_names.contains(&"eth3.2"));

    let (s_sc, _) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.5:2408"]}),
        )
        .await;
    assert_eq!(s_sc, 200);
    wait_event_reason(&mut events_rx, "scan_finished").await;
    let sent: Value = serde_json::from_str(
        std::fs::read_to_string(&stdin_log).unwrap().lines().next().unwrap(),
    )
    .unwrap();
    assert_eq!(sent["ifname"], "eth3.2");

    // 2. `/apply` create без addressV4 при занятом 172.16.0.2/32 подбирает 172.16.0.3/32.
    let (s_ap, ap_body) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "mode": "kernel",
                "endpoint": "162.159.192.9:2408",
                "protocol": "awg",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s_ap, 200, "apply create: {ap_body}");
    let create_req = recv_timeout(&mut create_hits, "POST /tunnels").await;
    assert_eq!(
        create_req.body["interface"]["addresses"],
        json!(["172.16.0.3/32"])
    );

    // 3. Ошибка 400 от ядра отдаётся без префикса `invalid_body:`.
    h.fake.rule(
        "POST",
        "/tunnels",
        400,
        json!({"code": "invalid_body", "message": "bad tunnel"}),
    );
    let (s_err, err_body) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "mode": "kernel",
                "endpoint": "162.159.192.10:2408",
                "protocol": "awg",
                "reuseAccount": false
            }),
        )
        .await;
    assert_eq!(s_err, 400);
    assert_eq!(err_body["message"], "bad tunnel");

    assert_eq!(m.stop().await, exit::OK);
    drop(fs);
}

// Регрессия п. 6 (`skip_pending_create = false` в `converge` в `module.rs`):
// пока «Получить WARP» находится в стадии `create` (после `POST /reg`, записавшего `pendingCreate`,
// на паузе в `PUT /account`), событие `CoreEvent::TunnelChanged` запускает `converge`.
// Благодаря `skip_pending_create = st.scanner.is_create_in_flight()` `converge` НЕ сносит
// `pendingCreate` в `pendingRetire` и НЕ отправляет `DELETE` — туннель создаётся с живой регистрацией.
#[tokio::test]
async fn freevpn_converge_preserves_in_flight_get_warp_pending_create() {
    let mut h = H::new("fv-conv-in-flight-pc").await;
    let (put_in_tx, put_in_rx) = std::sync::mpsc::channel::<()>();
    let (put_go_tx, put_go_rx) = std::sync::mpsc::channel::<()>();
    let put_in_tx = Arc::new(std::sync::Mutex::new(Some(put_in_tx)));
    let put_go_rx = Arc::new(std::sync::Mutex::new(put_go_rx));
    let del_count = Arc::new(AtomicUsize::new(0));
    let del_c = del_count.clone();

    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        if method == "POST" && url.ends_with("/reg") {
            (200, reg_ok_json("gw-inflight-1", "tok-inflight-1"))
        } else if method == "PUT" && url.ends_with("/reg/gw-inflight-1/account") {
            if let Some(tx) = put_in_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = put_go_rx.lock().unwrap().recv();
            (
                200,
                json!({"account_type": "unlimited", "warp_plus": true}).to_string(),
            )
        } else if method == "GET" && url.ends_with("/reg/gw-inflight-1/account") {
            (
                200,
                json!({"account_type": "unlimited", "warp_plus": true}).to_string(),
            )
        } else if method == "DELETE" {
            del_c.fetch_add(1, Ordering::SeqCst);
            (204, String::new())
        } else {
            (500, String::new())
        }
    });
    // При панике `put_go_tx` обязан сброситься ДО `fs`, чтобы `FetchServer::drop` не завис на `recv()`.
    let put_go_tx = put_go_tx;

    h.install_fake_warpscout(
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"start\",\"total\":1}\\n'\nprintf '{\"type\":\"hit\",\"endpoint\":\"162.159.192.6:2408\",\"handshake_ms\":12,\"ping_ms\":20,\"colo\":\"HEL\",\"loc\":\"FI\",\"warp\":\"on\",\"tg_ok\":true}\\n'\nprintf '{\"type\":\"done\",\"scanned\":1,\"hits\":1,\"elapsed_ms\":10}\\n'\n",
    );

    let mut primary = sample_acct("conv-prim", "tok-conv-prim", [85u8; 32]);
    primary.warp_plus = true;
    primary.account_type = "unlimited".to_owned();
    primary.license = "LIC-CONV-GUARD".to_owned();
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    live_core(&h, "t-cnvaaa", json!([]), |_| true);

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");

    let (s_start, _) = h
        .post(
            "/api/m/freevpn/get-warp/start",
            &json!({"endpoints": ["162.159.192.6:2408"], "reuseAccount": false}),
        )
        .await;
    assert_eq!(s_start, 200);

    // Ждём входа в `PUT /account` — `pendingCreate` уже на диске, а `in_flight_creates > 0`.
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || put_in_rx.recv().unwrap()),
    )
    .await
    .expect("таймаут ожидания PUT /account")
    .unwrap();

    let mid_disk: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        mid_disk.pending_create.as_ref().map(|p| p.account.id.as_str()),
        Some("gw-inflight-1")
    );

    // Провоцируем `converge` через `TunnelChanged` прямо во время in-flight создания туннеля.
    h.fake.emit(CoreEvent::TunnelChanged {
        id: "t-anyaaa".parse().unwrap(),
    });
    wait_event_reason(&mut events_rx, "tunnel_changed").await;

    // Если `skip_pending_create = false`, `converge` снёс бы `pendingCreate` в `pendingRetire`
    // и разбудил `retire_worker` на `DELETE /reg/gw-inflight-1`.
    let after_conv: ModuleData =
        serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        after_conv
            .pending_create
            .as_ref()
            .map(|p| p.account.id.as_str()),
        Some("gw-inflight-1"),
        "converge не имеет права трогать активный pendingCreate во время get-warp create"
    );
    assert!(
        after_conv.pending_retire.is_empty(),
        "pendingRetire обязан остаться пустым: {:?}",
        after_conv.pending_retire
    );
    assert_eq!(
        del_count.load(Ordering::SeqCst),
        0,
        "DELETE для активного pendingCreate не должен отправляться"
    );

    // Отпускаем `PUT /account` -> туннель создаётся с неснятой регистрацией.
    put_go_tx.send(()).unwrap();
    wait_event_reason(&mut events_rx, "get_warp_finished").await;

    let (s_st, st_after) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st_after["getWarp"]["stage"], "done");
    assert_eq!(st_after["getWarp"]["result"]["tunnelId"], "t-cnvaaa");
    assert_eq!(del_count.load(Ordering::SeqCst), 0);

    assert_eq!(m.stop().await, exit::OK);
    drop(fs);
}

// Регрессия F7 (`skip_pending_register = st.scanner.is_reg_in_flight()` в `converge` в `module.rs`):
// пока регистрация `scanAccount` стоит на паузе в `PATCH` (с `pendingRegister` на диске),
// событие `CoreEvent::TunnelChanged` запускает `converge`. `converge` НЕ имеет права переносить
// активный `pendingRegister` в `pendingRetire` или отправлять `DELETE`.
#[tokio::test]
async fn freevpn_converge_preserves_in_flight_scan_account_pending_register() {
    let mut h = H::new("fv-conv-in-flight-pr").await;
    let (patch_in_tx, patch_in_rx) = std::sync::mpsc::channel::<()>();
    let (patch_go_tx, patch_go_rx) = std::sync::mpsc::channel::<()>();
    let patch_in_tx = Arc::new(std::sync::Mutex::new(Some(patch_in_tx)));
    let patch_go_rx = Arc::new(std::sync::Mutex::new(patch_go_rx));
    let del_count = Arc::new(AtomicUsize::new(0));
    let del_c = del_count.clone();

    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let url = req["url"].as_str().unwrap_or("");
        if method == "POST" && url.ends_with("/reg") {
            (200, reg_disabled_json("sc-inflight-1", "tok-sc-inflight-1"))
        } else if method == "PATCH" && url.ends_with("/reg/sc-inflight-1") {
            if let Some(tx) = patch_in_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = patch_go_rx.lock().unwrap().recv();
            (200, reg_ok_json("sc-inflight-1", "tok-sc-inflight-1"))
        } else if method == "DELETE" {
            del_c.fetch_add(1, Ordering::SeqCst);
            (204, String::new())
        } else {
            (500, String::new())
        }
    });
    // При панике `patch_go_tx` обязан сброситься ДО `fs`, чтобы `FetchServer::drop` не завис на `recv()`.
    let patch_go_tx = patch_go_tx;

    h.install_fake_warpscout(
        "#!/bin/sh\ncat >/dev/null\nprintf '{\"type\":\"done\",\"scanned\":0,\"hits\":0}\\n'\n",
    );

    let primary = sample_acct("conv-pr-prim", "tok-conv-pr-prim", [86u8; 32]);
    let primary_pub = primary.public_key.clone();
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary.clone()),
        tunnel_accounts: vec![TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-cpraaa".into(),
            account: primary,
        }],
        owned: vec!["t-cpraaa".into()],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();

    let mut own_tun = tunnel_json("t-cpraaa", "WARP Busy", "162.159.192.1:2408", Some("freevpn"));
    own_tun["publicKey"] = json!(primary_pub);
    own_tun["defaultRoute"] = json!(false);
    h.fake.rule("GET", "/tunnels", 200, json!([own_tun]));

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");

    let mut scan_conn = h
        .send_and_hold(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;

    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || patch_in_rx.recv().unwrap()),
    )
    .await
    .expect("таймаут ожидания PATCH scanAccount")
    .unwrap();

    let mid: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        mid.pending_register.as_ref().map(|p| p.id.as_str()),
        Some("sc-inflight-1")
    );

    h.fake.emit(CoreEvent::TunnelChanged {
        id: "t-cpraaa".parse().unwrap(),
    });
    wait_event_reason(&mut events_rx, "tunnel_changed").await;

    let after_conv: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        after_conv.pending_register.as_ref().map(|p| p.id.as_str()),
        Some("sc-inflight-1"),
        "converge не имеет права сносить активный pendingRegister во время регистрации scanAccount"
    );
    assert!(
        after_conv.pending_retire.is_empty(),
        "pendingRetire обязан остаться пустым: {:?}",
        after_conv.pending_retire
    );
    assert_eq!(del_count.load(Ordering::SeqCst), 0);

    patch_go_tx.send(()).unwrap();
    let mut resp_buf = [0u8; 64];
    let n = tokio::time::timeout(
        Duration::from_secs(5),
        tokio::io::AsyncReadExt::read(&mut scan_conn, &mut resp_buf),
    )
    .await
    .expect("таймаут ответа POST /scan/start")
    .unwrap();
    assert!(
        std::str::from_utf8(&resp_buf[..n])
            .unwrap_or("")
            .starts_with("HTTP/1.1 200"),
        "ожидался HTTP 200 от POST /scan/start"
    );
    drop(scan_conn);
    wait_event_reason(&mut events_rx, "scan_finished").await;

    let end: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(
        end.scan_account.as_ref().map(|a| a.id.as_str()),
        Some("sc-inflight-1")
    );
    assert!(end.pending_register.is_none());
    assert_eq!(del_count.load(Ordering::SeqCst), 0);

    assert_eq!(m.stop().await, exit::OK);
    drop(fs);
}

// Регрессия F1/R3: восстановленная защита `is_key_protected` в `run_retire_worker` не отправляет
// `DELETE` для записи в `pendingRetire`, пока её ключ защищён активным сканом (проверяется
// детерминированно по проходу мимо `prot-retire-1` к следующей записи `prot-sentinel-2`, без sleep);
// после остановки скана (`exec sleep 30`) повторное пробуждение снимает запись.
#[tokio::test]
async fn freevpn_retire_worker_skips_protected_scan_key_until_scan_stops() {
    let mut h = H::new("fv-retire-protected-key").await;
    let (boot_del_tx, boot_del_rx) = std::sync::mpsc::channel::<()>();
    let boot_del_tx = Arc::new(std::sync::Mutex::new(Some(boot_del_tx)));
    let sentinel_boot_dels = Arc::new(AtomicUsize::new(0));
    let sentinel_boot_c = sentinel_boot_dels.clone();
    let allow_retire = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let allow_retire_c = allow_retire.clone();
    let deleted_urls = Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
    let deleted_urls_c = deleted_urls.clone();
    let fs = FetchServer::install(&mut h, move |req| {
        if req["method"] == "DELETE" {
            let url = req["url"].as_str().unwrap_or("").to_owned();
            if !allow_retire_c.load(Ordering::SeqCst) {
                // Стартовый проход проходит `prot-retire-1`, затем `prot-sentinel-2` (по 2 хоста Cloudflare).
                if url.ends_with("/reg/prot-sentinel-2")
                    && sentinel_boot_c.fetch_add(1, Ordering::SeqCst) + 1 >= 2
                    && let Some(tx) = boot_del_tx.lock().unwrap().take()
                {
                    let _ = tx.send(());
                }
                (503, String::new())
            } else {
                deleted_urls_c.lock().unwrap().push(url);
                (204, String::new())
            }
        } else {
            (500, String::new())
        }
    });

    let started_fifo = h.d.join("scan-started.fifo");
    assert!(
        std::process::Command::new("mkfifo")
            .arg(&started_fifo)
            .status()
            .unwrap()
            .success()
    );
    let started_rw = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .open(&started_fifo)
        .unwrap();
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nprintf 'STARTED\\n' > '{}'\nexec sleep 30\n",
        started_fifo.display()
    ));

    let primary = sample_acct("prot-prim", "tok-prot-prim", [87u8; 32]);
    // Запись в pendingRetire с тем же публичным ключом, но другим id (проверяет защиту is_key_protected),
    // и независимая запись-маркер после неё, подтверждающая завершение прохода retire_worker.
    let mut pending_same_key = primary.clone();
    pending_same_key.id = "prot-retire-1".to_owned();
    pending_same_key.token = "tok-prot-retire-1".to_owned();
    let sentinel = sample_acct("prot-sentinel-2", "tok-prot-sentinel-2", [88u8; 32]);
    let init = ModuleData {
        schema: DATA_SCHEMA_VERSION,
        account: Some(primary),
        pending_retire: vec![pending_same_key, sentinel],
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&init).unwrap()).unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));

    let m = h.started().await;
    let mut events_rx = h.hits("POST", "/events");
    // Дожидаемся завершения всего стартового прохода retire_worker (обе записи получили 503).
    tokio::time::timeout(
        Duration::from_secs(5),
        tokio::task::spawn_blocking(move || boot_del_rx.recv().unwrap()),
    )
    .await
    .expect("таймаут стартового прохода retire_worker")
    .unwrap();
    allow_retire.store(true, Ordering::SeqCst);

    let (s_sc, _) = h
        .post(
            "/api/m/freevpn/scan/start",
            &json!({"endpoints": ["162.159.192.6:2408"]}),
        )
        .await;
    assert_eq!(s_sc, 200);
    let wait_started = tokio::task::spawn_blocking(move || {
        use std::io::BufRead;
        let mut line = String::new();
        let _ = std::io::BufReader::new(started_rw).read_line(&mut line);
        line
    });
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(5), wait_started)
            .await
            .expect("таймаут старта сканера")
            .unwrap()
            .trim(),
        "STARTED"
    );

    // Будим `retire_worker` событием `TunnelDeleted`, пока скан активен на ключе `prot-retire-1`.
    // Снятие следующей записи `prot-sentinel-2` детерминированно доказывает, что `retire_worker`
    // прошёл мимо `prot-retire-1`, не отправив для него `DELETE`.
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-anybbb".parse().unwrap(),
    });
    wait_event_reason(&mut events_rx, "account_retired").await;
    {
        let urls = deleted_urls.lock().unwrap();
        assert!(
            urls.iter().any(|u| u.ends_with("/reg/prot-sentinel-2")),
            "ожидалось снятие маркерной записи prot-sentinel-2: {urls:?}"
        );
        assert!(
            !urls.iter().any(|u| u.ends_with("/reg/prot-retire-1")),
            "run_retire_worker не имеет права отправлять DELETE для защищённого активным сканом ключа: {urls:?}"
        );
    }

    // Остановка скана (`exec sleep 30`) завершается быстро, после чего следующее пробуждение снимает запись.
    let (s_stop, _) = tokio::time::timeout(
        Duration::from_secs(5),
        h.post("/api/m/freevpn/scan/stop", &json!({})),
    )
    .await
    .expect("POST /scan/stop обязан завершиться быстро без зависания на sleep");
    assert_eq!(s_stop, 200);
    wait_event_reason(&mut events_rx, "scan_finished").await;

    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-anybbc".parse().unwrap(),
    });
    wait_event_reason(&mut events_rx, "account_retired").await;
    assert!(
        deleted_urls
            .lock()
            .unwrap()
            .iter()
            .any(|u| u.ends_with("/reg/prot-retire-1")),
        "после остановки скана запись prot-retire-1 обязана сняться"
    );

    assert_eq!(m.stop().await, exit::OK);
    drop(fs);
}

fn disk_json(h: &H) -> Value {
    serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap()
}

/// Туннель `id` из `GET /targets`.
async fn target_of(h: &H, id: &str) -> Value {
    let (s, v) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s, 200, "{v}");
    v["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["id"] == id)
        .unwrap_or_else(|| panic!("нет туннеля {id}: {v}"))
        .clone()
}

// B41, B43: место сервера (`colo`) пишется при создании и смене, отдаётся в `/targets` и
// переживает перезапуск; смена на сервер с неизвестным местом прежнее не оставляет.
#[tokio::test]
async fn freevpn_targets_report_place_of_owned_tunnel() {
    let h = H::new("fv-place").await;
    let init = ModuleData {
        account: Some(sample_acct("place-prim", "tok-place", [91u8; 32])),
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec(&init).unwrap()).unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-plcaaa"}));
    h.fake.rule("PUT", "/tunnels/t-plcaaa", 204, Value::Null);

    let m = h.started().await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({
                "action": "create",
                "endpoint": "162.159.192.1:2408",
                "colo": "HEL",
                "reuseAccount": true
            }),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-plcaaa", "WARP HEL", "162.159.192.1:2408", Some("freevpn")),
            tunnel_json("t-forgn2", "Чужой", "162.159.192.9:2408", None),
        ]),
    );
    let t = target_of(&h, "t-plcaaa").await;
    assert_eq!(t["colo"], "HEL");
    let foreign = target_of(&h, "t-forgn2").await;
    assert!(foreign.get("colo").is_none(), "{foreign}");

    live_core(
        &h,
        "t-plcaaa",
        json!([tunnel_json("t-plcaaa", "WARP HEL", "162.159.192.1:2408", Some("freevpn"))]),
        |_| true,
    );
    let swap = |endpoint: &str, place: Value| {
        let mut b = json!({"action": "swap", "targetId": "t-plcaaa", "endpoint": endpoint});
        b.as_object_mut().unwrap().extend(place.as_object().unwrap().clone());
        b
    };
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &swap("162.159.192.2:2408", json!({"colo": "FRA"})),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let t = target_of(&h, "t-plcaaa").await;
    assert_eq!(t["colo"], "FRA");
    assert_eq!(m.stop().await, exit::OK);

    let m = h.started().await;
    let t = target_of(&h, "t-plcaaa").await;
    assert_eq!(t["colo"], "FRA", "место обязано читаться с диска");

    // Тот же сервер (правка одной маскировки): место прежнее и верное.
    let (s, v) = h
        .post("/api/m/freevpn/apply", &swap("162.159.192.2:2408", json!({})))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(target_of(&h, "t-plcaaa").await["colo"], "FRA");

    let (s, v) = h
        .post("/api/m/freevpn/apply", &swap("162.159.192.3:2408", json!({})))
        .await;
    assert_eq!(s, 200, "{v}");
    let t = target_of(&h, "t-plcaaa").await;
    assert!(
        t.get("colo").is_none(),
        "у нового сервера осталось место прежнего: {t}"
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B43: место — свойство сервера. Адрес сменили в карточке туннеля мимо модуля — место прежнего
// сервера не показывается.
#[tokio::test]
async fn freevpn_place_hidden_when_server_changed_elsewhere() {
    let h = H::new("fv-place-moved").await;
    std::fs::write(
        h.data(),
        json!({
            "schema": 1,
            "owned": ["t-plcbbb"],
            "places": {
                "t-plcbbb": {"colo": "HEL", "loc": "FI", "endpoint": "162.159.192.1:2408"},
            },
        })
        .to_string(),
    )
    .unwrap();
    let list = |endpoint: &str| {
        json!([tunnel_json("t-plcbbb", "WARP HEL", endpoint, Some("freevpn"))])
    };
    h.fake.rule("GET", "/tunnels", 200, list("162.159.192.1:2408"));
    let m = h.started().await;
    assert_eq!(target_of(&h, "t-plcbbb").await["colo"], "HEL");

    h.fake.rule("GET", "/tunnels", 200, list("162.159.192.7:2408"));
    let t = target_of(&h, "t-plcbbb").await;
    assert!(t.get("colo").is_none(), "{t}");
    assert_eq!(m.stop().await, exit::OK);
}

// B41: исход `PUT` неизвестен (ядро ответило 5xx) — модуль один раз перечитывает туннель и
// отвечает по факту.
#[tokio::test]
async fn freevpn_apply_swap_unknown_put_outcome_is_checked_once() {
    const NEW: &str = "162.159.192.3:2408";
    for (name, outcome, endpoint, want) in [
        ("applied", "applied", NEW, (200, Value::Null)),
        ("refused", "refused", NEW, (502, json!("freevpn.tunnels_unavailable"))),
        ("silent", "silent", NEW, (502, json!("freevpn.outcome_unknown"))),
        // Меняли одну маскировку: по адресу исход не узнать.
        ("same", "applied", "162.159.192.1:2408", (502, json!("freevpn.outcome_unknown"))),
    ] {
        let h = gw_module(
            &format!("fv-swap-5xx-{name}"),
            json!([own_warp_tunnel("162.159.192.1:2408")]),
        )
        .await;
        put_answers_5xx(&h, outcome);
        // Событие вызвало бы ещё и сведение с ядром, а здесь считаются чтения самой смены.
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
        let m = h.started().await;
        let reads = count(&h, "GET", "/tunnels");
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({"action": "swap", "targetId": SWAP_ID, "endpoint": endpoint,
                        "colo": "FRA"}),
            )
            .await;
        assert_eq!((s, v["code"].clone()), want, "{name}: {v}");
        if want.1 == "freevpn.outcome_unknown" {
            assert_eq!(v["message"], SWAP_UNKNOWN, "{name}");
        }
        assert_eq!(count(&h, "PUT", "/tunnels"), 1, "{name}");
        assert_eq!(count(&h, "GET", "/tunnels") - reads, 2, "{name}: снимок до и после PUT");
        let place = disk_json(&h)["places"][SWAP_ID]["colo"].clone();
        assert_eq!(place, if name == "applied" { "FRA" } else { "" }, "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Место уходит с туннелем: и по `tunnel.deleted`, и при сведении на старте. Страна (`loc`) в файле —
// от прежних сборок: он читается, а поле уходит с первой записью.
#[tokio::test]
async fn freevpn_place_removed_with_tunnel() {
    let h = H::new("fv-place-del").await;
    std::fs::write(
        h.data(),
        json!({
            "schema": 1,
            "owned": ["t-plcbbb", "t-plcccc"],
            "places": {
                "t-plcbbb": {"colo": "HEL", "loc": "FI", "endpoint": "162.159.192.1:2408"},
                "t-plcccc": {"colo": "FRA", "loc": "DE", "endpoint": "162.159.192.2:2408"},
            },
        })
        .to_string(),
    )
    .unwrap();
    let kept = tunnel_json("t-plcccc", "WARP FRA", "162.159.192.2:2408", Some("freevpn"));
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-plcbbb", "WARP HEL", "162.159.192.1:2408", Some("freevpn")),
            kept,
        ]),
    );
    let m = h.started().await;
    assert_eq!(disk_json(&h)["places"].as_object().unwrap().len(), 2);

    let mut events = h.hits("POST", "/events");
    h.fake.rule("GET", "/tunnels", 200, json!([kept]));
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-plcbbb".parse().unwrap(),
    });
    wait_event_reason(&mut events, "tunnel_deleted").await;
    assert_eq!(
        disk_json(&h)["places"],
        json!({"t-plcccc": {"colo": "FRA", "endpoint": "162.159.192.2:2408", "since": 0}})
    );
    assert_eq!(m.stop().await, exit::OK);

    // Второй туннель удалён, пока модуль стоял.
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;
    assert!(disk_json(&h).get("places").is_none(), "{}", disk_json(&h));
    assert_eq!(m.stop().await, exit::OK);
}

async fn exclude_colos_of(h: &H) -> Value {
    let (s, v) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s, 200, "{v}");
    v["config"]["excludeColos"].clone()
}

// B37: пропускаемые серверы — в настройках модуля. Нет поля в файле — умолчание; сохранённый
// пустой список остаётся пустым; патч без поля список не трогает.
#[tokio::test]
async fn freevpn_config_exclude_colos_default_patch_and_empty() {
    let h = H::new("fv-excl").await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;
    assert_eq!(exclude_colos_of(&h).await, json!(["DME", "LED"]));

    let (s, v) = h
        .post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]}))
        .await;
    assert_eq!((s, &v["excludeColos"]), (200, &json!(["KJA"])));
    let (s, v) = h
        .post("/api/m/freevpn/config", &json!({"scanInterface": ""}))
        .await;
    assert_eq!((s, &v["excludeColos"]), (200, &json!(["KJA"])));
    assert_eq!(m.stop().await, exit::OK);

    let m = h.started().await;
    assert_eq!(exclude_colos_of(&h).await, json!(["KJA"]));
    let (s, v) = h
        .post("/api/m/freevpn/config", &json!({"excludeColos": []}))
        .await;
    assert_eq!((s, &v["excludeColos"]), (200, &json!([])));
    assert_eq!(m.stop().await, exit::OK);

    let m = h.started().await;
    assert_eq!(exclude_colos_of(&h).await, json!([]));
    assert_eq!(m.stop().await, exit::OK);

    // Файл прежнего модуля: `config` есть, поля `excludeColos` и раздела `places` нет.
    std::fs::write(
        h.data(),
        r#"{"schema":1,"tunnelAccounts":[],"config":{"autoRename":false,"awg":{"jc":7}},"owned":[]}"#,
    )
    .unwrap();
    let m = h.started().await;
    assert_eq!(exclude_colos_of(&h).await, json!(["DME", "LED"]));
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["config"]["awg"]["jc"], 7);
    // Настройка прежних сборок читается и отбрасывается.
    assert_eq!(st["config"].get("autoRename"), None);
    let (s, v) = h
        .post("/api/m/freevpn/config", &json!({"awg": {"jc": 8}}))
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(disk_json(&h)["config"].get("autoRename"), None);
    assert_eq!(m.stop().await, exit::OK);
}

// B37: код площадки — три латинские буквы в верхнем регистре; негодный список не сохраняется.
#[tokio::test]
async fn freevpn_config_exclude_colos_rejects_bad_code() {
    let h = H::new("fv-excl-bad").await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;
    let (s, v) = h
        .post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]}))
        .await;
    assert_eq!(s, 200, "{v}");
    let before = std::fs::read(h.data()).unwrap();
    // 65 кодов ядро в проверку туннеля не примет.
    let many: Vec<String> = (0..65u8)
        .map(|i| String::from_utf8(vec![b'A', b'A' + i / 26, b'A' + i % 26]).unwrap())
        .collect();
    for bad in [
        json!(["LED", "moscow"]),
        json!(["LED", "kja"]),
        json!(["LED", "K1A"]),
        json!(["LED", "KJ"]),
        json!(["LED", ""]),
        json!(many),
    ] {
        let (s, v) = h
            .post(
                "/api/m/freevpn/config",
                &json!({"scanInterface": "eth3", "excludeColos": bad}),
            )
            .await;
        assert_eq!(
            (s, v["code"].as_str()),
            (400, Some("freevpn.invalid_input")),
            "{bad:?}: {v}"
        );
    }
    assert_eq!(std::fs::read(h.data()).unwrap(), before);
    assert_eq!(m.stop().await, exit::OK);
}

/// Подменный помощник: дописывает свой stdin строкой в журнал и печатает `lines`.
fn install_scout_lines(h: &H, lines: &[Value]) -> PathBuf {
    let log = h.d.join("scout-stdin.jsonl");
    let out = h.d.join("scout-out.jsonl");
    let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
    std::fs::write(&out, text).unwrap();
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\ncat '{}'\n",
        log.display(),
        out.display()
    ));
    log
}

/// Подменный помощник, у которого каждый запуск печатает свои строки; последние — и дальше.
fn install_scout_runs(h: &H, runs: &[Vec<Value>]) -> PathBuf {
    let log = h.d.join("scout-stdin.jsonl");
    for (i, lines) in runs.iter().enumerate() {
        let text: String = lines.iter().map(|l| format!("{l}\n")).collect();
        std::fs::write(h.d.join(format!("scout-out-{}.jsonl", i + 1)), text).unwrap();
    }
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{log}'\nn=$(wc -l < '{log}')\n[ $n -le {last} ] || n={last}\ncat '{dir}'/scout-out-$((n)).jsonl\n",
        log = log.display(),
        last = runs.len(),
        dir = h.d.display()
    ));
    log
}

fn scout_done(scanned: u32) -> Value {
    json!({"type": "done", "scanned": scanned, "hits": 0, "elapsed_ms": 10})
}

/// Что получал помощник: по записи на запуск.
fn scout_runs(log: &Path) -> Vec<Value> {
    std::fs::read_to_string(log)
        .unwrap()
        .lines()
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn scout_hit(endpoint: &str, ping_ms: u32, colo: &str, loc: &str) -> Value {
    json!({"type": "hit", "endpoint": endpoint, "handshake_ms": 10, "ping_ms": ping_ms,
           "colo": colo, "loc": loc, "warp": "on", "tg_ok": true})
}

fn scout_reject(endpoint: &str, reason: &str, ping_ms: i32, colo: &str) -> Value {
    json!({"type": "reject", "endpoint": endpoint, "reason": reason, "colo": colo, "loc": "RU",
           "ping_ms": ping_ms, "handshake_ms": 9})
}

const SWAP_ID: &str = "t-swpaaa";

/// Тексты неизвестного исхода видит пользователь: ни кодов, ни сообщений ядра.
const SWAP_UNKNOWN: &str =
    "неизвестно, применилась ли смена сервера — проверьте туннель, прежде чем повторять";
const CREATE_UNKNOWN: &str = "неизвестно, создан ли туннель: он мог появиться — проверьте список туннелей, прежде чем создавать снова";

/// Свой туннель WARP на ключе основного аккаунта: `endpoint` и в карточке, и действующий.
fn own_warp_tunnel(endpoint: &str) -> Value {
    let mut t = tunnel_json(SWAP_ID, "WARP HEL", endpoint, Some("freevpn"));
    t["publicKey"] = json!(sample_acct("gw-prim", "tok-gw-prim", [81u8; 32]).public_key);
    t["endpoint"] = json!(endpoint);
    t
}

/// Сервер поставил модуль, площадка неизвестна.
fn unknown_place(endpoint: &str) -> Place {
    Place { colo: String::new(), endpoint: endpoint.to_owned(), since: 0 }
}

/// Модуль с аккаунтом и отдельным слотом поиска: Cloudflare операции не нужен.
async fn gw_module(name: &str, tunnels: Value) -> H {
    gw_module_with(name, tunnels, |_| true).await
}

/// То же; связь есть только с серверами, для которых `answers` — `true`.
async fn gw_module_with(
    name: &str,
    tunnels: Value,
    answers: impl Fn(&str) -> bool + Send + Sync + 'static,
) -> H {
    let h = H::new(name).await;
    // Серверы туннелей поставил модуль, площадки у них неизвестны.
    let places = tunnels
        .as_array()
        .unwrap()
        .iter()
        .filter(|t| t["createdBy"] == "freevpn")
        .map(|t| {
            let place = unknown_place(t["peer"]["endpoint"].as_str().unwrap());
            (t["id"].as_str().unwrap().to_owned(), place)
        })
        .collect();
    let init = ModuleData {
        account: Some(sample_acct("gw-prim", "tok-gw-prim", [81u8; 32])),
        scan_account: Some(sample_acct("gw-scan", "tok-gw-scan", [82u8; 32])),
        places,
        ..ModuleData::default()
    };
    std::fs::write(h.data(), serde_json::to_vec(&init).unwrap()).unwrap();
    live_core(&h, "t-gwnew2", tunnels, answers);
    h
}

/// Ядро с туннелями: принятая запись видна в следующем `GET /tunnels`, созданный получает `new_id`.
/// С отвечающим сервером туннель сразу на связи, с молчащим — `starting`; о том и другом —
/// `tunnel.changed`.
fn live_core(
    h: &H,
    new_id: &'static str,
    tunnels: Value,
    answers: impl Fn(&str) -> bool + Send + Sync + 'static,
) {
    h.fake.rule("GET", "/tunnels", 200, tunnels.clone());
    h.fake.rule("POST", "/tunnels", 201, json!({"id": new_id}));
    h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
    *h.tunnels.lock().unwrap() = tunnels;
    let list = h.tunnels.clone();
    let fake = h.fake.clone();
    let mut shakes = 1_797_900_000u64;
    let link = Mutex::new(move |t: &mut Value| {
        let ep = t["peer"]["endpoint"].clone();
        let up = answers(ep.as_str().unwrap());
        shakes += 1;
        t["endpoint"] = ep;
        t["state"] = json!(if up { "running" } else { "starting" });
        t["handshake"] = if up { json!(shakes) } else { Value::Null };
    });
    let mode = h.core_mode.clone();
    let written = Arc::new(move |list: &Value, id: &str| {
        fake.rule("GET", "/tunnels", 200, list.clone());
        if matches!(*mode.lock().unwrap(), CoreMode::Live | CoreMode::Fails { .. }) {
            fake.emit(CoreEvent::TunnelChanged { id: id.parse().unwrap() });
        }
    });
    let link = Arc::new(link);
    let (list_c, link_c, written_c) = (list.clone(), link.clone(), written.clone());
    let (mode_post, mode_put) = (h.core_mode.clone(), h.core_mode.clone());
    h.fake.on("POST", "/tunnels", move |r| {
        if *mode_post.lock().unwrap() == CoreMode::Refuses {
            return;
        }
        let mut list = list_c.lock().unwrap();
        list.as_array_mut().unwrap().retain(|t| t["id"] != new_id);
        let mut t = tunnel_json(new_id, r.body["name"].as_str().unwrap(), "", Some("freevpn"));
        t["backend"] = r.body["backend"].clone();
        t["enabled"] = r.body["enabled"].clone();
        t["interface"]["addresses"] = r.body["interface"]["addresses"].clone();
        t["interface"]["awg"] = r.body["interface"]["awg"].clone();
        t["peer"]["endpoint"] = r.body["peer"]["endpoint"].clone();
        edit_check(&mut t, &r.body);
        if *mode_post.lock().unwrap() == CoreMode::Accepts {
            t["state"] = json!("starting");
            for k in ["endpoint", "handshake"] {
                t.as_object_mut().unwrap().remove(k);
            }
        } else {
            link_c.lock().unwrap()(&mut t);
        }
        list.as_array_mut().unwrap().push(t);
        written_c(&list, new_id);
    });
    h.fake.on("PUT", "/tunnels/", move |r| {
        if *mode_put.lock().unwrap() == CoreMode::Refuses {
            return;
        }
        let mut list = list.lock().unwrap();
        for t in list.as_array_mut().unwrap() {
            if r.path.ends_with(t["id"].as_str().unwrap()) {
                edit_check(t, &r.body);
                if r.body["peer"].is_null() {
                    continue;
                }
                // Смена сервера начинает проверку заново.
                if t["peer"]["endpoint"] != r.body["peer"]["endpoint"] {
                    set_check(t, "waiting", None);
                }
                t["peer"]["endpoint"] = r.body["peer"]["endpoint"].clone();
                if r.body["name"].is_string() {
                    t["name"] = r.body["name"].clone();
                }
                if r.body["interface"]["awg"].is_object() {
                    t["interface"]["awg"] = r.body["interface"]["awg"].clone();
                }
                let waits = t["peer"]["endpoint"] != t["endpoint"];
                match *mode_put.lock().unwrap() {
                    CoreMode::Accepts => t["stale"] = json!(waits),
                    CoreMode::Fails { applied } if waits => {
                        t["stale"] = json!(!applied);
                        t["state"] = json!("error");
                        t["reason"] = json!(CORE_REFUSAL);
                    }
                    CoreMode::Fails { .. } => {
                        t["stale"] = json!(false);
                        t["state"] = json!("starting");
                        t.as_object_mut().unwrap().remove("reason");
                    }
                    _ => link.lock().unwrap()(t),
                }
            }
        }
        written(&list, r.path.rsplit('/').next().unwrap());
    });
}

/// Ядро отвечает на `PUT` 502: `applied` — правка принята, `refused` — нет, `silent` — и на
/// следующий `GET /tunnels` ответа нет.
fn put_answers_5xx(h: &H, outcome: &str) {
    h.fake.rule("PUT", "/tunnels/", 502, json!({"code": "internal", "message": "сбой"}));
    let after = match outcome {
        "applied" => return,
        "refused" => (200, json!([own_warp_tunnel("162.159.192.1:2408")])),
        _ => (500, json!({"code": "internal", "message": "ядро занято"})),
    };
    let fake = h.fake.clone();
    h.fake.on("PUT", "/tunnels/", move |_| fake.rule("GET", "/tunnels", after.0, after.1.clone()));
}

fn count(h: &H, method: &str, path: &str) -> usize {
    h.fake
        .requests()
        .iter()
        .filter(|r| r.method == method && r.path.starts_with(path))
        .count()
}

async fn get_warp_state(h: &H) -> Value {
    let (s, v) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s, 200, "{v}");
    v["getWarp"].clone()
}

/// Запускает операцию, ждёт её конца и отдаёт `getWarp` из `/state`.
async fn run_get_warp(h: &H, body: Value) -> Value {
    let mut events = h.hits("POST", "/events");
    let (s, v) = h.post("/api/m/freevpn/get-warp/start", &body).await;
    assert_eq!(s, 200, "{v}");
    wait_event_reason(&mut events, "get_warp_finished").await;
    get_warp_state(h).await
}

/// Запускает операцию с зависшим помощником и ждёт стадии поиска; отдаёт `runId`.
async fn start_stuck_search(h: &H, body: Value) -> u64 {
    h.install_fake_warpscout("#!/bin/sh\ncat >/dev/null\nexec sleep 30\n");
    let mut events = h.hits("POST", "/events");
    let (s, v) = h.post("/api/m/freevpn/get-warp/start", &body).await;
    assert_eq!(s, 200, "{v}");
    wait_event_reason(&mut events, "get_warp_stage").await;
    assert_eq!(get_warp_state(h).await["stage"], "search");
    v["runId"].as_u64().unwrap()
}

// B46: в запросе `excludeColos` нет — помощник получает сохранённый список.
#[tokio::test]
async fn get_warp_uses_saved_exclusions_when_request_omits_them() {
    let h = gw_module("fv-gw-excl-saved", json!([])).await;
    let log = install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let (s, _) = h
        .post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]}))
        .await;
    assert_eq!(s, 200);
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(scout_runs(&log)[0]["exclude_colos"], json!(["KJA"]));
    assert_eq!(m.stop().await, exit::OK);
}

// B46: список в запросе сильнее сохранённого, пустой — «не пропускать ничего».
#[tokio::test]
async fn get_warp_request_overrides_saved_exclusions() {
    let h = gw_module("fv-gw-excl-req", json!([])).await;
    let log = install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"excludeColos": []})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(scout_runs(&log)[0]["exclude_colos"], json!([]));
    assert_eq!(m.stop().await, exit::OK);
}

// B47: смена сервера одной операцией — account, search, swap; туннель правится одним `PUT`,
// новый не создаётся, место — от найденного сервера.
#[tokio::test]
async fn get_warp_swap_end_to_end() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let h = gw_module("fv-gw-swap", json!([tun])).await;
    let log = install_scout_lines(
        &h,
        &[
            scout_hit("162.159.193.8:2408", 42, "ARN", "SE"),
            scout_hit("162.159.193.7:2408", 20, "FRA", "DE"),
        ],
    );
    let m = h.started().await;
    // Поиск идёт с маскировкой из настроек: с ней сервер найден, её туннель и получает.
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"awg": {"jc": 7}})).await;
    assert_eq!(s, 200, "{v}");
    let mut events = h.hits("POST", "/events");
    h.fake.emit(CoreEvent::Viewers { present: true });
    h.fake.emit(CoreEvent::Connected {
        core_version: VERSION.to_owned(),
        instance_id: "swap-sync".to_owned(),
    });
    wait_event_reason(&mut events, "connected").await;

    let (s, started) = h
        .post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID}))
        .await;
    assert_eq!(s, 200, "{started}");
    assert_eq!(started["targetId"], SWAP_ID);
    let mut stages: Vec<String> = Vec::new();
    while stages.last().is_none_or(|s| !["done", "failed"].contains(&s.as_str())) {
        let ev = recv_timeout(&mut events, "поток операции").await;
        if ev.body["stream"] == STREAM_GET_WARP {
            let stage = ev.body["data"]["stage"].as_str().unwrap().to_owned();
            if stages.last() != Some(&stage) {
                stages.push(stage);
            }
        }
    }
    assert_eq!(stages, ["account", "search", "swap", "done"]);

    // Ключ основного аккаунта занят самим туннелем — поиск идёт отдельным слотом (B42).
    assert_eq!(
        scout_runs(&log)[0]["private_key"],
        sample_acct("gw-scan", "tok-gw-scan", [82u8; 32]).private_key.as_str()
    );
    assert_eq!(count(&h, "POST", "/tunnels"), 0);
    let puts: Vec<Recorded> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "PUT")
        .collect();
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0].path, format!("/tunnels/{SWAP_ID}"));
    assert_eq!(puts[0].body["peer"]["endpoint"], "162.159.193.7:2408");
    assert_eq!(puts[0].body["name"], Value::Null);
    assert_eq!(puts[0].body["interface"]["awg"]["jc"], 7);

    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["step"]), (&json!("done"), &json!(4)));
    assert_eq!(gw["targetId"], SWAP_ID);
    assert_eq!(gw["result"]["tunnelId"], SWAP_ID);
    assert_eq!(gw["result"]["name"], "WARP HEL", "смена сервера имени не меняет");
    assert_eq!(gw["result"]["endpoint"], "162.159.193.7:2408");
    let t = target_of(&h, SWAP_ID).await;
    assert_eq!(t["colo"], "FRA");
    assert_eq!(m.stop().await, exit::OK);
}

// B47: туннель находится по id — тип в запросе смены не нужен.
#[tokio::test]
async fn get_warp_swap_works_for_native_tunnel() {
    let mut tun = own_warp_tunnel("162.159.192.1:2408");
    tun["backend"] = json!("nativewg");
    let h = gw_module("fv-gw-swap-native", json!([tun])).await;
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(count(&h, "PUT", "/tunnels/"), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B47: нынешний сервер туннеля поиск пропускает на всех проходах, и с подбором маскировки тоже.
// Адрес-имя помощник не разбирает и отказал бы целиком — вместо него идёт адрес из ядра; у
// выключенного туннеля действующего адреса нет — остаётся адрес карточки.
#[tokio::test]
async fn get_warp_swap_excludes_current_server() {
    for (name, endpoint, actual, want) in [
        ("ip", "162.159.192.1:2408", json!("162.159.192.1:2408"), "162.159.192.1:2408"),
        ("off", "162.159.192.1:2408", Value::Null, "162.159.192.1:2408"),
        (
            "dns",
            "engage.cloudflareclient.com:2408",
            json!("162.159.192.5:2408"),
            "162.159.192.5:2408",
        ),
    ] {
        let mut tun = own_warp_tunnel("162.159.192.1:2408");
        tun["peer"]["endpoint"] = json!(endpoint);
        tun["endpoint"] = actual;
        let h = gw_module(&format!("fv-gw-swap-excl-{name}"), json!([tun])).await;
        let log = install_scout_lines(&h, &[json!({"type": "done", "scanned": 1})]);
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        assert_eq!(gw["failedStage"], "masking", "{gw}");
        let runs = scout_runs(&log);
        assert!(runs.len() > 1, "подбора маскировки не было");
        for run in runs {
            assert_eq!(run["exclude_endpoints"], json!([want]), "{name}");
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B47, B48: до стадии `swap` туннель не трогается — ни неудачным поиском, ни отменой.
#[tokio::test]
async fn get_warp_swap_failure_leaves_tunnel_untouched() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let h = gw_module("fv-gw-swap-fail", json!([tun])).await;
    install_scout_lines(&h, &[json!({"type": "done", "scanned": 1})]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["stage"], "failed", "{gw}");
    assert_eq!(gw["errorCode"], "freevpn.no_working_attempt");
    assert_eq!(gw["targetId"], SWAP_ID);
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);

    let run_id = start_stuck_search(&h, json!({"targetId": SWAP_ID})).await;
    let (s, _) = h
        .post("/api/m/freevpn/get-warp/stop", &json!({"runId": run_id}))
        .await;
    assert_eq!(s, 200);
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["aborted"]), (&json!("cancelled"), &json!(true)));
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    assert_eq!(count(&h, "POST", "/tunnels"), 0);
}

// B48: отмена при уже отправленном `PUT` не врёт — ядро применило, итог `done` с новым местом.
#[tokio::test]
async fn get_warp_swap_cancel_during_put_ends_done() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let mut h = gw_module("fv-gw-swap-late", json!([tun])).await;
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core.hold("PUT /tunnels");
    let (s, v) = h
        .post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID}))
        .await;
    assert_eq!(s, 200, "{v}");
    recv_timeout(&mut core.held, "PUT /tunnels").await;
    let (s, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
    assert_eq!(s, 200);
    assert_eq!(get_warp_state(&h).await["stage"], "cancelled");
    wait_event_reason(&mut events, "get_warp_finished").await;

    // Пока ядро не ответило, новая работа отклоняется сразу, а не ждёт его.
    for (path, body) in [
        ("get-warp/start", json!({})),
        ("apply", json!({"action": "swap", "targetId": SWAP_ID, "endpoint": "162.159.192.3:2408"})),
        ("account/address", json!({"address": "172.16.0.9"})),
    ] {
        let path = format!("/api/m/freevpn/{path}");
        let (s, v) = tokio::time::timeout(TEST_WAIT_TIMEOUT, h.post(&path, &body))
            .await
            .unwrap_or_else(|_| panic!("{path} ждёт ответа ядра"));
        assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{path}: {v}");
    }

    core.release.notify_one();
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["aborted"]), (&json!("done"), &json!(false)));
    assert_eq!(gw["result"]["tunnelId"], SWAP_ID);
    assert_eq!(target_of(&h, SWAP_ID).await["colo"], "FRA");
    assert_eq!(m.stop().await, exit::OK);
}

// B48: исход отправленного `PUT` неизвестен — итог операции по факту в ядре; узнать не удалось —
// итог `unknown`, а не отказ. Отмена во время ожидания ничего из этого не меняет.
#[tokio::test]
async fn get_warp_swap_unknown_put_outcome_is_reported_as_fact() {
    for (outcome, cancel, want) in [
        ("applied", false, "done"),
        ("refused", false, "failed"),
        ("silent", false, "unknown"),
        ("applied", true, "done"),
        ("silent", true, "unknown"),
    ] {
        let name = format!("{outcome}-{cancel}");
        let mut h = gw_module(
            &format!("fv-gw-swap-{name}"),
            json!([own_warp_tunnel("162.159.192.1:2408")]),
        )
        .await;
        put_answers_5xx(&h, outcome);
        install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let mut core = SilentCore::install(&mut h);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        core.hold("PUT /tunnels");
        let (s, v) = h
            .post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID}))
            .await;
        assert_eq!(s, 200, "{v}");
        recv_timeout(&mut core.held, "PUT /tunnels").await;
        if cancel {
            let (s, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
            assert_eq!(s, 200);
            wait_event_reason(&mut events, "get_warp_finished").await;
        }
        core.release.notify_one();
        wait_event_reason(&mut events, "get_warp_finished").await;

        let gw = get_warp_state(&h).await;
        assert_eq!((&gw["stage"], &gw["running"]), (&json!(want), &json!(false)), "{name}: {gw}");
        assert_eq!(gw["aborted"], false, "{name}");
        let colo = disk_json(&h)["places"][SWAP_ID]["colo"].clone();
        match want {
            "done" => {
                assert_eq!(gw["result"]["endpoint"], "162.159.193.7:2408", "{name}");
                assert_eq!(colo, "FRA", "{name}");
            }
            "unknown" => {
                assert_eq!(gw["errorCode"], "freevpn.outcome_unknown", "{name}");
                assert_eq!(gw["error"], SWAP_UNKNOWN, "{name}");
                assert_eq!(gw["failedStage"], "swap", "{name}");
                assert_eq!(colo, "", "{name}");
            }
            _ => assert_eq!(gw["failedStage"], "swap", "{name}"),
        }
        assert_eq!(count(&h, "PUT", "/tunnels"), 1, "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

/// Ядро отвечает на `POST /tunnels` 502, а следующий `GET /tunnels` не удаётся.
fn post_outcome_unknown(h: &H) {
    let err = json!({"code": "internal", "message": "сбой"});
    h.fake.rule("POST", "/tunnels", 502, err.clone());
    let fake = h.fake.clone();
    h.fake.on("POST", "/tunnels", move |_| fake.rule("GET", "/tunnels", 500, err.clone()));
}

// B16: туннель мог появиться — ответ об этом и говорит, черновик ждёт сведения с ядром.
#[tokio::test]
async fn freevpn_apply_create_unknown_outcome_is_not_a_refusal() {
    let h = gw_module("fv-create-unknown", json!([])).await;
    post_outcome_unknown(&h);
    let m = h.started().await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"action": "create", "endpoint": "162.159.192.3:2408", "reuseAccount": true}),
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (502, Some("freevpn.outcome_unknown")), "{v}");
    assert_eq!(v["message"], CREATE_UNKNOWN);
    assert_eq!(count(&h, "POST", "/tunnels"), 1);
    assert!(disk_json(&h)["pendingCreate"].is_object());
    assert_eq!(m.stop().await, exit::OK);
}

// B48: то же у «Получить WARP» — итог `unknown`, а не отказ и не отмена.
#[tokio::test]
async fn get_warp_create_unknown_outcome_is_not_a_refusal() {
    for cancel in [false, true] {
        let mut h = gw_module(&format!("fv-gw-create-unknown-{cancel}"), json!([])).await;
        post_outcome_unknown(&h);
        install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let mut core = SilentCore::install(&mut h);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        core.hold("POST /tunnels");
        let (s, v) = h.post("/api/m/freevpn/get-warp/start", &json!({})).await;
        assert_eq!(s, 200, "{v}");
        recv_timeout(&mut core.held, "POST /tunnels").await;
        if cancel {
            let (s, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
            assert_eq!(s, 200);
            wait_event_reason(&mut events, "get_warp_finished").await;
        }
        core.release.notify_one();
        wait_event_reason(&mut events, "get_warp_finished").await;

        let gw = get_warp_state(&h).await;
        assert_eq!(
            (&gw["stage"], &gw["failedStage"], &gw["errorCode"]),
            (&json!("unknown"), &json!("create"), &json!("freevpn.outcome_unknown")),
            "{cancel}: {gw}"
        );
        assert_eq!(gw["error"], CREATE_UNKNOWN);
        assert_eq!((&gw["running"], &gw["aborted"]), (&json!(false), &json!(false)));
        assert!(disk_json(&h)["pendingCreate"].is_object());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Туннель удалён, пока ядро отвечало на `PUT`: места без туннеля не остаётся.
#[tokio::test]
async fn get_warp_swap_tunnel_deleted_during_put_leaves_no_place() {
    let mut h = gw_module("fv-gw-swap-del", json!([own_warp_tunnel("162.159.192.1:2408")])).await;
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core.hold("PUT /tunnels");
    let (s, v) = h
        .post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID}))
        .await;
    assert_eq!(s, 200, "{v}");
    recv_timeout(&mut core.held, "PUT /tunnels").await;
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: SWAP_ID.parse().unwrap(),
    });
    wait_event_reason(&mut events, "tunnel_deleted").await;
    core.release.notify_one();
    wait_event_reason(&mut events, "get_warp_finished").await;
    assert!(disk_json(&h).get("places").is_none(), "{}", disk_json(&h));
    assert_eq!(m.stop().await, exit::OK);
}

// B48: отмена на стадии смены, пока `PUT` ещё не отправлен, оставляет туннель как был.
#[tokio::test]
async fn get_warp_swap_cancel_before_put_leaves_tunnel_untouched() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let mut h = gw_module("fv-gw-swap-early", json!([tun])).await;
    let mut core = SilentCore::install(&mut h);
    let gate = h.d.join("scout-go");
    assert!(Command::new("mkfifo").arg(&gate).status().unwrap().success());
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\nread -r _ < '{}'\nprintf '%s\\n' '{}'\n",
        gate.display(),
        scout_hit("162.159.193.7:2408", 20, "FRA", "DE")
    ));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let (s, v) = h
        .post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID}))
        .await;
    assert_eq!(s, 200, "{v}");
    wait_event_reason(&mut events, "get_warp_stage").await;
    // Снимок аккаунта уже взят: следующий `GET /tunnels` — стадия смены.
    core.hold("GET /tunnels");
    // Открытие FIFO на запись ждёт читателя — помощника.
    tokio::task::spawn_blocking(move || std::fs::write(&gate, "\n"))
        .await
        .unwrap()
        .unwrap();
    recv_timeout(&mut core.held, "GET /tunnels").await;
    let (s, _) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
    assert_eq!(s, 200);
    assert_eq!(get_warp_state(&h).await["stage"], "cancelled");
    core.hold("-");
    core.release.notify_one();
    // Ручная смена ждёт `op_lock`, отпущенный уже после решения, слать ли `PUT`; остановка модуля
    // дожидается ответа на отправленный.
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"action": "swap", "targetId": "t-nqne22", "endpoint": "162.159.192.3:2408"}),
        )
        .await;
    assert!(s >= 400, "{v}");
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
}

const NATIVE_REFUSED: &str =
    "nativewg — только на KeeneticOS 5.02.A.11 и новее (ASC 3.x); выберите kernel";

// B16, B41, B47: отказ ядра принять запись — свой код и текст ядра, при создании и при смене.
#[tokio::test]
async fn freevpn_core_refusal_has_its_own_code() {
    for swap in [false, true] {
        let h = gw_module(
            &format!("fv-refused-{swap}"),
            json!([own_warp_tunnel("162.159.192.1:2408")]),
        )
        .await;
        let (method, path) = if swap { ("PUT", "/tunnels/") } else { ("POST", "/tunnels") };
        h.fake.rule(method, path, 400, json!({"code": "invalid_body", "message": NATIVE_REFUSED}));
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let m = h.started().await;

        let (body, apply) = if swap {
            (
                json!({"targetId": SWAP_ID}),
                json!({"action": "swap", "targetId": SWAP_ID, "endpoint": "162.159.192.3:2408"}),
            )
        } else {
            // `reuseAccount` требует свободный ключ: туннелей с ним нет.
            h.fake.rule("GET", "/tunnels", 200, json!([]));
            (
                json!({}),
                json!({"action": "create", "endpoint": "162.159.192.3:2408", "reuseAccount": true}),
            )
        };
        let gw = run_get_warp(&h, body).await;
        assert_eq!(
            (&gw["stage"], &gw["failedStage"], &gw["errorCode"], &gw["error"]),
            (
                &json!("failed"),
                &json!(if swap { "swap" } else { "create" }),
                &json!("freevpn.router_refused"),
                &json!(NATIVE_REFUSED)
            ),
            "{gw}"
        );
        let (s, v) = h.post("/api/m/freevpn/apply", &apply).await;
        assert_eq!(
            (s, &v["code"], &v["message"]),
            (400, &json!("freevpn.router_refused"), &json!(NATIVE_REFUSED)),
            "{v}"
        );
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B41, B47: туннеля нет — до поиска, при `PUT` и при проверке неизвестного исхода; код один.
#[tokio::test]
async fn freevpn_swap_of_missing_tunnel_has_its_own_code() {
    let gone = json!({"code": "not_found", "message": "нет такого туннеля"});
    for name in ["before", "put", "recheck"] {
        let list = if name == "before" { json!([]) } else { json!([own_warp_tunnel("162.159.192.1:2408")]) };
        let h = gw_module(&format!("fv-gone-{name}"), list.clone()).await;
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        match name {
            "put" => h.fake.rule("PUT", "/tunnels/", 404, gone.clone()),
            "recheck" => {
                h.fake.rule("PUT", "/tunnels/", 502, json!({"code": "internal", "message": "сбой"}));
                let fake = h.fake.clone();
                h.fake.on("PUT", "/tunnels/", move |_| fake.rule("GET", "/tunnels", 200, json!([])));
            }
            _ => {}
        }
        let log = install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        assert_eq!(
            (&gw["stage"], &gw["failedStage"], &gw["errorCode"]),
            (
                &json!("failed"),
                &json!(if name == "before" { "account" } else { "swap" }),
                &json!("freevpn.tunnel_gone")
            ),
            "{name}: {gw}"
        );
        assert_eq!(log.exists(), name != "before", "{name}: поиск");

        h.fake.rule("GET", "/tunnels", 200, list);
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({"action": "swap", "targetId": SWAP_ID, "endpoint": "162.159.192.3:2408"}),
            )
            .await;
        assert_eq!((s, &v["code"]), (404, &json!("freevpn.tunnel_gone")), "{name}: {v}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B51: туннель жив, но другого вида (`mode` по умолчанию — `kernel`): негодный запрос, а не «нет».
#[tokio::test]
async fn freevpn_apply_swap_wrong_mode_is_not_a_missing_tunnel() {
    let mut tun = own_warp_tunnel("162.159.192.1:2408");
    tun["backend"] = json!("nativewg");
    let h = gw_module("fv-swap-mode", json!([tun])).await;
    let m = h.started().await;
    let mut body = json!({"action": "swap", "targetId": SWAP_ID, "endpoint": "162.159.192.3:2408"});
    let (s, v) = h.post("/api/m/freevpn/apply", &body).await;
    assert_eq!((s, &v["code"]), (400, &json!("freevpn.invalid_input")), "{v}");
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    body["mode"] = json!("native");
    let (s, v) = h.post("/api/m/freevpn/apply", &body).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(m.stop().await, exit::OK);
}

// B47: негодные сохранённые данные до ядра не доходят и отказом роутера не называются.
#[tokio::test]
async fn get_warp_bad_saved_masking_is_invalid_input() {
    let h = gw_module("fv-gw-bad-mask", json!([])).await;
    let mut data = disk_json(&h);
    data["config"]["awg"]["signatureProfile"] = json!("stun");
    std::fs::write(h.data(), data.to_string()).unwrap();
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(
        (&gw["stage"], &gw["errorCode"]),
        (&json!("failed"), &json!("freevpn.invalid_input")),
        "{gw}"
    );
    assert_eq!(count(&h, "POST", "/tunnels"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B26, B47: сигнатура, с которой искали, у туннеля та же, байт в байт; в настройках остаётся
// профиль, а не готовый пакет, поэтому следующему туннелю соберётся своя.
#[tokio::test]
async fn get_warp_search_and_tunnel_share_one_generated_signature() {
    let h = gw_module("fv-gw-one-sig", json!([])).await;
    let log = install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut creates = h.hits("POST", "/tunnels");
    let mut used = Vec::new();
    for run in 0..2 {
        // Ключ свободен: прежний туннель удалён.
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
        assert_eq!(gw["stage"], "done", "{gw}");
        let searched = scout_runs(&log)[run]["awg"]["i"][0].as_str().unwrap().to_owned();
        assert_eq!(searched.len(), 2400, "QUIC Initial — 1200 байт");
        let i1 = format!("<b 0x{searched}>");
        let create = recv_timeout(&mut creates, "POST /tunnels").await;
        assert_eq!(create.body["interface"]["awg"]["i1"], i1);
        assert_eq!(gw["selectedAwg"]["i1"], i1);
        used.push(searched);
    }
    assert_ne!(used[0], used[1]);
    let (_, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["config"]["awg"]["signatureProfile"], "quic_initial");
    assert!(st["config"]["awg"].get("i1").is_none(), "{st}");
    assert_eq!(m.stop().await, exit::OK);
}

// B28, B47: единичные ответы — не рабочая маскировка: подбор идёт дальше и кончается на первой, с
// которой отвечает хотя бы пятая часть. Ответившим считается и сервер, отброшенный после
// рукопожатия (`ping_ms: -1` у `no_ping`), но не `socket_error`. Сервер, запасные и сохранённая
// маскировка — от неё же.
#[tokio::test]
async fn get_warp_leaked_answers_do_not_win_over_working_mask() {
    let h = gw_module("fv-gw-leak", json!([])).await;
    let mut leaked = vec![scout_hit("162.159.192.1:2408", 1, "ARN", "SE")];
    leaked.extend((0..30).map(|i| scout_reject(&format!("8.6.112.{i}:500"), "socket_error", 0, "")));
    leaked.push(scout_done(100));
    let mut working = vec![
        scout_hit("162.159.193.7:2408", 40, "FRA", "DE"),
        scout_hit("162.159.193.8:2408", 30, "HEL", "FI"),
    ];
    working.extend((0..18).map(|i| scout_reject(&format!("8.6.112.{i}:500"), "no_ping", -1, "")));
    working.push(scout_done(100));
    let log = install_scout_runs(&h, &[leaked, working]);
    let m = h.started().await;
    let mut creates = h.hits("POST", "/tunnels");
    let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    let runs = scout_runs(&log);
    assert_eq!(runs.len(), 2, "после убедительного прогона подбор кончен");
    let endpoints: Vec<&str> = gw["hits"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["endpoint"].as_str().unwrap())
        .collect();
    assert_eq!(endpoints, ["162.159.193.8:2408", "162.159.193.7:2408"]);
    let create = recv_timeout(&mut creates, "POST /tunnels").await;
    assert_eq!(create.body["peer"]["endpoint"], "162.159.193.8:2408");
    let (_, st) = h.get("/api/m/freevpn/state").await;
    let saved = &st["config"]["awg"];
    assert_eq!(saved["signatureProfile"], "dns");
    assert_eq!(create.body["interface"]["awg"]["i1"], saved["i1"]);
    assert_eq!(runs[1]["awg"]["jmin"], saved["jmin"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B28, B47: ни одна маскировка не убедительна — туннель всё равно создаётся, с той, где доля
// ответивших больше; победил прогон с маскировкой настроек — они не меняются. Сбой помощника во
// время подбора найденного не отменяет.
#[tokio::test]
async fn get_warp_without_convincing_mask_takes_best_share() {
    let run = |endpoint: &str, scanned: u32| {
        vec![scout_hit(endpoint, 20, "FRA", "DE"), scout_done(scanned)]
    };
    let (first, second, third) = ("162.159.193.1:2408", "162.159.193.2:2408", "162.159.193.3:2408");
    let broken = vec![json!({"type": "error", "message": "сбой"})];
    for (name, runs, want, profile) in [
        ("second", [run(first, 300), run(second, 50), run(third, 100)], second, "dns"),
        ("first", [run(first, 50), run(second, 300), run(third, 300)], first, "quic_initial"),
        ("empty", [run(first, 300), vec![scout_done(50)], vec![scout_done(50)]], first, "quic_initial"),
        ("broken", [run(first, 300), broken.clone(), broken], first, "quic_initial"),
    ] {
        let h = gw_module(&format!("fv-gw-share-{name}"), json!([])).await;
        let log = install_scout_runs(&h, &runs);
        let m = h.started().await;
        let mut creates = h.hits("POST", "/tunnels");
        let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
        assert_eq!(gw["stage"], "done", "{name}: {gw}");
        assert_eq!(scout_runs(&log).len(), if name == "broken" { 2 } else { 3 }, "{name}");
        assert_eq!(gw["hits"].as_array().unwrap().len(), 1, "{name}: {gw}");
        assert_eq!(gw["hitsFound"], 1, "{name}: счёт — от победившего прогона, не от последнего");
        let create = recv_timeout(&mut creates, "POST /tunnels").await;
        assert_eq!(create.body["peer"]["endpoint"], want, "{name}");
        let (_, st) = h.get("/api/m/freevpn/state").await;
        assert_eq!(st["config"]["awg"]["signatureProfile"], profile, "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B47: хранятся десять лучших находок, счёт — всех.
#[tokio::test]
async fn get_warp_keeps_ten_hits_and_counts_all() {
    let h = gw_module("fv-gw-keep", json!([])).await;
    let mut lines: Vec<Value> = (0..12)
        .map(|i| scout_hit(&format!("162.159.193.{}:2408", 20 - i), 40 - i, "FRA", "DE"))
        .collect();
    lines.push(scout_done(12));
    install_scout_lines(&h, &lines);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
    assert_eq!((&gw["stage"], &gw["hitsFound"]), (&json!("done"), &json!(12)), "{gw}");
    assert_eq!(gw["hits"].as_array().unwrap().len(), 10);
    assert_eq!(gw["hits"][0]["endpoint"], "162.159.193.9:2408");
    assert_eq!(m.stop().await, exit::OK);
}

// B47: маскировка работает, но нашлись только пропускаемые площадки — другая маскировка площадку не
// сменит: подбор не начинается, а пользователю предлагается запасной сервер.
#[tokio::test]
async fn get_warp_working_mask_with_only_excluded_colos_stops_search() {
    let h = gw_module("fv-gw-only-excl", json!([])).await;
    let lines = [
        scout_reject("162.159.192.11:2408", "colo_excluded", 20, "DME"),
        scout_reject("162.159.192.12:2408", "colo_excluded", 12, "LED"),
        scout_done(10),
    ];
    let log = install_scout_lines(&h, &lines);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!((&gw["stage"], &gw["failedStage"]), (&json!("failed"), &json!("search")), "{gw}");
    assert_eq!(gw["fallbackHit"]["endpoint"], "162.159.192.12:2408");
    assert_eq!(scout_runs(&log).len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

/// Модуль, у которого в настройках маскировка прежних сборок: без сигнатуры, четыре пакета.
async fn gw_module_with_old_masking(name: &str) -> H {
    let h = gw_module(name, json!([])).await;
    let mut disk = disk_json(&h);
    disk["config"]["awg"] =
        json!({"signatureProfile": "none", "jc": 4, "jmin": 40, "jmax": 70});
    std::fs::write(h.data(), disk.to_string()).unwrap();
    h
}

/// Прежняя маскировка пропускает один случайный ответ, подобранная работает, но отвечают с ней
/// только пропускаемые площадки.
fn only_excluded_after_masking() -> [Vec<Value>; 2] {
    [
        vec![scout_hit("162.159.192.1:2408", 9, "ARN", "SE"), scout_done(100)],
        vec![scout_reject("162.159.192.12:2408", "colo_excluded", 12, "DME"), scout_done(1)],
    ]
}

// B28, B47: настройка «без сигнатуры, jc 4» → подбор нашёл маскировку, но отвечают только
// пропускаемые площадки → отказ с запасным сервером. Подключение через него идёт с найденной
// маскировкой, байт в байт, и без нового подбора.
#[tokio::test]
async fn get_warp_fallback_connects_with_the_masking_it_was_found_with() {
    let h = gw_module_with_old_masking("fv-gw-fb-mask").await;
    let [leaked, excluded] = only_excluded_after_masking();
    let again = vec![scout_hit("162.159.192.12:2408", 12, "DME", "RU"), scout_done(1)];
    let log = install_scout_runs(&h, &[leaked, excluded, again]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!((&gw["stage"], &gw["failedStage"]), (&json!("failed"), &json!("masking")), "{gw}");
    assert_eq!(gw["fallbackHit"]["endpoint"], "162.159.192.12:2408");

    // Кнопка «Подключиться через этот сервер».
    let gw = run_get_warp(
        &h,
        json!({"endpoints": ["162.159.192.12:2408"], "excludeColos": [], "reuseAccount": true}),
    )
    .await;
    assert_eq!((&gw["stage"], &gw["maskTotal"]), (&json!("done"), &json!(0)), "{gw}");
    let runs = scout_runs(&log);
    assert_eq!(runs.len(), 3);
    assert_eq!((&runs[0]["awg"]["jc"], &runs[0]["awg"]["i"][0]), (&json!(4), &json!("")));
    assert_eq!(runs[1]["awg"]["jc"], 10);
    assert_eq!(runs[2]["awg"], runs[1]["awg"]);
    let awg = &created_body(&h)["interface"]["awg"];
    assert_eq!(awg["jc"], 10);
    assert_eq!(awg["i1"], format!("<b 0x{}>", runs[1]["awg"]["i"][0].as_str().unwrap()));
    assert_eq!(m.stop().await, exit::OK);
}

// B47: маскировку сохранить не вышло — запасной сервер не предлагается: подключение пошло бы с
// прежней, с которой он не отвечал.
#[tokio::test]
async fn get_warp_no_fallback_when_its_masking_is_not_saved() {
    let h = gw_module_with_old_masking("fv-gw-fb-nosave").await;
    install_scout_runs(&h, &only_excluded_after_masking());
    let m = h.started().await;
    let dir = h.d.join("data");
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o500)).unwrap();
    let gw = run_get_warp(&h, json!({})).await;
    std::fs::set_permissions(&dir, std::fs::Permissions::from_mode(0o700)).unwrap();
    assert_eq!((&gw["stage"], gw.get("fallbackHit")), (&json!("failed"), None), "{gw}");
    assert_eq!(m.stop().await, exit::OK);
}

/// Ручной скан до конца: `scanner` из `/state`.
async fn run_scan(h: &H, body: Value) -> Value {
    let mut events = h.hits("POST", "/events");
    let (s, v) = h.post("/api/m/freevpn/scan/start", &body).await;
    assert_eq!(s, 200, "{v}");
    wait_event_reason(&mut events, "scan_finished").await;
    let (s, v) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s, 200, "{v}");
    v["scanner"].clone()
}

// B26, B28: с какой маскировкой искал движок, та и в статусе: и когда сигнатуру к `overrideAwg`
// собрал модуль, и когда длинную укоротил ради маршрута через WARP.
#[tokio::test]
async fn scan_status_shows_the_masking_the_engine_got() {
    let mut outer = own_warp_tunnel("162.159.192.1:2408");
    outer["link"]["kernel"] = json!("opkgtun3");
    let h = gw_module("fv-scan-ovr", json!([outer])).await;
    let log = install_scout_lines(&h, &[scout_hit("162.159.192.10:2408", 19, "HEL", "FI"), scout_done(1)]);
    let m = h.started().await;
    let long = format!("<b 0x{}>", "ab".repeat(1300));
    for (i, (body, jc, len)) in [
        (json!({"overrideAwg": {"signatureProfile": "quic_initial"}}), 10, 1200),
        (json!({"overrideAwg": {"jc": 5}}), 5, 1200),
        (json!({"overrideAwg": {"signatureProfile": "custom", "i1": long}}), 10, 1300),
        (
            json!({"overrideAwg": {"signatureProfile": "custom", "i1": long}, "ifname": "opkgtun3"}),
            10,
            1200,
        ),
    ]
    .into_iter()
    .enumerate()
    {
        let scan = run_scan(&h, body).await;
        let sent = scout_runs(&log)[i]["awg"].clone();
        let sig = sent["i"][0].as_str().unwrap();
        assert_eq!((&sent["jc"], sig.len()), (&json!(jc), len * 2), "{i}: {scan}");
        assert_eq!(scan["awg"]["i1"], format!("<b 0x{sig}>"), "{i}");
        assert_eq!(scan["awg"]["jc"], jc, "{i}");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B24, B28: находок нет, потому что отвечают только пропускаемые площадки, — ручной скан называет
// причину, лучший из ответивших серверов и маскировку, с которой он ответил. Никто не ответил —
// причины нет, это обычный пустой итог.
#[tokio::test]
async fn scan_with_only_excluded_colos_tells_why() {
    for (name, body) in [
        ("plain", json!({})),
        ("adaptive", json!({"filters": {"adaptive": true, "excludeColos": ["DME"]}})),
    ] {
        let h = gw_module(&format!("fv-scan-excl-{name}"), json!([])).await;
        let excluded = vec![
            scout_reject("162.159.192.11:2408", "colo_excluded", 20, "DME"),
            scout_reject("162.159.192.12:2408", "colo_excluded", 12, "DME"),
            scout_done(2),
        ];
        let log = install_scout_runs(&h, &[excluded, vec![scout_done(2)]]);
        let m = h.started().await;
        let scan = run_scan(&h, body.clone()).await;
        assert_eq!(scan["stage"], "failed", "{name}: {scan}");
        assert_eq!(scan["errorCode"], "freevpn.no_working_attempt", "{name}");
        assert_eq!(scan["error"], "отвечают только серверы пропускаемых площадок", "{name}");
        assert_eq!(scan["fallbackHit"]["endpoint"], "162.159.192.12:2408", "{name}");
        let run = scout_runs(&log)[0].clone();
        assert_eq!(run["emit_rejects"], true, "{name}: без отброшенных причины не узнать");
        let sent = run["awg"]["i"][0].as_str().unwrap();
        assert_eq!(scan["awg"]["i1"], format!("<b 0x{sent}>"), "{name}");

        let scan = run_scan(&h, body).await;
        assert_eq!(scan["stage"], "done", "{name}: {scan}");
        assert!(scan.get("fallbackHit").is_none() && scan.get("errorCode").is_none(), "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B39: имя, которое даёт модуль, свободно среди туннелей ядра, своих и чужих; введённое
// пользователем не меняется, кроме стандартного вида.
#[tokio::test]
async fn freevpn_given_name_is_free_among_tunnels() {
    let named = |id: &str, name: &str| {
        let mut t = tunnel_json(id, name, "162.159.192.1:2408", Some("freevpn"));
        t["publicKey"] = json!(sample_acct(id, "tok", [90u8; 32]).public_key);
        t
    };
    let list = json!([
        named("t-namaaa", "WARP HEL"),
        tunnel_json("t-nambbb", "WARP HEL 2", "192.0.2.1:51820", None),
        named("t-namccc", "WARP HEL 4"),
        named("t-namddd", "WARP"),
    ]);
    for (case, colo, name, want) in [
        ("empty", "HEL", "", "WARP HEL 3"),
        ("std", "HEL", "WARP", "WARP HEL 3"),
        ("num", "HEL", "WARP 5", "WARP HEL 5"),
        ("num-taken", "HEL", "WARP 4", "WARP HEL 3"),
        ("own", "HEL", "Мой", "Мой"),
        ("typed", "HEL", "WARP HEL", "WARP HEL"),
        ("no-colo", "", "", "WARP 2"),
        ("no-colo-typed", "", "WARP", "WARP"),
    ] {
        let h = gw_module(&format!("fv-name-{case}"), list.clone()).await;
        let m = h.started().await;
        let (s, v) = h
            .post(
                "/api/m/freevpn/apply",
                &json!({"action": "create", "endpoint": "162.159.192.9:2408", "colo": colo,
                        "name": name, "reuseAccount": true}),
            )
            .await;
        assert_eq!(s, 200, "{case}: {v}");
        assert_eq!(created_body(&h)["name"], want, "{case}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B39, B41: смена сервера имени туннеля не трогает. Имя по площадке даёт только создание: его первый
// сервер не ответил, туннель ставится на следующий — первое свободное имя новой площадки.
// Мутация: `created: true` при смене → красный.
#[tokio::test]
async fn freevpn_only_creation_names_the_tunnel_by_place() {
    for (case, others, want) in [
        ("free", &["Дом"][..], "WARP ARN"),
        ("taken", &["WARP ARN", "WARP ARN 2"][..], "WARP ARN 3"),
        ("number-dropped", &["WARP FRA"][..], "WARP ARN"),
    ] {
        let list = ["t-othaaa", "t-othbbb"]
            .iter()
            .zip(others)
            .map(|(id, name)| tunnel_json(id, name, "192.0.2.1:51820", None))
            .collect();
        let mut h =
            gw_module_with(&format!("fv-name-{case}"), Value::Array(list), |ep| ep == THREE[1]).await;
        h.waits.connect = WAIT_SHORT;
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({})).await;
        assert_eq!(gw["result"]["name"], want, "{case}: {gw}");
        assert_eq!(m.stop().await, exit::OK);
    }

    let h = gw_module("fv-name-swap", json!([own_warp_tunnel("162.159.192.1:2408")])).await;
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!((&gw["stage"], &gw["result"]["name"]), (&json!("done"), &json!("WARP HEL")), "{gw}");
    let (s, v) = h.post("/api/m/freevpn/apply", &swap_to("162.159.192.9:2408", "ARN")).await;
    assert_eq!((s, &v["name"]), (200, &json!("WARP HEL")), "{v}");
    assert!(put_bodies(&h).iter().all(|b| b.get("name").is_none()));
    assert_eq!(m.stop().await, exit::OK);
}

// B47: чужой туннель и свой не-WARP — отказ до поиска.
#[tokio::test]
async fn get_warp_swap_refuses_foreign_tunnel() {
    let foreign = tunnel_json(SWAP_ID, "Чужой", "162.159.192.1:2408", None);
    let mut plain = tunnel_json(SWAP_ID, "Свой, не WARP", "203.0.113.5:51820", Some("freevpn"));
    plain["peer"]["publicKey"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");
    for (name, tun) in [("foreign", foreign), ("plain", plain)] {
        let h = gw_module(&format!("fv-gw-swap-{name}"), json!([tun])).await;
        let log = install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        assert_eq!((&gw["stage"], &gw["failedStage"]), (&json!("failed"), &json!("account")));
        assert_eq!(gw["errorCode"], "freevpn.not_owned", "{name}");
        assert!(!log.exists(), "{name}: помощник запущен");
        assert_eq!(count(&h, "PUT", "/tunnels"), 0);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B46: поля создания в запросе смены — ошибка, а не молча забытый ввод.
#[tokio::test]
async fn get_warp_swap_rejects_create_fields() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let h = gw_module("fv-gw-swap-400", json!([tun])).await;
    install_scout_lines(&h, &[]);
    let m = h.started().await;
    for extra in [
        json!({"name": "WARP"}),
        json!({"addressV4": "172.16.0.9"}),
        json!({"reuseAccount": false}),
        json!({"relayUrl": "https://relay.example.org"}),
        json!({"targetId": " "}),
        json!({"excludeColos": ["kja"]}),
        json!({"excludeColos": ["LED", "moscow"]}),
    ] {
        let mut body = json!({"targetId": SWAP_ID});
        body.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (s, v) = h.post("/api/m/freevpn/get-warp/start", &body).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (400, Some("freevpn.invalid_input")),
            "{extra}: {v}"
        );
    }
    assert_eq!(get_warp_state(&h).await["stage"], "idle");
    assert_eq!(m.stop().await, exit::OK);
}

// B47: запасной сервер — только отброшенный по площадке и ответивший на ping, самый быстрый.
#[tokio::test]
async fn get_warp_fallback_is_only_a_colo_excluded_reject() {
    let h = gw_module("fv-gw-fb", json!([])).await;
    let log = install_scout_lines(
        &h,
        &[
            scout_reject("162.159.192.10:2408", "rtt", 5, "DME"),
            scout_reject("162.159.192.11:2408", "colo_excluded", 20, "DME"),
            scout_reject("162.159.192.12:2408", "colo_excluded", 12, "DME"),
            scout_reject("162.159.192.13:2408", "colo_excluded", 15, "LED"),
            scout_reject("162.159.192.14:2408", "colo_excluded", 0, "LED"),
            scout_reject("162.159.192.15:2408", "no_ping", 0, ""),
            scout_reject("162.159.192.16:2408", "colo_excluded", -1, "LED"),
        ],
    );
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(gw["stage"], "failed", "{gw}");
    assert_eq!(gw["errorCode"], "freevpn.no_working_attempt");
    let fb = &gw["fallbackHit"];
    assert_eq!(fb["endpoint"], "162.159.192.12:2408", "{gw}");
    assert_eq!((&fb["pingMs"], &fb["colo"]), (&json!(12), &json!("DME")));
    // Без этого настоящий помощник об отброшенных не сообщает.
    for run in scout_runs(&log) {
        assert_eq!(run["emit_rejects"], true);
    }

    // Следующий запуск начинается без прежнего запасного сервера.
    start_stuck_search(&h, json!({})).await;
    assert!(get_warp_state(&h).await.get("fallbackHit").is_none());
    assert_eq!(m.stop().await, exit::OK);
}

// B47: запасной сервер отличается только пропускаемой площадкой: остальные условия запроса он
// проходит; Telegram у отброшенных движок не проверяет — с `requireTelegram` его нет.
#[tokio::test]
async fn get_warp_fallback_meets_other_filters() {
    let mut german = scout_reject("162.159.192.14:2408", "colo_excluded", 30, "LED");
    german["loc"] = json!("DE");
    let lines = [
        scout_reject("162.159.192.12:2408", "colo_excluded", 12, "DME"),
        german,
        json!({"type": "done", "scanned": 2}),
    ];
    for (name, body, want) in [
        ("country", json!({"allowedCountries": ["de"]}), json!("162.159.192.14:2408")),
        ("nobody", json!({"allowedCountries": ["FI"]}), Value::Null),
        ("telegram", json!({"requireTelegram": true}), Value::Null),
    ] {
        let h = gw_module(&format!("fv-gw-fb-{name}"), json!([])).await;
        install_scout_lines(&h, &lines);
        let m = h.started().await;
        let gw = run_get_warp(&h, body).await;
        assert_eq!(gw["stage"], "failed", "{name}: {gw}");
        assert_eq!(gw["fallbackHit"]["endpoint"], want, "{name}: {gw}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B47: есть находка — запасного сервера в статусе нет, даже если создать туннель не вышло.
#[tokio::test]
async fn get_warp_no_fallback_when_hits_exist() {
    let h = gw_module("fv-gw-fb-hit", json!([])).await;
    install_scout_lines(
        &h,
        &[
            scout_reject("162.159.192.12:2408", "colo_excluded", 12, "DME"),
            scout_hit("162.159.193.7:2408", 20, "FRA", "DE"),
            scout_reject("162.159.192.13:2408", "colo_excluded", 11, "DME"),
        ],
    );
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert!(gw.get("fallbackHit").is_none(), "{gw}");

    h.fake.rule(
        "POST",
        "/tunnels",
        400,
        json!({"code": "invalid_body", "message": "отказ ядра"}),
    );
    let gw = run_get_warp(&h, json!({"reuseAccount": true})).await;
    assert_eq!((&gw["stage"], &gw["failedStage"]), (&json!("failed"), &json!("create")));
    assert!(gw.get("fallbackHit").is_none(), "{gw}");
    assert_eq!(m.stop().await, exit::OK);
}

// Запасной сервер берётся теми же ручками: его адрес и пустой список исключений.
#[tokio::test]
async fn get_warp_fallback_endpoint_can_be_requested() {
    let h = gw_module("fv-gw-fb-go", json!([])).await;
    let log = install_scout_lines(&h, &[scout_hit("162.159.192.12:2408", 12, "DME", "RU")]);
    let m = h.started().await;
    let mut creates = h.hits("POST", "/tunnels");
    let gw = run_get_warp(
        &h,
        json!({"endpoints": ["162.159.192.12:2408"], "excludeColos": []}),
    )
    .await;
    assert_eq!(gw["stage"], "done", "{gw}");
    let sent = &scout_runs(&log)[0];
    assert_eq!(sent["endpoints"], json!(["162.159.192.12:2408"]));
    assert_eq!(sent["exclude_colos"], json!([]));
    let create = recv_timeout(&mut creates, "POST /tunnels").await;
    assert_eq!(create.body["peer"]["endpoint"], "162.159.192.12:2408");
    assert_eq!(m.stop().await, exit::OK);
}

// B46: общий путь смены не открыл ручную смену во время операции.
#[tokio::test]
async fn freevpn_apply_swap_still_refused_during_get_warp() {
    let tun = own_warp_tunnel("162.159.192.1:2408");
    let h = gw_module("fv-gw-swap-busy", json!([tun])).await;
    let m = h.started().await;
    start_stuck_search(&h, json!({"targetId": SWAP_ID})).await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"action": "swap", "targetId": SWAP_ID, "endpoint": "162.159.192.3:2408"}),
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v}");
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

/// Тело `POST /tunnels` последнего созданного туннеля.
fn created_body(h: &H) -> Value {
    h.fake
        .requests()
        .iter()
        .rev()
        .find(|r| r.method == "POST" && r.path == "/tunnels")
        .expect("туннель не создавался")
        .body
        .clone()
}

// B14, B16: 172.16.0.2 Cloudflare выдаёт всем; его держит интерфейс, который завели до модуля и
// которого среди туннелей ядра нет. Новый туннель берёт следующий свободный, заданный явно занятый
// адрес отклоняется.
#[tokio::test]
async fn freevpn_address_of_foreign_interface_is_taken() {
    let h = gw_module("fv-addr-foreign", json!([])).await;
    *h.iface_ipv4.lock().unwrap() =
        ["127.0.0.1", "192.168.1.1", "172.16.0.2"].map(str::to_owned).to_vec();
    install_scout_runs(&h, &[vec![scout_hit("162.159.192.10:2408", 19, "HEL", "FI"), scout_done(1)]]);
    let m = h.started().await;

    let apply = |address: &str| {
        json!({"action": "create", "endpoint": "162.159.192.1:2408", "reuseAccount": true,
               "addressV4": address})
    };
    let (s, v) = h.post("/api/m/freevpn/apply", &apply("172.16.0.2")).await;
    assert_eq!((s, &v["code"]), (409, &json!("freevpn.address_in_use")), "{v}");
    let (s, v) = h
        .post("/api/m/freevpn/account/address", &json!({"address": "172.16.0.2"}))
        .await;
    assert_eq!((s, &v["code"]), (409, &json!("freevpn.address_in_use")), "{v}");
    assert_eq!(count(&h, "POST", "/tunnels"), 0);

    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(created_body(&h)["interface"]["addresses"], json!(["172.16.0.3/32"]));
    assert_eq!(m.stop().await, exit::OK);
}

#[test]
fn iface_ipv4_reads_this_machine() {
    assert!(iface_ipv4().unwrap().contains(&"127.0.0.1".to_owned()));
}

// B43: `generated` у источника маскировки — её собрал модуль, и с тех пор она не менялась; панель
// спрашивает перед заменой только о той, которую иначе не вернуть. Туннель правили в карточке,
// маскировку дал пользователь — признака нет.
#[tokio::test]
async fn freevpn_generated_masking_is_told_from_own() {
    let h = gw_module("fv-mask-own", json!([])).await;
    install_scout_runs(&h, &[vec![scout_hit("162.159.192.10:2408", 19, "HEL", "FI"), scout_done(1)]]);
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(gw["stage"], "done", "{gw}");

    let generated = async || {
        let (s, v) = h.get("/api/m/freevpn/targets").await;
        assert_eq!(s, 200, "{v}");
        v["obfuscationSources"][0]["generated"].clone()
    };
    let mut created = tunnel_json("t-gwnew2", "WARP HEL", "162.159.192.10:2408", Some("freevpn"));
    created["interface"]["awg"] = created_body(&h)["interface"]["awg"].clone();
    h.fake.rule("GET", "/tunnels", 200, json!([created]));
    assert_eq!(generated().await, true, "после «Получить»");
    assert_eq!(m.stop().await, exit::OK);
    let m = h.started().await;
    assert_eq!(generated().await, true, "после перезапуска");

    // Правка любого поля, которое смена сервера сотрёт, — уже своя маскировка.
    for (field, value) in [
        ("i1", json!("<b 0x01>")),
        ("jc", json!(11)),
        ("s1", json!(15)),
        ("s4", json!(7)),
        ("h1", json!("5-10")),
        ("h4", json!("77")),
        ("headerProtectionKey", json!("a2V5")),
        ("contentPaddingAddition", json!("1-9")),
        ("rekeyAfterTime", json!("100-110")),
        ("randomTrailers", json!(true)),
        ("disableCookies", json!(true)),
    ] {
        let mut edited = created.clone();
        edited["interface"]["awg"][field] = value;
        h.fake.rule("GET", "/tunnels", 200, json!([edited]));
        assert_eq!(generated().await, false, "{field} сменили в карточке туннеля");
    }
    // Длину очереди смена сервера сохраняет.
    let mut edited = created.clone();
    edited["interface"]["awg"]["qlen"] = json!(1234);
    h.fake.rule("GET", "/tunnels", 200, json!([edited]));
    assert_eq!(generated().await, true, "qlen — не маскировка");

    live_core(&h, "t-gwnew2", json!([created]), |_| true);
    let gw = run_get_warp(&h, json!({"targetId": "t-gwnew2"})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    let (_, v) = h.get("/api/m/freevpn/targets").await;
    assert_ne!(
        v["obfuscationSources"][0]["awg"]["i1"], created["interface"]["awg"]["i1"],
        "смена сервера обязана принести новую сигнатуру"
    );
    assert_eq!(generated().await, true, "после «Сменить сервер»");

    let swap = async |extra: Value| {
        let mut b = json!({"action": "swap", "targetId": "t-gwnew2", "endpoint": "162.159.192.11:2408"});
        b.as_object_mut().unwrap().extend(extra.as_object().unwrap().clone());
        let (s, v) = h.post("/api/m/freevpn/apply", &b).await;
        assert_eq!(s, 200, "{v}");
        generated().await
    };
    assert_eq!(swap(json!({})).await, true, "маскировку не трогали");
    let own = json!({"signatureProfile": "custom", "jc": 4, "jmin": 40, "jmax": 70, "i1": "<b 0x01>"});
    assert_eq!(swap(json!({"awg": own})).await, false, "маскировка пользователя");
    assert_eq!(swap(json!({"protocol": "wg"})).await, true, "без маскировки");
    assert_eq!(disk_json(&h)["masks"].as_object().unwrap().len(), 1);

    let mut events = h.hits("POST", "/events");
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-gwnew2".parse().unwrap() });
    wait_event_reason(&mut events, "tunnel_deleted").await;
    assert!(disk_json(&h).get("masks").is_none());
    assert_eq!(m.stop().await, exit::OK);
}

/// Три находки на разных площадках, по возрастанию ping.
const THREE: [&str; 3] = ["162.159.192.11:2408", "162.159.192.12:2408", "162.159.192.13:2408"];

fn three_hits() -> Vec<Value> {
    vec![
        scout_hit(THREE[0], 20, "FRA", "DE"),
        scout_hit(THREE[1], 21, "ARN", "SE"),
        scout_hit(THREE[2], 22, "HEL", "FI"),
    ]
}

/// Адреса, записанные в ядро, по порядку: `POST` и `PUT` туннелей, кроме правок одной проверки.
fn written_endpoints(h: &H) -> Vec<(String, String)> {
    h.fake
        .requests()
        .iter()
        .filter(|r| (r.method == "POST" || r.method == "PUT") && r.path.starts_with("/tunnels"))
        .filter_map(|r| Some((r.method.clone(), r.body["peer"]["endpoint"].as_str()?.to_owned())))
        .collect()
}

fn pairs(first: &str, endpoints: &[&str]) -> Vec<(String, String)> {
    endpoints
        .iter()
        .enumerate()
        .map(|(i, e)| ((if i == 0 { first } else { "PUT" }).to_owned(), (*e).to_owned()))
        .collect()
}

const WAIT_FOREVER: Duration = Duration::from_secs(3600);
const WAIT_SHORT: Duration = Duration::from_millis(200);

// B52: сервер, найденный поиском, туннелю может не ответить — тогда у того же туннеля ставится
// следующая находка, и итог о ней. Мутация: без проверки связи / второй `POST` → красный.
#[tokio::test]
async fn get_warp_moves_to_next_hit_when_server_is_silent() {
    for swap in [false, true] {
        let tunnels = if swap { json!([own_warp_tunnel("162.159.192.1:2408")]) } else { json!([]) };
        let mut h = gw_module_with(&format!("fv-gw-next-{swap}"), tunnels, |ep| ep == THREE[1]).await;
        h.waits.connect = WAIT_SHORT;
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let body = if swap { json!({"targetId": SWAP_ID}) } else { json!({"reuseAccount": true}) };
        let gw = run_get_warp(&h, body).await;
        assert_eq!(gw["stage"], "done", "{gw}");
        assert_eq!(gw["result"]["endpoint"], THREE[1]);
        assert_eq!(gw["result"]["name"], if swap { "WARP HEL" } else { "WARP ARN" });
        assert_eq!(gw["result"]["accountReused"], !swap, "это из создания");
        assert_eq!(gw["result"]["tunnelId"], if swap { SWAP_ID } else { "t-gwnew2" });
        assert_eq!(gw["selectedHit"]["endpoint"], THREE[1]);
        assert_eq!(
            written_endpoints(&h),
            pairs(if swap { "PUT" } else { "POST" }, &THREE[..2])
        );
        let id = if swap { SWAP_ID } else { "t-gwnew2" };
        let disk = disk_json(&h);
        assert_eq!(disk["places"][id]["colo"], "ARN");
        // B69: в истории одна смена, а у созданного туннеля — ни одной.
        let log = &disk["swaps"][id];
        if swap {
            assert_eq!((&log["total"], log["items"].as_array().unwrap().len()), (&json!(1), 1));
            let item = &log["items"][0];
            assert_eq!(item["oldEndpoint"], "162.159.192.1:2408", "{item}");
            assert_eq!((&item["newEndpoint"], &item["pingMs"]), (&json!(THREE[1]), &json!(21)));
        } else {
            assert_eq!(*log, Value::Null);
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B52: больше трёх серверов не пробуется, находок меньше — пробуются все; туннель остаётся с
// последним, и `result` о нём говорит. Мутация: предел 4 / `result` стёрт отказом → красный.
#[tokio::test]
async fn get_warp_gives_up_after_three_silent_servers() {
    for n in [2, 4] {
        let mut h = gw_module_with(&format!("fv-gw-silent-{n}"), json!([]), |_| false).await;
        h.waits.connect = WAIT_SHORT;
        let mut hits = three_hits();
        hits.push(scout_hit("162.159.192.14:2408", 23, "HEL", "FI"));
        install_scout_lines(&h, &hits[..n]);
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({})).await;
        assert_eq!(
            (&gw["stage"], &gw["failedStage"], &gw["errorCode"]),
            (&json!("failed"), &json!("create"), &json!("freevpn.not_connected")),
            "{gw}"
        );
        assert_eq!(gw["error"], "серверы нашлись, но туннель ни к одному не подключился");
        let tried = &THREE[..n.min(3)];
        assert_eq!(written_endpoints(&h), pairs("POST", tried));
        assert_eq!(gw["result"]["tunnelId"], "t-gwnew2");
        assert_eq!(gw["result"]["endpoint"], *tried.last().unwrap());
        assert!(gw.get("fallbackHit").is_none(), "{gw}");
        assert_eq!(disk_json(&h)["owned"], json!(["t-gwnew2"]), "туннель остаётся");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B52: связь через новый сервер — новое рукопожатие при ядре уже на новом адресе. Ядро отвечает
// на `PUT` раньше, чем применяет правку: до неё рукопожатие и `running` — прежнего сервера. А
// `running` нового NDMS ставит на несколько секунд позже рукопожатия, поэтому его не ждём. Мутация:
// убрать любое из условий / требовать `running` → красный.
#[tokio::test]
async fn get_warp_does_not_trust_the_old_session() {
    const OLD: &str = "162.159.192.1:2408";
    let old = own_warp_tunnel(OLD);
    let new_shake = json!(1_797_900_000u64);
    for (name, endpoint, state, handshake, code) in [
        ("not-applied", OLD, "running", old["handshake"].clone(), "freevpn.tunnel_error"),
        ("not-applied-new-shake", OLD, "running", new_shake.clone(), "freevpn.tunnel_error"),
        ("old-shake", THREE[0], "running", old["handshake"].clone(), "freevpn.not_connected"),
        ("no-shake", THREE[0], "running", Value::Null, "freevpn.not_connected"),
        ("starting", THREE[0], "starting", new_shake.clone(), ""),
        ("connected", THREE[0], "running", new_shake, ""),
    ] {
        let mut h = gw_module(&format!("fv-gw-old-{name}"), json!([old])).await;
        h.waits = Waits { apply: WAIT_SHORT, connect: WAIT_SHORT };
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        let mut after = old.clone();
        after["peer"]["endpoint"] = json!(THREE[0]);
        after["endpoint"] = json!(endpoint);
        after["state"] = json!(state);
        after["handshake"] = handshake;
        let fake = h.fake.clone();
        h.fake.on("PUT", "/tunnels/", move |_| {
            fake.rule("GET", "/tunnels", 200, json!([after]));
            fake.emit(CoreEvent::TunnelChanged { id: SWAP_ID.parse().unwrap() });
        });
        install_scout_lines(&h, &three_hits()[..1]);
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        if code.is_empty() {
            assert_eq!(gw["stage"], "done", "{name}: {gw}");
        } else {
            assert_eq!(gw["errorCode"], code, "{name}: {gw}");
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B52: ожидание кончает `tunnel.changed`, а не срок; без события туннель не перечитывается.
// Мутация: событие не отмечается → таймаут; опрос → красный.
#[tokio::test]
async fn get_warp_connection_is_seen_by_event() {
    let mut h = gw_module_with("fv-gw-event", json!([]), |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = start_and_wait_written(&h, json!({})).await;
    let reads = count(&h, "GET", "/tunnels");
    tokio::time::sleep(WAIT_SHORT).await;
    assert_eq!(count(&h, "GET", "/tunnels"), reads, "опрос");

    let mut t = h_tunnel(&h).await;
    t["state"] = json!("running");
    t["handshake"] = json!(1_797_900_100u64);
    h.fake.rule("GET", "/tunnels", 200, json!([t]));
    h.fake.emit(CoreEvent::TunnelChanged { id: "t-gwnew2".parse().unwrap() });
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..1]));
    assert_eq!(m.stop().await, exit::OK);
}

/// Запускает операцию и ждёт, пока она запишет туннель и один раз его прочитает: дальше решают
/// только события, посланные тестом, отмена и срок.
async fn start_and_wait_written(h: &H, body: Value) -> mpsc::UnboundedReceiver<Recorded> {
    if *h.core_mode.lock().unwrap() == CoreMode::Live {
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
    }
    let mut events = h.hits("POST", "/events");
    let mut reads = h.hits("GET", "/tunnels");
    let (s, v) = h.post("/api/m/freevpn/get-warp/start", &body).await;
    assert_eq!(s, 200, "{v}");
    loop {
        wait_event_reason(&mut events, "get_warp_stage").await;
        let gw = get_warp_state(h).await;
        if gw["result"].is_object() {
            assert_eq!((&gw["running"], &gw["step"]), (&json!(true), &json!(4)), "{gw}");
            break;
        }
    }
    loop {
        let all = h.fake.requests();
        let write = all.iter().rposition(|r| r.path.starts_with("/tunnels") && r.method != "GET").unwrap();
        if all[write..].iter().any(|r| r.method == "GET" && r.path == "/tunnels") {
            return events;
        }
        recv_timeout(&mut reads, "чтение туннеля после записи").await;
    }
}

/// Туннель, каким его сейчас отдаёт ядро.
async fn h_tunnel(h: &H) -> Value {
    let core = awgm_proto::core::Core::new(PathBuf::from(&h.env[ev::CORE_SOCK]), NAME.parse().unwrap());
    serde_json::to_value(&core.tunnels().await.unwrap()[0]).unwrap()
}

// B52: у kernel события о рукопожатии нет — решает одно чтение по сроку; опроса между ними нет.
// Неудавшееся первое чтение ничего не решает; первое удачное — уже по сроку применения — начинает
// срок связи. Считаются чтения, а не время между ними: под нагрузкой оно любое; что опроса нет,
// проверяет `get_warp_connection_is_seen_by_event`. Мутация: без чтения по сроку / срок связи не
// начат → красный.
#[tokio::test]
async fn get_warp_reads_the_tunnel_once_more_at_the_deadline() {
    let busy = (500, json!({"code": "internal", "message": "ядро занято"}));
    // Связь видна в чтении `connected`.
    for (name, first, connected) in
        [("starting", None, 2), ("unread", Some(busy.clone()), 2), ("late", Some(busy), 3)]
    {
        let mut h = gw_module_with(&format!("fv-gw-deadline-{name}"), json!([]), |_| false).await;
        // Первое чтение удалось — идёт срок связи, нет — ещё срок применения.
        h.waits = Waits { apply: WAIT_SHORT, connect: WAIT_SHORT };
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
        install_scout_lines(&h, &three_hits());
        // Сколько раз туннель прочитан после записи.
        let reads = Arc::new(Mutex::new(None::<u32>));
        let (posted, fake) = (reads.clone(), h.fake.clone());
        h.fake.on("POST", "/tunnels", move |_| {
            *posted.lock().unwrap() = Some(0);
            if let Some((status, body)) = &first {
                fake.rule("GET", "/tunnels", *status, body.clone());
            }
        });
        let (seen, fake) = (reads.clone(), h.fake.clone());
        h.fake.on("GET", "/tunnels", move |_| {
            let mut seen = seen.lock().unwrap();
            let Some(seen) = seen.as_mut() else { return };
            *seen += 1;
            if *seen >= 2 {
                let mut t = tunnel_json("t-gwnew2", "WARP FRA", THREE[0], Some("freevpn"));
                t["endpoint"] = json!(THREE[0]);
                if *seen < connected {
                    t["handshake"] = Value::Null;
                }
                fake.rule("GET", "/tunnels", 200, json!([t]));
            }
        });
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({})).await;
        assert_eq!(gw["stage"], "done", "{name}: {gw}");
        assert_eq!(gw["result"]["endpoint"], THREE[0]);
        assert_eq!(*reads.lock().unwrap(), Some(connected), "{name}: сразу после записи и по срокам");
        assert_eq!(m.stop().await, exit::OK);
    }
}

/// Туннель операции меняется в ядре, и оно об этом сообщает.
async fn core_changes(h: &H, change: impl FnOnce(&mut Value)) {
    let mut t = h_tunnel(h).await;
    change(&mut t);
    let id = t["id"].as_str().unwrap().parse().unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([t]));
    h.fake.emit(CoreEvent::TunnelChanged { id });
}

// B52: срок связи идёт с чтения, где ядро уже на новом адресе. Применение дольше него сервер не
// бракует: `PUT` следующего оборвал бы почти поднятый туннель. Мутация: срок от записи → второй
// `PUT`, красный.
#[tokio::test]
async fn get_warp_connection_wait_starts_when_the_core_applied_the_write() {
    for swap in [false, true] {
        let tunnels = if swap { json!([own_warp_tunnel("162.159.192.1:2408")]) } else { json!([]) };
        let mut h = gw_module(&format!("fv-gw-applied-{swap}"), tunnels).await;
        h.waits = Waits { apply: WAIT_FOREVER, connect: WAIT_SHORT };
        *h.core_mode.lock().unwrap() = CoreMode::Accepts;
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let body = if swap { json!({"targetId": SWAP_ID}) } else { json!({}) };
        let mut events = start_and_wait_written(&h, body).await;
        tokio::time::sleep(WAIT_SHORT * 3).await;
        let gw = get_warp_state(&h).await;
        assert_eq!((&gw["running"], &gw["step"]), (&json!(true), &json!(4)), "{gw}");
        core_changes(&h, |t| {
            t["endpoint"] = json!(THREE[0]);
            t["handshake"] = json!(1_797_900_100u64);
        })
        .await;
        wait_event_reason(&mut events, "get_warp_finished").await;
        let gw = get_warp_state(&h).await;
        assert_eq!(gw["stage"], "done", "{gw}");
        assert_eq!(written_endpoints(&h), pairs(if swap { "PUT" } else { "POST" }, &THREE[..1]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B52: ядро перешло на новый адрес — с этого чтения идёт срок связи, и сервер, не ответивший за
// него, сменяется. Мутация: срок применения остаётся в силе → таймаут.
#[tokio::test]
async fn get_warp_silent_server_is_judged_by_the_connection_wait() {
    let mut h = gw_module_with("fv-gw-applied-silent", json!([]), |ep| ep == THREE[1]).await;
    h.waits = Waits { apply: WAIT_FOREVER, connect: WAIT_SHORT };
    *h.core_mode.lock().unwrap() = CoreMode::Accepts;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = start_and_wait_written(&h, json!({})).await;
    *h.core_mode.lock().unwrap() = CoreMode::Live;
    core_changes(&h, |t| t["endpoint"] = json!(THREE[0])).await;
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["result"]["endpoint"]), (&json!("done"), &json!(THREE[1])), "{gw}");
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..2]));
    assert_eq!(m.stop().await, exit::OK);
}

// B52: ядро так и не применило запись — операция не виснет, но и других серверов не шлёт: дело не
// в сервере, и код об этом говорит. Мутация: перебор по сроку применения → второй `PUT`, красный;
// `not_connected` → красный.
#[tokio::test]
async fn get_warp_gives_up_when_the_core_does_not_apply_the_write() {
    let old = own_warp_tunnel("162.159.192.1:2408");
    let mut h = gw_module("fv-gw-never-applied", json!([old])).await;
    h.waits = Waits { apply: Duration::from_secs(1), connect: WAIT_FOREVER };
    *h.core_mode.lock().unwrap() = CoreMode::Accepts;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(
        (&gw["stage"], &gw["failedStage"], &gw["errorCode"], &gw["error"]),
        (
            &json!("failed"),
            &json!("swap"),
            &json!("freevpn.tunnel_error"),
            &json!("Роутер не применил настройки за 1 с")
        ),
        "{gw}"
    );
    assert_eq!(gw["result"]["endpoint"], THREE[0]);
    assert_eq!(written_endpoints(&h), pairs("PUT", &THREE[..1]));
    assert_eq!(m.stop().await, exit::OK);
}

// B52: пока операция ждёт, пользователь сменил у туннеля сервер или нажал «Стоп»: туннель его —
// операция кончается отменой, следующий сервер поверх его правки не пишется. Мутация: своя запись
// не сверяется → красный; «Стоп» — успех → `done`, красный.
#[tokio::test]
async fn get_warp_leaves_the_tunnel_to_the_user_who_edits_it() {
    for swap in [false, true] {
        for stop in [false, true] {
            let tunnels = if swap { json!([own_warp_tunnel("162.159.192.1:2408")]) } else { json!([]) };
            let mut h = gw_module_with(&format!("fv-gw-taken-{swap}-{stop}"), tunnels, |_| false).await;
            h.waits.connect = WAIT_FOREVER;
            install_scout_lines(&h, &three_hits());
            let m = h.started().await;
            let body = if swap { json!({"targetId": SWAP_ID}) } else { json!({}) };
            let mut events = start_and_wait_written(&h, body).await;
            core_changes(&h, |t| {
                if stop {
                    t["enabled"] = json!(false);
                    t["state"] = json!("stopped");
                } else {
                    // Новый адрес ядро приняло и уже соединилось с ним.
                    t["peer"]["endpoint"] = json!("198.51.100.7:51820");
                    t["endpoint"] = json!("198.51.100.7:51820");
                    t["state"] = json!("running");
                    t["handshake"] = json!(1_797_900_100u64);
                }
            })
            .await;
            wait_event_reason(&mut events, "get_warp_finished").await;
            let gw = get_warp_state(&h).await;
            assert_eq!(
                (&gw["stage"], &gw["running"], &gw["aborted"]),
                (&json!("cancelled"), &json!(false), &json!(true)),
                "{gw}"
            );
            assert_eq!(gw["result"]["endpoint"], THREE[0]);
            assert!(gw.get("errorCode").is_none_or(|c| c == ""), "{gw}");
            assert_eq!(written_endpoints(&h), pairs(if swap { "PUT" } else { "POST" }, &THREE[..1]));
            assert_eq!(count(&h, "DELETE", "/tunnels"), 0);
            assert_eq!(m.stop().await, exit::OK);
        }
    }
}

// B52: «Стоп» пришёлся между последним чтением молчавшего сервера и записью следующего: это тоже
// вмешательство, а не туннель, выключенный до операции. Мутация: признак берётся из второй
// записи → `done`, красный.
#[tokio::test]
async fn get_warp_stop_between_servers_is_not_success() {
    let mut h = gw_module_with("fv-gw-stop-between", json!([]), |_| false).await;
    h.waits.connect = WAIT_SHORT;
    *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
    let reads = Arc::new(Mutex::new(None::<u32>));
    let posted = reads.clone();
    h.fake.on("POST", "/tunnels", move |_| *posted.lock().unwrap() = Some(0));
    let fake = h.fake.clone();
    h.fake.on("GET", "/tunnels", move |_| {
        let mut reads = reads.lock().unwrap();
        let Some(n) = reads.as_mut() else { return };
        *n += 1;
        // Первое — сразу, второе — по сроку, третье — снимок перед `PUT`.
        if *n >= 3 {
            let ep = if *n == 3 { THREE[0] } else { THREE[1] };
            let mut t = own_warp_tunnel(ep);
            t["id"] = json!("t-gwnew2");
            t["enabled"] = json!(false);
            t["state"] = json!("stopped");
            fake.rule("GET", "/tunnels", 200, json!([t]));
        }
    });
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({})).await;
    assert_eq!(gw["stage"], "cancelled", "{gw}");
    assert_eq!(gw["result"]["endpoint"], THREE[1]);
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..2]));
    assert_eq!(m.stop().await, exit::OK);
}

// B52: модуль перезапущен, пока операция ждала связи: её состояние было в памяти, туннель остаётся
// своим и с последним записанным сервером, перебор никто не продолжает.
#[tokio::test]
async fn get_warp_module_restart_keeps_the_tunnel() {
    let mut h = gw_module_with("fv-gw-restart", json!([]), |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let _events = start_and_wait_written(&h, json!({})).await;
    assert_eq!(m.stop().await, exit::OK);

    let m = h.started().await;
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["running"]), (&json!("idle"), &json!(false)), "{gw}");
    let t = target_of(&h, "t-gwnew2").await;
    assert_eq!(t["endpoint"], THREE[0], "{t}");
    assert_eq!(disk_json(&h)["owned"], json!(["t-gwnew2"]));
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..1]));
    assert_eq!(count(&h, "DELETE", "/tunnels"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B52: NDMS на миг не ответил ядру — туннель тут ни при чём: операция ждёт дальше, и лишь по сроку
// это отказ. Мутация: любая `error` решает сразу → красный.
#[tokio::test]
async fn get_warp_waits_out_a_silent_ndms() {
    for recovers in [true, false] {
        let mut h = gw_module_with(&format!("fv-gw-ndms-{recovers}"), json!([]), |_| false).await;
        h.waits.connect = if recovers { WAIT_FOREVER } else { WAIT_SHORT };
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
        let fake = h.fake.clone();
        h.fake.on("POST", "/tunnels", move |_| {
            let mut t = tunnel_json("t-gwnew2", "WARP FRA", THREE[0], Some("freevpn"));
            t["endpoint"] = json!(THREE[0]);
            t["handshake"] = Value::Null;
            t["state"] = json!("error");
            t["reason"] = json!(NDMS_SILENT);
            fake.rule("GET", "/tunnels", 200, json!([t]));
        });
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let gw = if recovers {
            let mut events = start_and_wait_written(&h, json!({})).await;
            core_changes(&h, |t| {
                t["state"] = json!("starting");
                t.as_object_mut().unwrap().remove("reason");
                t["handshake"] = json!(1_797_900_100u64);
            })
            .await;
            wait_event_reason(&mut events, "get_warp_finished").await;
            get_warp_state(&h).await
        } else {
            run_get_warp(&h, json!({})).await
        };
        if recovers {
            assert_eq!(gw["stage"], "done", "{gw}");
        } else {
            assert_eq!(
                (&gw["stage"], &gw["errorCode"], &gw["error"]),
                (&json!("failed"), &json!("freevpn.tunnel_error"), &json!(NDMS_SILENT)),
                "{gw}"
            );
        }
        assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..1]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B52: ядро не подняло туннель — отказ сразу, с его причиной; другие серверы не помогут.
// Причина, которая была и до правки, ничего не решает, пока не пережила срок. Мутация: перебор
// при `error` / старая причина решает сразу → красный.
#[tokio::test]
async fn get_warp_core_error_stops_at_once() {
    let error = |endpoint: &str, reason: &str| {
        let mut t = own_warp_tunnel(endpoint);
        t["state"] = json!("error");
        t["reason"] = json!(reason);
        t
    };
    for (name, before, after, wait) in [
        ("new", "нет связи с провайдером", "адрес занят", WAIT_FOREVER),
        ("same", "нет связи с провайдером", "нет связи с провайдером", WAIT_SHORT),
    ] {
        let old = error("162.159.192.1:2408", before);
        let mut h = gw_module(&format!("fv-gw-err-{name}"), json!([old])).await;
        h.waits = Waits { apply: wait, connect: wait };
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        let mut after_t = error(THREE[0], after);
        // Ошибка — правка не применена: ядро на прежнем адресе.
        after_t["endpoint"] = json!("162.159.192.1:2408");
        let fake = h.fake.clone();
        h.fake.on("PUT", "/tunnels/", move |_| {
            fake.rule("GET", "/tunnels", 200, json!([after_t]));
        });
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
        assert_eq!(
            (&gw["stage"], &gw["errorCode"], &gw["error"]),
            (&json!("failed"), &json!("freevpn.tunnel_error"), &json!(after)),
            "{name}: {gw}"
        );
        assert_eq!(gw["result"]["endpoint"], THREE[0], "{name}");
        assert_eq!(count(&h, "PUT", "/tunnels"), 1, "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }

    // Старая причина видна, пока правка применяется; потом туннель подключился.
    let old = error("162.159.192.1:2408", "нет связи с провайдером");
    let mut h = gw_module("fv-gw-err-gone", json!([old])).await;
    h.waits = Waits { apply: WAIT_FOREVER, connect: WAIT_FOREVER };
    *h.core_mode.lock().unwrap() = CoreMode::Accepts;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = start_and_wait_written(&h, json!({"targetId": SWAP_ID})).await;
    let mut t = own_warp_tunnel(THREE[0]);
    t["handshake"] = json!(1_797_900_000u64);
    h.fake.rule("GET", "/tunnels", 200, json!([t]));
    h.fake.emit(CoreEvent::TunnelChanged { id: SWAP_ID.parse().unwrap() });
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(m.stop().await, exit::OK);
}

// B48: отмена, пока операция ждёт связи: серверов больше не пробуется, туннель остаётся, итог —
// `cancelled` с ним. Остановка модуля ожидание тоже прерывает.
#[tokio::test]
async fn get_warp_cancel_while_waiting_keeps_the_tunnel() {
    for shutdown in [false, true] {
        let mut h = gw_module_with(&format!("fv-gw-wait-cancel-{shutdown}"), json!([]), |_| false).await;
        h.waits.connect = WAIT_FOREVER;
        install_scout_lines(&h, &three_hits());
        let m = h.started().await;
        let _events = start_and_wait_written(&h, json!({})).await;
        if !shutdown {
            let stop = json!({});
            let (s, v) = tokio::time::timeout(TEST_WAIT_TIMEOUT, h.post("/api/m/freevpn/get-warp/stop", &stop))
                .await
                .expect("ожидание связи не прервано");
            assert_eq!(s, 200, "{v}");
            let gw = get_warp_state(&h).await;
            assert_eq!((&gw["stage"], &gw["aborted"]), (&json!("cancelled"), &json!(true)), "{gw}");
            assert_eq!(gw["result"]["endpoint"], THREE[0]);
        }
        assert_eq!(m.stop().await, exit::OK);
        assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..1]));
        assert_eq!(disk_json(&h)["owned"], json!(["t-gwnew2"]));
    }
}

// B48: отмена, пока второму серверу отправлена правка: ядро её приняло — `result` о том сервере,
// что у туннеля, `selectedHit` — о нём же, а итог всё равно `cancelled`. Мутация: поздний итог
// отброшен / `selectedHit` прежний → красный.
#[tokio::test]
async fn get_warp_cancel_during_the_second_write_tells_the_actual_server() {
    let mut h = gw_module_with("fv-gw-cancel-second", json!([]), |_| false).await;
    h.waits.connect = WAIT_SHORT;
    let mut core = SilentCore::install(&mut h);
    core.hold("PUT /tunnels/");
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let (s, v) = h.post("/api/m/freevpn/get-warp/start", &json!({})).await;
    assert_eq!(s, 200, "{v}");
    recv_timeout(&mut core.held, "PUT /tunnels").await;
    let (s, v) = h.post("/api/m/freevpn/get-warp/stop", &json!({})).await;
    assert_eq!(s, 200, "{v}");
    let gw = get_warp_state(&h).await;
    assert_eq!(gw["stage"], "cancelled", "{gw}");
    assert_eq!(gw["result"]["endpoint"], THREE[0]);
    wait_event_reason(&mut events, "get_warp_finished").await;
    core.release.notify_one();
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["stage"], &gw["aborted"]), (&json!("cancelled"), &json!(true)), "{gw}");
    assert_eq!(gw["result"]["endpoint"], THREE[1]);
    assert_eq!(gw["result"]["name"], "WARP ARN");
    assert_eq!(gw["selectedHit"]["endpoint"], THREE[1]);
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..2]));
}

// B52: у выключенного туннеля связи не бывает — смена сервера кончается записью.
#[tokio::test]
async fn get_warp_swap_of_disabled_tunnel_does_not_wait() {
    let mut tun = own_warp_tunnel("162.159.192.1:2408");
    tun["enabled"] = json!(false);
    let mut h = gw_module_with("fv-gw-disabled", json!([tun]), |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(written_endpoints(&h), pairs("PUT", &THREE[..1]));
    assert_eq!(m.stop().await, exit::OK);
}

// B52: туннель удалили, пока операция ждала связи: ждать и перебирать нечего.
#[tokio::test]
async fn get_warp_tunnel_deleted_while_waiting() {
    let mut h = gw_module_with("fv-gw-wait-gone", json!([]), |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = start_and_wait_written(&h, json!({})).await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.emit(CoreEvent::TunnelDeleted { id: "t-gwnew2".parse().unwrap() });
    wait_event_reason(&mut events, "get_warp_finished").await;
    let gw = get_warp_state(&h).await;
    assert_eq!(gw["errorCode"], "freevpn.tunnel_gone", "{gw}");
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B39, B41: прямой `/apply` связи не ждёт и серверы не перебирает.
#[tokio::test]
async fn freevpn_apply_does_not_wait_for_connection() {
    let mut h = gw_module_with("fv-apply-nowait", json!([]), |_| false).await;
    h.waits.connect = WAIT_FOREVER;
    let m = h.started().await;
    for body in [
        json!({"action": "create", "endpoint": THREE[0], "reuseAccount": true}),
        json!({"action": "swap", "targetId": "t-gwnew2", "endpoint": THREE[1]}),
    ] {
        let (s, v) = tokio::time::timeout(TEST_WAIT_TIMEOUT, h.post("/api/m/freevpn/apply", &body))
            .await
            .expect("`/apply` ждёт связи");
        assert_eq!(s, 200, "{v}");
        assert!(v.get("before").is_none(), "{v}");
    }
    assert_eq!(written_endpoints(&h), pairs("POST", &THREE[..2]));
    assert_eq!(m.stop().await, exit::OK);
}

fn swap_to(endpoint: &str, colo: &str) -> Value {
    json!({"action": "swap", "targetId": SWAP_ID, "endpoint": endpoint, "colo": colo})
}

fn put_bodies(h: &H) -> Vec<Value> {
    h.fake.requests().into_iter().filter(|r| r.method == "PUT").map(|r| r.body).collect()
}

// B64: туннель создаётся с проверкой WARP раз в 30 с. Мутация: без `method` / другой период → красный.
#[tokio::test]
async fn create_sends_warp_check() {
    let h = gw_module("fv-check-create", json!([])).await;
    let m = h.started().await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"action": "create", "endpoint": "162.159.192.9:2408", "colo": "HEL",
                    "reuseAccount": true}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(
        created_body(&h)["check"],
        json!({"method": "warp", "intervalSec": 30, "excludeColos": ["DME", "LED"]})
    );
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B65: город, который выбрал пользователь, провалом не считается; остальные пропускаемые — считаются.
// Мутация: отдать список настроек целиком → красный (выбранная Москва — вечный провал).
#[tokio::test]
async fn exclusions_spare_chosen_place() {
    let h = gw_module("fv-check-spare", json!([])).await;
    let m = h.started().await;
    let (s, v) = h
        .post(
            "/api/m/freevpn/apply",
            &json!({"action": "create", "endpoint": "162.159.192.9:2408", "colo": "DME",
                    "reuseAccount": true}),
        )
        .await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(created_body(&h)["check"]["excludeColos"], json!(["LED"]));
    assert_eq!(m.stop().await, exit::OK);

    let h = gw_module("fv-check-spare-swap", json!([own_warp_tunnel("162.159.192.1:2408")])).await;
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    for (endpoint, colo, want) in [
        ("162.159.192.3:2408", "LED", json!({"excludeColos": ["DME"]})),
        // Правка одной маскировки: место прежнее и без названной площадки.
        ("162.159.192.3:2408", "", Value::Null),
        ("162.159.192.4:2408", "ARN", json!({"excludeColos": ["DME", "LED"]})),
        ("162.159.192.5:2408", "FRA", Value::Null),
    ] {
        let (s, v) = h.post("/api/m/freevpn/apply", &swap_to(endpoint, colo)).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(put_bodies(&h).last().unwrap()["check"], want, "{endpoint} {colo}");
        // Сведение по событию этой же записи ничего не правит.
        wait_event_reason(&mut events, "tunnel_changed").await;
    }
    assert_eq!(put_bodies(&h).len(), 4);
    assert_eq!(m.stop().await, exit::OK);
}

// B65: сервер вписал человек — города у него никто не выбирал, проверка по городу не судит. Поставил модуль —
// список полный, и когда площадка неизвестна. Мутация: полный список без места / поиск без кода места не
// пишет → красный.
#[tokio::test]
async fn user_server_has_no_exclusions() {
    let h = gw_module("fv-check-user", json!([own_warp_tunnel(OLD)])).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "", "")]);
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    user_server(&h, "ok");
    changed(&h, SWAP_ID);
    wait_event_reason(&mut events, "tunnel_changed").await;
    assert_eq!(put_bodies(&h), [json!({"check": {"excludeColos": []}})]);
    // И смена списка его не касается.
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]})).await;
    assert_eq!((s, count(&h, "PUT", "/tunnels")), (200, 1), "{v}");

    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    assert_eq!(put_bodies(&h)[1]["check"], json!({"excludeColos": ["KJA"]}));
    let (s, v) = h.post("/api/m/freevpn/apply", &swap_to("162.159.192.9:2408", "")).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(put_bodies(&h)[2]["check"], json!({"excludeColos": []}));
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(count(&h, "PUT", "/tunnels"), 3);

    let h = gw_module("fv-check-user-create", json!([])).await;
    let m = h.started().await;
    let create = json!({"action": "create", "endpoint": "162.159.192.8:2408", "reuseAccount": true});
    let (s, v) = h.post("/api/m/freevpn/apply", &create).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(created_body(&h)["check"]["excludeColos"], json!([]));
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
}

// B65: сменили список в настройках — у каждого своего WARP одна правка одним полем; дальше сводить
// нечего, а чужой WARP и свой не-WARP не трогаются. Мутация: без сравнения с ядром → `PUT` на каждое
// `tunnel.changed`, красный.
#[tokio::test]
async fn config_change_updates_own_tunnels_once() {
    let own = |id: &str| tunnel_json(id, "WARP HEL", "162.159.192.1:2408", Some("freevpn"));
    let h = gw_module("fv-check-config", json!([own("t-chkaaa"), own("t-chkbbb")])).await;
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    assert_eq!(count(&h, "PUT", "/tunnels"), 0, "список прежний");
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"excludeColos": ["WAW", "KJA"]})).await;
    assert_eq!(s, 200, "{v}");
    let want = json!({"check": {"excludeColos": ["KJA", "WAW"]}});
    assert_eq!(put_bodies(&h), [want.clone(), want]);
    let (s, _) = h.post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA", "WAW"]})).await;
    assert_eq!(s, 200);
    h.fake.emit(CoreEvent::TunnelChanged { id: "t-chkaaa".parse().unwrap() });
    h.fake.emit(CoreEvent::Connected { core_version: VERSION.to_owned(), instance_id: "chk".to_owned() });
    wait_event_reason(&mut events, "connected").await;
    assert_eq!(count(&h, "PUT", "/tunnels"), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B65. Мутация: снять условие `owned` либо `is_warp` → красный.
#[tokio::test]
async fn foreign_tunnel_check_untouched() {
    let mut foreign = tunnel_json("t-chkccc", "Чужой WARP", "162.159.192.1:2408", None);
    let mut plain = tunnel_json("t-chkddd", "Свой, не WARP", "203.0.113.5:51820", Some("freevpn"));
    plain["peer"]["publicKey"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");
    for t in [&mut foreign, &mut plain] {
        t["check"]["settings"]["excludeColos"] = json!(["OVB"]);
    }
    let h = gw_module("fv-check-foreign", json!([foreign, plain])).await;
    let m = h.started().await;
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"excludeColos": ["KJA"]})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(count(&h, "PUT", "/tunnels"), 0);
    assert_eq!(m.stop().await, exit::OK);
}

// B65: модуль ведёт только `excludeColos`; период и способ — пользователя. Туннель прежней сборки
// правится при старте. Мутация: слать весь блок → красный.
#[tokio::test]
async fn converge_keeps_user_interval() {
    let mut tun = own_warp_tunnel("162.159.192.1:2408");
    tun["check"]["settings"] = json!({"enabled": true, "method": "http", "target": "http://a/",
        "intervalSec": 60, "failThreshold": 5, "excludeColos": []});
    let h = gw_module("fv-check-interval", json!([tun])).await;
    let m = h.started().await;
    assert_eq!(put_bodies(&h), [json!({"check": {"excludeColos": ["DME", "LED"]}})]);
    assert_eq!(m.stop().await, exit::OK);
}

// B69: каждая смена сервера — запись истории; правка маскировки у того же сервера — нет, и время
// постановки сервера она не меняет. Мутация: писать всегда → красный.
#[tokio::test]
async fn swap_history_is_written() {
    let h = gw_module("fv-history", json!([own_warp_tunnel("162.159.192.1:2408")])).await;
    install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
    let mut disk = disk_json(&h);
    disk["owned"] = json!([SWAP_ID]);
    disk["places"] = json!({SWAP_ID: {"colo": "HEL", "endpoint": "162.159.192.1:2408"}});
    std::fs::write(h.data(), disk.to_string()).unwrap();
    let m = h.started().await;
    let gw = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(gw["stage"], "done", "{gw}");
    let log = disk_json(&h)["swaps"][SWAP_ID].clone();
    let at = log["items"][0]["at"].as_u64().unwrap();
    assert!(at > 1_700_000_000, "{log}");
    let first = json!({"at": at, "auto": false, "oldEndpoint": "162.159.192.1:2408",
        "newEndpoint": "162.159.193.7:2408", "oldColo": "HEL", "colo": "FRA", "pingMs": 20});
    assert_eq!(log, json!({"total": 1, "items": [first]}));
    assert_eq!(disk_json(&h)["places"][SWAP_ID]["since"], at);

    // Перепишем время, чтобы увидеть, что вторая запись его не трогает.
    assert_eq!(m.stop().await, exit::OK);
    let mut disk = disk_json(&h);
    disk["places"][SWAP_ID]["since"] = json!(5);
    std::fs::write(h.data(), disk.to_string()).unwrap();
    let m = h.started().await;
    let mut same = swap_to("162.159.193.7:2408", "FRA");
    same["awg"] = json!({"jc": 5});
    let (s, v) = h.post("/api/m/freevpn/apply", &same).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(disk_json(&h)["swaps"][SWAP_ID]["total"], 1);
    assert_eq!(disk_json(&h)["places"][SWAP_ID]["since"], 5);

    let (s, v) = h.post("/api/m/freevpn/apply", &swap_to("162.159.192.9:2408", "ARN")).await;
    assert_eq!(s, 200, "{v}");
    let log = disk_json(&h)["swaps"][SWAP_ID].clone();
    assert_eq!((&log["total"], &log["items"][0]), (&json!(2), &first));
    assert_eq!((&log["items"][1]["oldColo"], &log["items"][1]["colo"]), (&json!("FRA"), &json!("ARN")));
    assert_eq!(log["items"][1].get("pingMs"), None);
    assert_eq!(m.stop().await, exit::OK);
}

// B69, B70: история и выключатель уходят вместе с туннелем — и по событию, и при сведении. Мутация:
// не чистить `swaps` либо `autoswapOff` → красный.
#[tokio::test]
async fn deleted_tunnel_drops_swaps_and_switch() {
    for by_event in [true, false] {
        let own = |id: &str| tunnel_json(id, "WARP HEL", "162.159.192.1:2408", Some("freevpn"));
        let list = if by_event { json!([own(SWAP_ID), own("t-keepaa")]) } else { json!([own("t-keepaa")]) };
        let h = gw_module(&format!("fv-drop-swaps-{by_event}"), list).await;
        let log = json!({"total": 7, "items": [{"at": 5, "auto": true, "cause": "no_link",
            "oldEndpoint": "a", "newEndpoint": "b", "verdict": "not_working"}]});
        let mut disk = disk_json(&h);
        disk["owned"] = json!([SWAP_ID, "t-keepaa"]);
        disk["swaps"] = json!({SWAP_ID: log.clone(), "t-keepaa": log.clone()});
        disk["autoswapOff"] = json!([SWAP_ID, "t-keepaa"]);
        std::fs::write(h.data(), disk.to_string()).unwrap();
        let mut events = h.hits("POST", "/events");
        let m = h.started().await;
        if by_event {
            assert_eq!(disk_json(&h)["swaps"][SWAP_ID], log);
            h.fake.emit(CoreEvent::TunnelDeleted { id: SWAP_ID.parse().unwrap() });
            wait_event_reason(&mut events, "tunnel_deleted").await;
        }
        let disk = disk_json(&h);
        assert_eq!(disk["swaps"], json!({"t-keepaa": log}), "{by_event}");
        assert_eq!(disk["autoswapOff"], json!(["t-keepaa"]), "{by_event}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// ── Автоподмена (B66–B69) ──

const OLD: &str = "162.159.192.1:2408";

/// Свой туннель, который лежит: три провала подряд, ответа нет.
fn down_tunnel(id: &str, endpoint: &str) -> Value {
    let mut t = own_warp_tunnel(endpoint);
    t["id"] = json!(id);
    set_check(&mut t, "down", Some("no_link"));
    t
}

/// Меняет туннель в ядре; событий не шлёт.
fn core_set(h: &H, id: &str, edit: impl FnOnce(&mut Value)) {
    let mut list = h.tunnels.lock().unwrap();
    let t = list.as_array_mut().unwrap().iter_mut().find(|t| t["id"] == id).expect("туннель ядра");
    edit(t);
    h.fake.rule("GET", "/tunnels", 200, list.clone());
}

fn check_event(h: &H, id: &str, state: CheckEvent) {
    h.fake.emit(CoreEvent::TunnelCheck { id: id.parse().unwrap(), state });
}

/// Туннель лёг: состояние и событие, как у ядра.
fn goes_down(h: &H, id: &str) {
    core_set(h, id, |t| set_check(t, "down", Some("no_link")));
    check_event(h, id, CheckEvent::Failed);
}

fn changed(h: &H, id: &str) {
    h.fake.emit(CoreEvent::TunnelChanged { id: id.parse().unwrap() });
}

/// Модуль с работающим туннелем: автоподмене пока нечего делать.
async fn auto_module(name: &str, answers: impl Fn(&str) -> bool + Send + Sync + 'static) -> H {
    let mut h = gw_module_with(name, json!([own_warp_tunnel(OLD)]), answers).await;
    h.waits.connect = WAIT_SHORT;
    h
}

/// Ждёт, пока в `/state` у туннеля не станет `phase`. Сообщения модуля — только повод перечитать: о
/// том, какая перемена за ними, они не говорят.
async fn phase_is(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>, id: &str, phase: &str) {
    while !autoswap_rows(h).await.iter().any(|r| r["tunnelId"] == id && r["phase"] == phase) {
        recv_timeout(events, phase).await;
    }
}

/// Ждёт итога первой смены.
async fn verdict_is(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>, verdict: &str) {
    while swap_items(h)[0].get("verdict").is_none() {
        recv_timeout(events, "итог").await;
    }
    assert_eq!(swap_items(h)[0]["verdict"], verdict);
}

/// Ждёт конца начатой автоподмены вместе с записью её исхода; отдаёт строку туннеля из `autoswap`.
async fn auto_end(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>) -> Value {
    wait_event_reason(events, "get_warp_started").await;
    phase_is(h, events, SWAP_ID, "idle").await;
    auto_row(h, SWAP_ID).await
}

async fn auto_row(h: &H, id: &str) -> Value {
    let rows = autoswap_rows(h).await;
    rows.into_iter().find(|r| r["tunnelId"] == id).unwrap_or_else(|| panic!("нет строки {id}"))
}

/// Ждёт, пока операция поставит первую находку и начнёт ждать связи. Записи в файле мало: она появляется,
/// когда `PUT` модуля ещё не закончен и он отвечает `409`.
async fn first_hit_placed(h: &H, events: &mut mpsc::UnboundedReceiver<Recorded>) {
    let placed = || {
        let all = h.fake.requests();
        let put = all.iter().position(|r| r.method == "PUT");
        put.is_some_and(|n| all[n..].iter().any(|r| r.body["reason"] == "get_warp_stage"))
    };
    while !placed() {
        recv_timeout(events, "первая находка поставлена").await;
    }
}

/// Последняя операция поставила сервер: отказа за ней не записано.
fn assert_swapped(row: &Value) {
    assert_eq!((row.get("lastAttempt"), row["total"] != 0), (None, true), "{row}");
}

/// Сколько операций поиска началось с прошлого вызова.
fn searches(events: &mut mpsc::UnboundedReceiver<Recorded>) -> usize {
    let mut n = 0;
    while let Ok(ev) = events.try_recv() {
        n += usize::from(ev.body["reason"] == "get_warp_started");
    }
    n
}

/// Ждёт, пока исполнитель разберёт всё, что прислали до вызова. Сигналы он берёт по одному и на
/// каждый `tunnel.check` читает туннели один раз; `reads` заведён до первого из `sent` событий.
async fn settled(h: &H, reads: &mut mpsc::UnboundedReceiver<Recorded>, sent: usize) {
    check_event(h, "t-barrie", CheckEvent::Failed);
    for _ in 0..=sent {
        recv_timeout(reads, "GET /tunnels исполнителя").await;
    }
}

fn swap_items(h: &H) -> Vec<Value> {
    disk_json(h)["swaps"][SWAP_ID]["items"].as_array().cloned().unwrap_or_default()
}

/// Подменный помощник, который отвечает `line`, когда откроют FIFO; отдаёт журнал и FIFO.
fn install_gated_scout(h: &H, line: &Value) -> (PathBuf, PathBuf) {
    let (log, gate) = (h.d.join("scout-stdin.jsonl"), h.d.join("scout-go"));
    assert!(Command::new("mkfifo").arg(&gate).status().unwrap().success());
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\nbody=$(cat)\nprintf '%s\\n' \"$body\" >> '{}'\nread -r _ < '{}'\nprintf '%s\\n' '{line}'\n",
        log.display(),
        gate.display(),
    ));
    (log, gate)
}

/// Открытие FIFO на запись ждёт читателя — помощника; он отвечает, когда файл закрыт. Свой поток:
/// `spawn_blocking` держал бы упавший тест, пока читатель не придёт.
async fn open_gate(gate: &Path) -> std::fs::File {
    let gate = gate.to_owned();
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || tx.send(std::fs::File::options().write(true).open(&gate)));
    tokio::time::timeout(TEST_WAIT_TIMEOUT, rx).await.expect("помощник не ждёт").unwrap().unwrap()
}

// B66, B67, B69: туннель лёг — модуль сам ищет сервер и ставит его одной записью; итога в истории
// ещё нет. `recovered` поиска не начинает. Мутация: начинать и по `recovered` / `Works` сразу после
// `PUT` → красный.
#[tokio::test]
async fn failed_event_swaps_server() {
    let h = auto_module("fv-auto-swap", |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let mut reads = h.hits("GET", "/tunnels");
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    check_event(&h, SWAP_ID, CheckEvent::Recovered);
    settled(&h, &mut reads, 1).await;
    assert_eq!(searches(&mut events), 0, "лежит, но серии провалов не было");

    check_event(&h, SWAP_ID, CheckEvent::Failed);
    assert_swapped(&auto_end(&h, &mut events).await);
    let runs = scout_runs(&log);
    assert_eq!(runs.len(), 1);
    assert_eq!((&runs[0]["max_candidates"], &runs[0]["exclude_endpoints"]), (&json!(400), &json!([OLD])));
    let puts = put_bodies(&h);
    assert_eq!(puts.len(), 1);
    assert_eq!(puts[0]["peer"]["endpoint"], THREE[0]);
    assert_eq!(puts[0]["name"], Value::Null, "имя не меняется");
    let items = swap_items(&h);
    let at = items[0]["at"].clone();
    assert_eq!(
        items,
        [json!({"at": at, "auto": true, "cause": "no_link", "oldEndpoint": OLD, "newEndpoint": THREE[0],
                "colo": "FRA", "pingMs": 20})]
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B67: провал — только пока туннель лежит: старое `failed` приходит и после ответа на `PUT`, а при
// лежащем WAN проверка на паузе. Итога такое событие тоже не ставит. Мутация: верить событию → красный.
#[tokio::test]
async fn wan_pause_does_not_swap() {
    let h = auto_module("fv-auto-paused", |_| true).await;
    edit_disk(&h, |d| {
        let placed = json!({"at": 1, "auto": true, "oldEndpoint": THREE[0], "newEndpoint": OLD});
        d["swaps"] = json!({SWAP_ID: {"total": 1, "items": [placed]}});
    });
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    core_set(&h, SWAP_ID, |t| set_check(t, "paused", None));
    let m = h.started().await;
    let (mut reads, mut events) = (h.hits("GET", "/tunnels"), h.hits("POST", "/events"));
    for state in ["paused", "waiting", "failing", "ok", "off"] {
        core_set(&h, SWAP_ID, |t| set_check(t, state, None));
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        settled(&h, &mut reads, 1).await;
    }
    assert_eq!(searches(&mut events), 0);
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(swap_items(&h)[0]["verdict"], "works", "провала не было");
    assert_eq!(m.stop().await, exit::OK);
}

// B69: сервер заработал — говорит проверка туннеля. Мутация: не писать итог → красный.
#[tokio::test]
async fn verdict_works_on_recovered() {
    for by_event in [true, false] {
        let h = auto_module(&format!("fv-auto-works-{by_event}"), |_| true).await;
        install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
        assert_eq!(swap_items(&h)[0].get("verdict"), None);
        if by_event {
            // Событие главнее: к чтению туннель успел снова провалить пробу.
            core_set(&h, SWAP_ID, |t| set_check(t, "failing", Some("no_link")));
            check_event(&h, SWAP_ID, CheckEvent::Recovered);
        } else {
            core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
            changed(&h, SWAP_ID);
        }
        verdict_is(&h, &mut events, "works").await;
        assert_eq!(put_bodies(&h).len(), 1);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B66, B69: поставленный сервер не заработал — итог в истории, и сразу следующий поиск, мимо обоих
// прежних серверов. Мутация: не помнить поставленные / ждать `recovered` → красный.
#[tokio::test]
async fn verdict_not_working_on_failed() {
    let h = auto_module("fv-auto-bad", |_| true).await;
    let log = install_scout_runs(
        &h,
        &[vec![scout_hit(THREE[0], 20, "FRA", "DE")], vec![scout_hit(THREE[1], 21, "ARN", "SE")]],
    );
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    for _ in 0..2 {
        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
    }
    let items = swap_items(&h);
    assert_eq!((&items[0]["newEndpoint"], &items[0]["verdict"]), (&json!(THREE[0]), &json!("not_working")));
    assert_eq!((&items[1]["newEndpoint"], items[1].get("verdict")), (&json!(THREE[1]), None));
    assert_eq!(scout_runs(&log)[1]["exclude_endpoints"], json!([THREE[0]]));
    // Третий поиск не берёт и первого, хотя у туннеля стоит уже второй.
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!(scout_runs(&log)[2]["exclude_endpoints"], json!(THREE[..2]));
    assert_eq!(m.stop().await, exit::OK);
}

// B66, B67: ничего не нашлось — туннель и файл данных прежние; дальше полный поиск, потом редкие.
// Мутация: `PUT` без находки / запись файла / другой размер → красный.
#[tokio::test]
async fn empty_search_keeps_server() {
    let h = auto_module("fv-auto-empty", |_| true).await;
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let before = std::fs::metadata(h.data()).unwrap().modified().unwrap();
    let mut events = h.hits("POST", "/events");
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    let mut first_runs = Vec::new();
    for n in 1..=8 {
        let ran = scout_runs_or_none(&log);
        let mut reads = h.hits("GET", "/tunnels");
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        if [1, 2, 8].contains(&n) {
            let row = auto_end(&h, &mut events).await;
            assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.no_working_attempt", "{row}");
        } else {
            settled(&h, &mut reads, 1).await;
        }
        let runs = scout_runs(&log);
        if runs.len() > ran {
            first_runs.push((n, runs[ran]["max_candidates"].as_u64().unwrap(), runs.len() - ran > 1));
        }
    }
    assert_eq!(first_runs, [(1, 400, true), (2, 1500, true), (8, 150, false)]);
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(std::fs::metadata(h.data()).unwrap().modified().unwrap(), before);
    assert_eq!(m.stop().await, exit::OK);
}

fn scout_runs_or_none(log: &Path) -> usize {
    if log.exists() { scout_runs(log).len() } else { 0 }
}

// B67: серии провалов во время поиска не считаются. Поиск пуст: поставленный сервер снял бы
// очередь сам. Мутация: ставить активного в очередь → красный.
#[tokio::test]
async fn failed_during_search_is_dropped() {
    let h = auto_module("fv-auto-drop", |_| true).await;
    let (_, gate) = install_gated_scout(&h, &scout_reject(THREE[0], "tg", 20, "DME"));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    let mut reads = h.hits("GET", "/tunnels");
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    settled(&h, &mut reads, 1).await;
    let open = open_gate(&gate).await;
    // Следующие запуски помощника (подбор маскировки) не ждут.
    std::fs::remove_file(&gate).unwrap();
    std::fs::write(&gate, "\n").unwrap();
    drop(open);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    // Чтение, которым исполнитель кончает операцию, могло уже пройти: ждём чтений от своих событий.
    let mut reads = h.hits("GET", "/tunnels");
    check_event(&h, "t-barrie", CheckEvent::Failed);
    settled(&h, &mut reads, 1).await;
    let started = h.fake.requests().iter().filter(|r| r.body["reason"] == "get_warp_started").count();
    assert_eq!((started, put_bodies(&h).len()), (1, 0));
    assert_eq!(m.stop().await, exit::OK);
}

/// Поиск завис; `act` делает его ненужным — операция отменяется, процесс поиска снят, туннель не
/// тронут.
async fn cancelled_by(name: &str, act: impl FnOnce(&H)) {
    let h = auto_module(name, |_| true).await;
    let pid = h.d.join("scout-pid");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ncat >/dev/null\necho $$ > '{0}.tmp'\nmv '{0}.tmp' '{0}'\nexec sleep 30\n",
        pid.display()
    ));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    act(&h);
    wait_event_reason(&mut events, "get_warp_finished").await;
    if let Ok(pid) = std::fs::read_to_string(&pid) {
        assert!(!Path::new("/proc").join(pid.trim()).exists(), "{name}: процесс поиска жив");
    }
    assert_eq!(written_endpoints(&h), pairs("PUT", &[]), "{name}");
    assert_eq!(m.stop().await, exit::OK);
}

// B67. Мутация: не слушать `tunnel.changed` → красный.
#[tokio::test]
async fn disable_cancels_swap() {
    cancelled_by("fv-auto-disable", |h| {
        core_set(h, SWAP_ID, |t| {
            t["enabled"] = json!(false);
            set_check(t, "down", Some("no_link"));
        });
        changed(h, SWAP_ID);
    })
    .await;
}

// B67: туннель ожил сам, пока шёл поиск. Мутация: следить только за включённостью → красный.
#[tokio::test]
async fn recovery_cancels_swap() {
    cancelled_by("fv-auto-alive", |h| {
        core_set(h, SWAP_ID, |t| set_check(t, "ok", None));
        check_event(h, SWAP_ID, CheckEvent::Recovered);
    })
    .await;
}

// B67. Мутация: не слушать `tunnel.deleted` → красный.
#[tokio::test]
async fn delete_mid_swap() {
    cancelled_by("fv-auto-deleted", |h| {
        h.tunnels.lock().unwrap().as_array_mut().unwrap().clear();
        h.fake.rule("GET", "/tunnels", 200, json!([]));
        h.fake.emit(CoreEvent::TunnelDeleted { id: SWAP_ID.parse().unwrap() });
    })
    .await;
}

/// Человек вписал туннелю другой сервер в карточке: `PUT` модуля для этого не нужен.
fn user_server(h: &H, state: &str) {
    core_set(h, SWAP_ID, |t| {
        t["peer"]["endpoint"] = json!(USER);
        t["endpoint"] = json!(USER);
        // `down` — это три провала подряд: последняя проба неудачная.
        set_check(t, state, (state == "down").then_some("no_link"));
    });
}

const USER: &str = "162.159.192.77:2408";

// B67: сервер во время поиска сменил человек — это новое решение, что бы проверка о нём ни говорила.
// Мутация: другой адрес считать своим → красный.
#[tokio::test]
async fn user_server_cancels_search() {
    for state in ["waiting", "ok", "down"] {
        cancelled_by(&format!("fv-auto-user-{state}"), |h| {
            user_server(h, state);
            changed(h, SWAP_ID);
        })
        .await;
    }
}

// B67: события о чужой смене ещё нет, а запись уже собирается: адрес сверяется с тем, с которым операция
// началась. Мутация: не сверять → красный.
#[tokio::test]
async fn user_server_is_not_overwritten() {
    let h = auto_module("fv-auto-user-put", |_| true).await;
    let (log, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    user_server(&h, "down");
    drop(open_gate(&gate).await);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    // Обрыв и итог забывает следующее чтение, уже после конца операции.
    let kept = |row: &Value| row.get("nextIn").or(row.get("lastAttempt")).is_some();
    while kept(&auto_row(&h, SWAP_ID).await) {
        recv_timeout(&mut events, "обрыв забыт").await;
    }
    // Лёг и новый сервер — это другой обрыв: счёт с начала.
    std::fs::remove_file(&log).unwrap();
    let log = install_scout_lines(&h, &[scout_done(400)]);
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    auto_end(&h, &mut events).await;
    let first = &scout_runs(&log)[0];
    assert_eq!((&first["max_candidates"], &first["exclude_endpoints"]), (&json!(400), &json!([USER])));
    assert_eq!(m.stop().await, exit::OK);
}

// B67, B69: сервер автоподмены человек сменил раньше, чем проверка о нём сказала. Запись закрыта без итога
// и ждать нечего: на `tunnel.changed` исполнитель туннели больше не читает. Новый сервер лёг — счёт с начала.
// Мутация: не закрывать / считать новый сервер незаработавшей заменой → красный.
#[tokio::test]
async fn user_server_closes_episode() {
    let h = auto_module("fv-auto-user-close", |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    assert_swapped(&auto_end(&h, &mut events).await);
    user_server(&h, "waiting");
    changed(&h, SWAP_ID);
    while swap_items(&h)[0].get("closed").is_none() {
        recv_timeout(&mut events, "запись закрыта").await;
    }
    assert_eq!(swap_items(&h)[0].get("verdict"), None);
    assert_eq!(auto_row(&h, SWAP_ID).await.get("nextIn"), None);
    assert_eq!(m.stop().await, exit::OK);

    // После перезапуска: сведение и исполнитель прочли туннели по разу, и больше ничего не происходит.
    let mut reads = h.hits("GET", "/tunnels");
    let m = h.started().await;
    for _ in 0..2 {
        recv_timeout(&mut reads, "GET /tunnels старта").await;
    }
    while events.try_recv().is_ok() {}
    let before = h.fake.requests().len();
    changed(&h, SWAP_ID);
    wait_event_reason(&mut events, "tunnel_changed").await;
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_started").await;
    let seen = h.fake.requests().split_off(before);
    let started = seen.iter().position(|r| r.body["reason"] == "get_warp_started").unwrap();
    // Сведение по `tunnel.changed` и исполнитель по `failed`.
    assert_eq!(seen[..started].iter().filter(|r| r.method == "GET").count(), 2);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    let last = scout_runs(&log).pop().unwrap();
    assert_eq!((&last["max_candidates"], &last["exclude_endpoints"]), (&json!(400), &json!([USER])));
    assert_eq!(swap_items(&h)[0].get("verdict"), None);
    assert_eq!(m.stop().await, exit::OK);
}

// B41, B67, B69: ядро не сказало ни об исходе `PUT`, ни о туннеле. Смена — в истории, сервер второй раз не
// берётся, а применилась ли она, говорит следующее чтение: да — итог ставит проверка и город известен, нет —
// запись закрыта. Мутация: записи нет / сервер не запомнен → красный.
#[tokio::test]
async fn unknown_put_is_remembered() {
    for applied in [true, false] {
        let h = auto_module(&format!("fv-auto-unknown-{applied}"), |_| true).await;
        let [first, next] = [0, 1].map(|n| vec![scout_hit(THREE[n], 20, "FRA", "DE")]);
        // Первый сервер найден подбором: уходит и новая маскировка.
        let log = install_scout_runs(&h, &[vec![scout_done(400)], first, next]);
        let err = json!({"code": "internal", "message": "сбой"});
        h.fake.rule("PUT", "/tunnels/", 502, err.clone());
        let (fake, once) = (h.fake.clone(), AtomicBool::new(false));
        h.fake.on("PUT", "/tunnels/", move |_| {
            if !once.swap(true, Ordering::SeqCst) {
                fake.rule("GET", "/tunnels", 500, err.clone());
            }
        });
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        let known = |h: &H| [disk_json(h)["places"].clone(), disk_json(h)["masks"].clone()];
        let before = known(&h);
        goes_down(&h, SWAP_ID);
        wait_event_reason(&mut events, "get_warp_finished").await;
        phase_is(&h, &mut events, SWAP_ID, "idle").await;
        let item = swap_items(&h).remove(0);
        assert_eq!((&item["newEndpoint"], item.get("verdict")), (&json!(THREE[0]), None), "{item}");
        assert_eq!(item["unsure"], true);
        assert_eq!(auto_row(&h, SWAP_ID).await["swaps"][0].get("unsure"), None, "страницу не касается");
        assert_eq!(known(&h), before, "встал ли новый сервер, неизвестно");
        h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
        core_set(&h, SWAP_ID, |t| {
            if !applied {
                t["peer"]["endpoint"] = json!(OLD);
            }
            set_check(t, "down", Some("no_link"));
        });
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        auto_end(&h, &mut events).await;
        let item = swap_items(&h).remove(0);
        let last = scout_runs(&log).pop().unwrap();
        assert_eq!((item.get("unsure"), item.get("closed")), (None, None), "{item}");
        if applied {
            assert_eq!(item["verdict"], "not_working");
            assert_eq!(swap_items(&h)[1]["oldColo"], "FRA");
            assert_eq!(last["exclude_endpoints"], json!([THREE[0]]));
        } else {
            assert_eq!((&item["oldEndpoint"], &item["newEndpoint"]), (&json!(OLD), &json!(THREE[1])));
            assert_eq!((swap_items(&h).len(), &disk_json(&h)["swaps"][SWAP_ID]["total"]), (1, &json!(1)));
            assert_eq!(last["exclude_endpoints"], json!([THREE[0], OLD]));
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B69: первый сервер операции молчит, исход второго `PUT` неизвестен; второй не встал, а первый ожил — его
// запись цела и получила итог. Встал второй — смена одна, как и без сбоя. Мутация: сразу слить записи / не
// снимать неприменённую → красный.
#[tokio::test]
async fn unknown_second_put_keeps_the_first() {
    for applied in [true, false] {
        let h = auto_module(&format!("fv-auto-unknown2-{applied}"), |_| false).await;
        let hits = [0, 1].map(|n| scout_hit(THREE[n], 20, "FRA", "DE"));
        install_scout_lines(&h, &hits);
        let (fake, puts) = (h.fake.clone(), AtomicUsize::new(0));
        h.fake.on("PUT", "/tunnels/", move |_| {
            if puts.fetch_add(1, Ordering::SeqCst) == 1 {
                let err = json!({"code": "internal", "message": "сбой"});
                fake.rule("PUT", "/tunnels/", 502, err.clone());
                fake.rule("GET", "/tunnels", 500, err);
            }
        });
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
        assert_eq!(swap_items(&h).len(), 2);
        let stays = THREE[usize::from(applied)];
        core_set(&h, SWAP_ID, |t| {
            t["peer"]["endpoint"] = json!(stays);
            set_check(t, "ok", None);
        });
        check_event(&h, SWAP_ID, CheckEvent::Recovered);
        while swap_items(&h).len() != 1 {
            recv_timeout(&mut events, "записи сведены").await;
        }
        let item = swap_items(&h).remove(0);
        assert_eq!(
            (&item["oldEndpoint"], &item["newEndpoint"], &item["verdict"]),
            (&json!(OLD), &json!(stays), &json!("works")),
            "{item}"
        );
        assert_eq!((item.get("unsure"), item.get("closed")), (None, None), "{item}");
        assert_eq!(disk_json(&h)["swaps"][SWAP_ID]["total"], 1);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67, B69: ядро отвергло сервер либо ответило сбоем, а перечитывание показало прежний: смены не было —
// ни записи, ни «уже пробовали». Мутация: не снимать отвергнутый адрес / писать и такую → красный.
#[tokio::test]
async fn refused_put_leaves_no_trace() {
    for status in [400, 502] {
        let h = auto_module(&format!("fv-auto-put-{status}"), |_| true).await;
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        h.fake.rule("PUT", "/tunnels/", status, json!({"code": "invalid", "message": "нет"}));
        let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        for _ in 0..2 {
            goes_down(&h, SWAP_ID);
            let row = auto_end(&h, &mut events).await;
            assert_eq!((&row["lastAttempt"]["result"], &row["total"]), (&json!("failed"), &json!(0)), "{row}");
        }
        assert_eq!(disk_json(&h).get("swaps"), None);
        assert_eq!(scout_runs(&log)[1]["exclude_endpoints"], json!([OLD]));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B66, B67: операцию отменили при `PUT` в пути, и чтение туннелей началось до ответа ядра, а кончилось
// после: прежний адрес в нём — ещё не «сервер сменил человек». Счёт обрыва цел. Мутация: смотреть, идёт
// ли запись, уже после чтения → красный.
#[tokio::test]
async fn stale_read_keeps_the_episode() {
    let mut h = auto_module("fv-auto-stale-read", |_| false).await;
    *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let old = h.tunnels.lock().unwrap().clone();
    core.hold("PUT /tunnels");
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    recv_timeout(&mut core.held, "PUT /tunnels").await;
    core.hold("GET /tunnels");
    assert_eq!(h.post("/api/m/freevpn/get-warp/start", &json!({})).await.0, 409);
    recv_timeout(&mut core.held, "GET /tunnels исполнителя").await;
    core.hold("-");
    core.release.notify_one();
    wait_event_reason(&mut events, "apply_swap").await;
    // Запись кончилась: занятость сняла её же фоновая задача, уже после сообщения.
    wait_event_reason(&mut events, "get_warp_finished").await;
    autoswap_rows(&h).await;
    let mut reads = h.hits("GET", "/tunnels");
    h.fake.rule("GET", "/tunnels", 200, old);
    core.release.notify_one();
    recv_timeout(&mut reads, "чтение кончилось").await;

    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    auto_end(&h, &mut events).await;
    let last = scout_runs(&log).pop().unwrap();
    assert_eq!(
        (&last["max_candidates"], &last["exclude_endpoints"]),
        (&json!(1500), &json!([THREE[0]])),
        "{last}"
    );
    assert_eq!(m.stop().await, exit::OK);
}

/// Сервер работает, но переехал в пропускаемый город.
fn moves_to_skipped_city(h: &H) {
    core_set(h, SWAP_ID, |t| set_check(t, "down", Some("skipped_place")));
    check_event(h, SWAP_ID, CheckEvent::Failed);
}

// B69: куда сервер переехал, говорит проверка на момент повода — и только при этом поводе. Первая находка
// молчит: запись одна, город в ней тот же. Мутация: не писать / писать при любой причине → красный.
#[tokio::test]
async fn moved_swap_names_the_new_city() {
    for (cause, moved_to) in [("skipped_place", Some("DME")), ("not_warp", None)] {
        let h = auto_module(&format!("fv-auto-city-{cause}"), |ep| ep == THREE[1]).await;
        install_scout_lines(&h, &[0, 1].map(|n| scout_hit(THREE[n], 20, "FRA", "DE")));
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        core_set(&h, SWAP_ID, |t| {
            set_check(t, "down", Some(cause));
            t["check"]["last"]["colo"] = json!("DME");
        });
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        assert_swapped(&auto_end(&h, &mut events).await);
        let row = auto_row(&h, SWAP_ID).await;
        let swap = &row["swaps"][0];
        assert_eq!((&swap["newEndpoint"], &swap["cause"]), (&json!(THREE[1]), &json!(cause)));
        assert_eq!(swap.get("movedTo"), moved_to.map(|c| json!(c)).as_ref(), "{swap}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

/// Модуль, чей сервер `OLD` поставлен в Хельсинки; маскировку подбор меняет.
async fn moved_module(name: &str) -> (H, PathBuf) {
    let h = auto_module(name, |ep| ep == OLD).await;
    core_set(&h, SWAP_ID, |t| t["interface"]["awg"]["jc"] = json!(3));
    edit_disk(&h, |d| {
        d["owned"] = json!([SWAP_ID]);
        d["places"][SWAP_ID] = json!({"colo": "HEL", "endpoint": OLD, "since": 5});
        d["masks"] = json!({SWAP_ID: "отпечаток"});
        d["swaps"] = json!({SWAP_ID: {"total": 9, "items": []}});
    });
    let log = install_scout_runs(&h, &[vec![scout_done(400)], three_hits()]);
    (h, log)
}

/// Туннель и всё, что модуль о нём помнит, — как до операции.
fn assert_moved_back(h: &H, disk: &Value) {
    assert_eq!(disk_json(h), *disk);
    let t = h.tunnels.lock().unwrap()[0].clone();
    assert_eq!((&t["peer"]["endpoint"], &t["interface"]["awg"]["jc"]), (&json!(OLD), &json!(3)));
    assert_eq!(t["check"]["settings"]["excludeColos"], json!(["DME", "LED"]));
}

// B67: сервер «переехал», но работает, а найденные туннелю не ответили — прежний возвращается вместе со своей
// маскировкой и местом. Смены не было: ни в истории, ни в счёте незаработавших; поиск считается пустым.
// Мутация: не возвращать / оставить подобранную маскировку / запись или место новые → красный.
#[tokio::test]
async fn moved_server_returns_if_none_answers() {
    let (h, log) = moved_module("fv-auto-moved").await;
    let m = h.started().await;
    let disk = disk_json(&h);
    let mut events = h.hits("POST", "/events");
    moves_to_skipped_city(&h);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], THREE[1], THREE[2], OLD]));
    assert_ne!(put_bodies(&h)[0]["interface"]["awg"]["jc"], 3);
    assert_moved_back(&h, &disk);
    assert_eq!(
        (&row["lastAttempt"]["result"], &row["nextIn"], &row["since"]),
        (&json!("empty"), &json!(1), &json!(5)),
        "{row}"
    );
    install_scout_lines(&h, &[scout_done(400)]);
    let ran = scout_runs(&log).len();
    moves_to_skipped_city(&h);
    auto_end(&h, &mut events).await;
    let next = scout_runs(&log)[ran].clone();
    let shut: Vec<&str> = THREE.into_iter().chain([OLD]).collect();
    assert_eq!((&next["max_candidates"], &next["exclude_endpoints"]), (&json!(1500), &json!(shut)));
    assert_eq!(m.stop().await, exit::OK);
}

// B67, B69: возврат прежнего сервера кончился сбоем ядра. Туннель на прежнем — всё как до операции; нет —
// смена остаётся в истории. Мутация: не перечитывать / отменять смену, не сверив адрес → красный.
#[tokio::test]
async fn lost_answer_to_the_return() {
    for applied in [true, false] {
        let (h, _) = moved_module(&format!("fv-auto-moved-lost-{applied}")).await;
        let (fake, mode) = (h.fake.clone(), h.core_mode.clone());
        h.fake.on("PUT", "/tunnels/", move |r| {
            if r.body["peer"]["endpoint"] == OLD {
                fake.rule("PUT", "/tunnels/", 502, json!({"code": "internal", "message": "сбой"}));
            } else if r.body["peer"]["endpoint"] == THREE[2] && !applied {
                *mode.lock().unwrap() = CoreMode::Refuses;
            }
        });
        let m = h.started().await;
        let disk = disk_json(&h);
        let mut events = h.hits("POST", "/events");
        moves_to_skipped_city(&h);
        auto_end(&h, &mut events).await;
        assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], THREE[1], THREE[2], OLD]));
        if applied {
            assert_moved_back(&h, &disk);
        } else {
            let now = disk_json(&h);
            assert_eq!(now["places"][SWAP_ID]["endpoint"], THREE[2]);
            assert_eq!((&now["swaps"][SWAP_ID]["total"], swap_items(&h).len()), (&json!(10), 1));
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: автоподмену выключили, пока туннель стоял на молчащей находке: чинить его больше некому. Мутация:
// возвращать прежний только после неудачи → красный.
#[tokio::test]
async fn switch_off_returns_moved_server() {
    let (mut h, _) = moved_module("fv-auto-moved-off").await;
    h.waits.connect = WAIT_FOREVER;
    let m = h.started().await;
    let mut disk = disk_json(&h);
    disk["autoswapOff"] = json!([SWAP_ID]);
    let mut events = h.hits("POST", "/events");
    let mut puts = h.hits("PUT", "/tunnels");
    moves_to_skipped_city(&h);
    recv_timeout(&mut puts, "первая находка").await;
    first_hit_placed(&h, &mut events).await;
    assert_eq!(switch(&h, SWAP_ID, false).await.0, 200);
    recv_timeout(&mut puts, "возврат").await;
    while disk_json(&h) != disk {
        recv_timeout(&mut events, "возврат записан").await;
    }
    assert_moved_back(&h, &disk);
    assert_eq!(m.stop().await, exit::OK);
}

/// Операция записала первую находку вместо переехавшего сервера и ждёт, что туннель ответит; `act` её прерывает.
/// Возвращает все `PUT` модуля.
async fn moved_then(name: &str, act: impl AsyncFnOnce(&H)) -> Vec<(String, String)> {
    let (mut h, _) = moved_module(name).await;
    h.waits.connect = WAIT_FOREVER;
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    moves_to_skipped_city(&h);
    first_hit_placed(&h, &mut events).await;
    act(&h).await;
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    assert_eq!(m.stop().await, exit::OK);
    written_endpoints(&h)
}

// B67: сервер, вписанный человеком, прежним не заменяется, даже если автоподмену тут же выключили.
// Мутация: возвращать, не сверяя адрес → красный.
#[tokio::test]
async fn return_leaves_user_choice() {
    let puts = moved_then("fv-auto-moved-user", async |h| {
        user_server(h, "down");
        assert_eq!(switch(h, SWAP_ID, false).await.0, 200);
    })
    .await;
    assert_eq!(puts, pairs("PUT", &THREE[..1]));
}

// B67: туннель выключили, пока он стоял на находке: возвращать связь некому. Мутация: не смотреть
// `enabled` → красный.
#[tokio::test]
async fn return_leaves_disabled_tunnel() {
    let puts = moved_then("fv-auto-moved-disabled", async |h| {
        core_set(h, SWAP_ID, |t| t["enabled"] = json!(false));
        assert_eq!(switch(h, SWAP_ID, false).await.0, 200);
    })
    .await;
    assert_eq!(puts, pairs("PUT", &THREE[..1]));
}

// B67: автоподмену выключили, пока ядро пишет следующую находку: вторая запись поверх неё не уходит.
// Мутация: не смотреть, идёт ли `PUT` → красный.
#[tokio::test]
async fn switch_off_does_not_race_the_put() {
    let (mut h, _) = moved_module("fv-auto-moved-race").await;
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core.hold("PUT /tunnels");
    moves_to_skipped_city(&h);
    recv_timeout(&mut core.held, "первый PUT").await;
    core.release.notify_one();
    recv_timeout(&mut core.held, "второй PUT").await;
    core.hold("-");
    assert_eq!(switch(&h, SWAP_ID, false).await.0, 200);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    // Время на лишнюю запись: ей хватило бы двух запросов к ядру.
    for _ in 0..20 {
        autoswap_rows(&h).await;
    }
    core.release.notify_one();
    while swap_items(&h)[0]["newEndpoint"] != THREE[1] {
        recv_timeout(&mut events, "вторая запись").await;
    }
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(written_endpoints(&h), pairs("PUT", &THREE[..2]));
}

// B67, B68: маскировку туннеля человек поправил, пока операция ждала ответа находки. Ни следующая находка,
// ни возврат прежнего сервера её не затирают. Мутация: слать подобранную / возвращать прежнюю → красный.
#[tokio::test]
async fn user_masking_survives_the_operation() {
    for (at, edited) in [(0, "первой"), (2, "последней")] {
        let (h, _) = moved_module(&format!("fv-auto-user-mask-{at}")).await;
        let (fake, list) = (h.fake.clone(), h.tunnels.clone());
        h.fake.on("PUT", "/tunnels/", move |r| {
            if r.body["peer"]["endpoint"] == THREE[at] {
                let mut list = list.lock().unwrap();
                list[0]["interface"]["awg"]["jc"] = json!(77);
                fake.rule("GET", "/tunnels", 200, list.clone());
            }
        });
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        moves_to_skipped_city(&h);
        auto_end(&h, &mut events).await;
        assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], THREE[1], THREE[2], OLD]));
        for (n, body) in put_bodies(&h).iter().enumerate() {
            assert_eq!(body["interface"].is_object(), n <= at, "поправил на {edited}: {n}");
        }
        assert_eq!(h.tunnels.lock().unwrap()[0]["interface"]["awg"]["jc"], 77);
        assert_eq!(disk_json(&h).get("masks"), None, "маскировка больше не от модуля");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: поиск занял пользователь, автоподмена включена: туннель починит следующая серия провалов.
// Мутация: возвращать прежний после любой отмены → красный.
#[tokio::test]
async fn user_takes_moved_tunnel() {
    let puts = moved_then("fv-auto-moved-taken", async |h| {
        let (s, v) = h.post("/api/m/freevpn/get-warp/start", &json!({"targetId": SWAP_ID})).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(h.post("/api/m/freevpn/get-warp/stop", &json!({})).await.0, 200);
    })
    .await;
    assert!(!puts.contains(&("PUT".to_owned(), OLD.to_owned())), "{puts:?}");
}

// B67: сервер найден, но к записи туннель уже ожил — событие об этом ещё в пути. Мутация: писать без
// проверки → красный.
#[tokio::test]
async fn recovered_by_core_cancels_before_put() {
    let h = auto_module("fv-auto-late-ok", |_| true).await;
    let (_, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    drop(open_gate(&gate).await);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    assert_eq!(auto_row(&h, SWAP_ID).await["lastAttempt"]["result"], "cancelled");
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B52, B66, B69: ни один из трёх серверов не ответил — в истории одна смена, поиск считается пустым, и
// следующий не берёт ни одного из них. Мутация: запись на каждый сервер / причина потеряна → красный.
#[tokio::test]
async fn silent_servers_are_one_swap() {
    let h = auto_module("fv-auto-silent", |_| false).await;
    let log = install_scout_lines(&h, &three_hits());
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    logged("");
    goes_down(&h, SWAP_ID);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(logged("W "), 1, "одна строка на операцию, а не на сервер");
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.not_connected", "{row}");
    assert_eq!(written_endpoints(&h), pairs("PUT", &THREE));
    let items = swap_items(&h);
    assert_eq!(items.len(), 1);
    assert_eq!(
        (&items[0]["oldEndpoint"], &items[0]["newEndpoint"], &items[0]["cause"], items[0].get("verdict")),
        (&json!(OLD), &json!(THREE[2]), &json!("no_link"), None)
    );
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!(logged("W "), 0, "причина та же");
    assert_eq!(swap_items(&h)[0]["verdict"], "not_working");
    let second = &scout_runs(&log)[1];
    assert_eq!((&second["max_candidates"], &second["exclude_endpoints"]), (&json!(1500), &json!(THREE)));
    assert_eq!(m.stop().await, exit::OK);
}

// B67: пользователь занимает поиск сразу — автоподмена уступает. Сервер, поставленный им, начинает счёт
// заново. Мутация: `409` пользователю / не забывать обрыв → красный.
#[tokio::test]
async fn user_start_preempts_auto() {
    let h = auto_module("fv-auto-yield", |_| true).await;
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;

    for (path, body) in [
        ("get-warp/start", json!({"targetId": SWAP_ID})),
        ("scan/start", json!({})),
        ("find-junk/start", json!({"i1Profile": "none"})),
        ("account/address", json!({"address": "172.16.0.9"})),
        ("apply", swap_to("162.159.192.9:2408", "ARN")),
    ] {
        h.install_fake_warpscout("#!/bin/sh\ncat >/dev/null\nexec sleep 30\n");
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        wait_event_reason(&mut events, "get_warp_stage").await;
        let (s, v) = h.post(&format!("/api/m/freevpn/{path}"), &body).await;
        assert_eq!(s, 200, "{path}: {v}");
        assert_eq!(get_warp_state(&h).await["running"], path == "get-warp/start", "{path}");
        wait_event_reason(&mut events, "get_warp_finished").await;
        for stop in ["get-warp/stop", "scan/stop", "find-junk/stop"] {
            assert_eq!(h.post(&format!("/api/m/freevpn/{stop}"), &json!({})).await.0, 200);
        }
        while events.try_recv().is_ok() {}
    }

    // Пустой поиск был один, но сервер с тех пор сменил пользователь: счёт с начала.
    std::fs::remove_file(&log).unwrap();
    install_scout_lines(&h, &[scout_done(400)]);
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!(scout_runs(&log)[0]["max_candidates"], 400);
    assert_eq!(m.stop().await, exit::OK);
}

// B67: основной аккаунт удалён, а туннель живёт со своим ключом: регистрация нового тоже идёт раньше
// автоподмены. Мутация: уступать только перевыпуску → `409`, красный.
#[tokio::test]
async fn register_preempts_auto() {
    let mut h = auto_module("fv-auto-register", |_| true).await;
    let _fetch = FetchServer::install(&mut h, |_| (200, reg_ok_json("new-reg", "tok-new")));
    edit_disk(&h, |d| {
        let account = d.as_object_mut().unwrap().remove("account").unwrap();
        d["owned"] = json!([SWAP_ID]);
        d["tunnelAccounts"] = json!([{"tunnelMode": "kernel", "tunnelId": SWAP_ID, "account": account}]);
    });
    h.install_fake_warpscout("#!/bin/sh\ncat >/dev/null\nexec sleep 30\n");
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    let (s, v) = h.post("/api/m/freevpn/account/register", &json!({})).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(disk_json(&h)["account"]["id"], "new-reg");
    assert_eq!(m.stop().await, exit::OK);
}

// B49, B67: `getWarp` и его поток — только об операции пользователя: предложенный ему запасной сервер
// автоподмена не затирает, а «Отменить» её не останавливает. Мутация: отдавать последнюю операцию, чья бы
// она ни была / слать поток автоподмены / отменять любую → красный.
#[tokio::test]
async fn auto_keeps_user_result() {
    let h = auto_module("fv-auto-result", |_| true).await;
    let offer = scout_reject(THREE[1], "colo_excluded", 20, "DME");
    let log = install_scout_lines(&h, &[offer, scout_done(1)]);
    let m = h.started().await;
    let shown = run_get_warp(&h, json!({"targetId": SWAP_ID})).await;
    assert_eq!(shown["fallbackHit"]["endpoint"], THREE[1], "{shown}");

    let ran = scout_runs(&log).len();
    let (log, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
    let mut events = h.hits("POST", "/events");
    h.fake.emit(CoreEvent::Viewers { present: true });
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    assert_eq!(get_warp_state(&h).await, shown);
    assert_eq!(h.post("/api/m/freevpn/get-warp/stop", &json!({})).await.0, 200);
    drop(open_gate(&gate).await);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    assert_swapped(&auto_row(&h, SWAP_ID).await);
    assert_eq!((get_warp_state(&h).await, scout_runs(&log).len()), (shown, ran + 1));
    assert_eq!(m.stop().await, exit::OK);
    let streamed = h.fake.requests().iter().filter(|r| r.body["stream"] == STREAM_GET_WARP).count();
    assert_eq!(streamed, 0);
}

// B67: поиск занят пользователем — автоподмена ждёт следующей серии. Мутация: отменять ручной → красный.
#[tokio::test]
async fn user_run_blocks_auto() {
    let h = auto_module("fv-auto-busy", |_| true).await;
    let m = h.started().await;
    let run = start_stuck_search(&h, json!({"targetId": SWAP_ID})).await;
    let mut reads = h.hits("GET", "/tunnels");
    goes_down(&h, SWAP_ID);
    settled(&h, &mut reads, 2).await;
    // Второй запуск пользователя уступить место может только автоподмене, а не первому.
    assert_eq!(h.post("/api/m/freevpn/scan/start", &json!({})).await.0, 409);
    let gw = get_warp_state(&h).await;
    assert_eq!((&gw["runId"], &gw["running"]), (&json!(run), &json!(true)), "{gw}");
    let mut events = h.hits("POST", "/events");
    assert_eq!(h.post("/api/m/freevpn/get-warp/stop", &json!({})).await.0, 200);
    wait_event_reason(&mut events, "get_warp_finished").await;

    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    assert_eq!(scout_runs(&log)[0]["max_candidates"], 400);
    assert_eq!(m.stop().await, exit::OK);
}

// B48, B67, B69: запись уже у ядра — её не ждут и не отзывают: пользователю `409`. Ядро её приняло — в
// истории она есть, и итог ей ставит проверка, хотя операция отменена. Мутация: ждать ответа / не
// сверяться с историей → красный.
#[tokio::test]
async fn user_start_during_put_gets_busy() {
    let mut h = auto_module("fv-auto-put", |_| true).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core.hold("PUT /tunnels");
    goes_down(&h, SWAP_ID);
    recv_timeout(&mut core.held, "PUT /tunnels").await;
    let start = json!({});
    let (s, v) = tokio::time::timeout(TEST_WAIT_TIMEOUT, h.post("/api/m/freevpn/get-warp/start", &start))
        .await
        .expect("запуск ждёт ответа ядра");
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v}");
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    core.release.notify_one();
    wait_event_reason(&mut events, "apply_swap").await;
    assert_eq!(swap_items(&h)[0]["newEndpoint"], THREE[0]);
    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    check_event(&h, SWAP_ID, CheckEvent::Recovered);
    verdict_is(&h, &mut events, "works").await;
    assert_eq!(m.stop().await, exit::OK);
}

/// Сколько строк журнала с `text` прибавилось с прошлого вызова.
fn logged(text: &str) -> usize {
    awgm_proto::log::take_lines().iter().filter(|l| l.contains(text)).count()
}

// B67: пока туннель лежит, серия провалов приходит каждые полторы минуты. Поиск не может даже
// начаться — в журнале об этом одна строка на обрыв и причину. Мутация: писать каждый раз → красный.
#[tokio::test]
async fn repeated_refusal_is_logged_once() {
    let h = auto_module("fv-auto-refused", |_| true).await;
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    logged("");
    for lines in [1, 0, 0] {
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        // В очереди; попытка записана.
        wait_event_reason(&mut events, "autoswap").await;
        wait_event_reason(&mut events, "autoswap").await;
        assert_eq!(logged("не началась"), lines);
        let row = autoswap_rows(&h).await.remove(0);
        assert_eq!(
            (&row["lastAttempt"]["result"], &row["lastAttempt"]["errorCode"], &row["nextIn"]),
            (&json!("failed"), &json!("freevpn.scanner_unavailable"), &json!(1))
        );
    }
    // Новый обрыв — новая строка.
    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    check_event(&h, SWAP_ID, CheckEvent::Recovered);
    wait_event_reason(&mut events, "autoswap").await;
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "autoswap").await;
    wait_event_reason(&mut events, "autoswap").await;
    assert_eq!(logged("не началась"), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B65: ядро не приняло список городов. Тот же список второй раз не уходит, пока не сменится или ядро не
// перезапустится; неясный исход повторяется, но строка в журнале одна. Мутация: не помнить отказ → красный.
#[tokio::test]
async fn refused_exclusions_are_not_repeated() {
    for (status, again) in [(422, 0), (502, 1)] {
        let h = auto_module(&format!("fv-check-refused-{status}"), |_| true).await;
        let m = h.started().await;
        *h.core_mode.lock().unwrap() = CoreMode::Refuses;
        h.fake.rule("PUT", "/tunnels/", status, json!({"code": "x", "message": "нет"}));
        let mut events = h.hits("POST", "/events");
        logged("");
        let mut puts = 0;
        for colo in ["KJA", "WAW"] {
            let (s, v) = h.post("/api/m/freevpn/config", &json!({"excludeColos": [colo]})).await;
            assert_eq!(s, 200, "{v}");
            puts += 1;
            assert_eq!((count(&h, "PUT", "/tunnels"), logged("не поправлена")), (puts, 1), "{colo}");
            for _ in 0..2 {
                changed(&h, SWAP_ID);
                wait_event_reason(&mut events, "tunnel_changed").await;
                puts += again;
            }
            assert_eq!((count(&h, "PUT", "/tunnels"), logged("не поправлена")), (puts, 0), "{colo}");
        }
        h.fake.emit(CoreEvent::Connected { core_version: VERSION.to_owned(), instance_id: "again".to_owned() });
        wait_event_reason(&mut events, "connected").await;
        assert_eq!((count(&h, "PUT", "/tunnels"), logged("не поправлена")), (puts + 1, 1));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: ядро не отдаёт туннели — исполнитель говорит об этом один раз, до первого удачного чтения.
// Мутация: писать на каждое событие → красный.
#[tokio::test]
async fn unread_tunnels_are_logged_once() {
    let h = auto_module("fv-auto-unread", |_| true).await;
    let m = h.started().await;
    let mut reads = h.hits("GET", "/tunnels");
    settled(&h, &mut reads, 0).await;
    logged("");
    for _ in 0..2 {
        h.fake.rule("GET", "/tunnels", 500, json!({"code": "internal", "message": "нет"}));
        settled(&h, &mut reads, 0).await;
        settled(&h, &mut reads, 0).await;
        core_set(&h, SWAP_ID, |_| ());
        settled(&h, &mut reads, 0).await;
        assert_eq!(logged("туннели не прочитаны"), 1);
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B68: ключ основного аккаунта занят самим туннелем, второй записи нет — поиск идёт его же ключом, к
// Cloudflare модуль не ходит. Тем же ключом пользуется ещё один туннель — поиска нет. Мутация: общий
// план ручного запуска / не смотреть на соседа → красный.
#[tokio::test]
async fn auto_never_registers() {
    for shared in [false, true] {
        let mut h = auto_module(&format!("fv-auto-key-{shared}"), |_| true).await;
        let fetch = FetchServer::install(&mut h, |_| (200, reg_ok_json("new-reg", "tok-new")));
        let mut disk = disk_json(&h);
        disk.as_object_mut().unwrap().remove("scanAccount");
        std::fs::write(h.data(), disk.to_string()).unwrap();
        if shared {
            let mut other = own_warp_tunnel("162.159.192.7:2408");
            other["id"] = json!("t-samkey");
            h.tunnels.lock().unwrap().as_array_mut().unwrap().push(other);
            core_set(&h, SWAP_ID, |_| ());
        }
        let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        let row = auto_end(&h, &mut events).await;
        if shared {
            assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.key_in_use", "{row}");
            assert!(!log.exists());
            assert_eq!(logged("автоподмена сервера завершилась ошибкой"), 1);
            check_event(&h, SWAP_ID, CheckEvent::Failed);
            auto_end(&h, &mut events).await;
            assert_eq!(logged("автоподмена сервера завершилась ошибкой"), 0);
        } else {
            assert_swapped(&row);
            let key = sample_acct("gw-prim", "tok-gw-prim", [81u8; 32]).private_key.clone();
            assert_eq!(scout_runs(&log)[0]["private_key"], key.as_str());
        }
        assert_eq!(fetch.calls(), Vec::<Value>::new());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B68: поиск идёт с маскировкой туннеля, а не с общей; подошла — в записи её нет вовсе. Мутация: брать
// общую / слать маскировку всегда → красный.
#[tokio::test]
async fn auto_keeps_own_masking() {
    let h = auto_module("fv-auto-own-mask", |_| true).await;
    core_set(&h, SWAP_ID, |t| {
        for (k, v) in [("jc", 3), ("jmin", 40), ("jmax", 70)] {
            t["interface"]["awg"][k] = json!(v);
        }
    });
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let (s, v) = h.post("/api/m/freevpn/config", &json!({"awg": {"jc": 7}})).await;
    assert_eq!(s, 200, "{v}");
    let config = disk_json(&h)["config"].clone();
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_eq!(scout_runs(&log)[0]["awg"]["jc"], 3);
    assert_eq!(put_bodies(&h)[0]["interface"], Value::Null);
    assert_eq!(disk_json(&h)["config"], config);
    assert_eq!(m.stop().await, exit::OK);
}

/// Туннель получает ту маскировку, с которой серверы ответили помощнику.
fn assert_mask_of_run(put: &Value, run: &Value) {
    let awg = &put["interface"]["awg"];
    assert_eq!(awg["jc"], run["awg"]["jc"], "{put}");
    // Случайные байты в начале пакета каждый раз свои.
    let fixed = awg["i1"].as_str().unwrap().rsplit("<b 0x").next().unwrap().trim_end_matches('>');
    let sent = run["awg"]["i"][0].as_str().unwrap();
    assert!(fixed.len() > 20 && sent.ends_with(fixed), "{sent}: {put}");
}

// B68: свою маскировку серверы не пропускают — подобранную получает туннель, а общие настройки прежние.
// Мутация: сохранить её в настройках → красный.
#[tokio::test]
async fn auto_adaptive_masking_goes_to_tunnel_only() {
    let h = auto_module("fv-auto-new-mask", |_| true).await;
    let log = install_scout_runs(&h, &[vec![scout_done(400)], vec![scout_hit(THREE[0], 20, "FRA", "DE")]]);
    let m = h.started().await;
    let config = disk_json(&h)["config"].clone();
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_mask_of_run(&put_bodies(&h)[0], &scout_runs(&log)[1]);
    assert_eq!(disk_json(&h)["config"], config);
    assert_eq!(m.stop().await, exit::OK);
}

// B68: маскировку туннеля движок не принимает — это то же, что «с ней не ответил ни один»: поиск идёт с
// наборами модуля, сработавшую получает туннель, а общие настройки прежние. Мутация: отказ вместо подбора /
// не слать туннелю первый набор → красный.
#[tokio::test]
async fn unfit_masking_is_replaced() {
    for later in [false, true] {
        let h = auto_module(&format!("fv-auto-unfit-{later}"), |_| true).await;
        core_set(&h, SWAP_ID, |t| {
            t["interface"]["awg"]["i1"] = json!(format!("<b 0x{}>", "ab".repeat(1401)));
            t["interface"]["awg"]["randomTrailers"] = json!(true);
        });
        let hit = vec![scout_hit(THREE[0], 20, "FRA", "DE")];
        let log = if later {
            install_scout_runs(&h, &[vec![scout_done(400)], hit])
        } else {
            install_scout_runs(&h, &[hit])
        };
        let m = h.started().await;
        let config = disk_json(&h)["config"].clone();
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        assert_swapped(&auto_end(&h, &mut events).await);
        let run = scout_runs(&log).pop().unwrap();
        assert_ne!(run["awg"]["i"][0], "");
        let put = &put_bodies(&h)[0];
        assert_mask_of_run(put, &run);
        assert_eq!(put["interface"]["awg"]["randomTrailers"], true, "поля AWG 3.1 — туннеля");
        assert_eq!(disk_json(&h)["config"], config);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B66, B68: у туннеля с негодной маскировкой подбор идёт и в редком поиске: прежняя не ответит никогда.
// Мутация: без подбора → красный.
#[tokio::test]
async fn unfit_masking_is_searched_in_sparse_runs() {
    let h = auto_module("fv-auto-unfit-sparse", |_| true).await;
    core_set(&h, SWAP_ID, |t| {
        t["interface"]["awg"]["i1"] = json!(format!("<b 0x{}>", "ab".repeat(1401)));
    });
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("no_link")));
    for n in 1..=8 {
        let ran = scout_runs_or_none(&log);
        let mut reads = h.hits("GET", "/tunnels");
        check_event(&h, SWAP_ID, CheckEvent::Failed);
        if [1, 2, 8].contains(&n) {
            auto_end(&h, &mut events).await;
        } else {
            settled(&h, &mut reads, 1).await;
        }
        if n == 8 {
            let runs = scout_runs(&log).split_off(ran);
            assert!(runs.len() > 1 && runs.iter().all(|r| r["max_candidates"].as_u64() <= Some(150)));
        }
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B67: ответил только сервер в пропускаемом городе. Человеку его предлагают, автоподмена его не берёт, а
// подобранную для него маскировку в настройки не пишет. Мутация: как у ручного запуска → красный.
#[tokio::test]
async fn auto_has_no_fallback() {
    let h = auto_module("fv-auto-no-fallback", |_| true).await;
    install_scout_runs(
        &h,
        &[vec![scout_done(400)], vec![scout_reject(THREE[0], "colo_excluded", 20, "DME"), scout_done(1)]],
    );
    let m = h.started().await;
    let config = disk_json(&h)["config"].clone();
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.no_working_attempt", "{row}");
    assert_eq!(disk_json(&h)["config"], config);
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B66, B67: туннели — по одному; к своей очереди второй ожил либо его проверка на паузе (упал WAN) — искать
// для него нечего, обрыв на паузе цел. Мутация: не перечитывать после операции / искать, не глядя на
// состояние → красный.
#[tokio::test]
async fn two_down_tunnels_in_turn() {
    for now in ["ok", "paused", "down"] {
        let mut second = own_warp_tunnel("162.159.192.2:2408");
        second["id"] = json!("t-swpbbb");
        second["publicKey"] = json!("другой ключ");
        let list = json!([own_warp_tunnel(OLD), second]);
        let h = gw_module(&format!("fv-auto-two-{now}"), list).await;
        let (log, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        wait_event_reason(&mut events, "get_warp_stage").await;
        let mut reads = h.hits("GET", "/tunnels");
        goes_down(&h, "t-swpbbb");
        settled(&h, &mut reads, 1).await;
        assert_eq!(searches(&mut events), 0, "поиск один");
        if now != "down" {
            core_set(&h, "t-swpbbb", |t| set_check(t, now, None));
        }
        drop(open_gate(&gate).await);
        wait_event_reason(&mut events, "get_warp_finished").await;
        if now != "down" {
            phase_is(&h, &mut events, "t-swpbbb", "idle").await;
            let mut reads = h.hits("GET", "/tunnels");
            settled(&h, &mut reads, 0).await;
            let row = auto_row(&h, "t-swpbbb").await;
            let next = (now == "paused").then(|| json!(1));
            assert_eq!((row.get("nextIn"), row.get("lastAttempt")), (next.as_ref(), None), "{row}");
        } else {
            wait_event_reason(&mut events, "get_warp_started").await;
            drop(open_gate(&gate).await);
            wait_event_reason(&mut events, "get_warp_finished").await;
        }
        let paths: Vec<String> =
            h.fake.requests().into_iter().filter(|r| r.method == "PUT").map(|r| r.path).collect();
        let want = [format!("/tunnels/{SWAP_ID}"), "/tunnels/t-swpbbb".to_owned()];
        assert_eq!(paths, want[..if now == "down" { 2 } else { 1 }]);
        assert_eq!(scout_runs(&log).len(), paths.len(), "{now}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: туннель лёг, пока модуль не работал: событие не повторится. Мутация: ждать события → красный.
#[tokio::test]
async fn restart_with_down_tunnel_swaps_once() {
    let h = gw_module("fv-auto-restart", json!([down_tunnel(SWAP_ID, OLD)])).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    auto_end(&h, &mut events).await;
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!((scout_runs(&log).len(), put_bodies(&h).len()), (1, 1));

    // Перезапущен, пока итога ещё не было: история помнит, кто поставил сервер.
    core_set(&h, SWAP_ID, |t| set_check(t, "ok", None));
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    verdict_is(&h, &mut events, "works").await;
    assert_eq!(put_bodies(&h).len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B67: переподключение к `/events` при живом обрыве нового поиска не начинает. Мутация: считать
// лежащий туннель провалом на каждой сверке → красный.
#[tokio::test]
async fn reconnect_does_not_double() {
    let h = auto_module("fv-auto-reconnect", |_| true).await;
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    let ran = scout_runs(&log).len();
    let mut reads = h.hits("GET", "/tunnels");
    h.fake.emit(CoreEvent::Connected { core_version: VERSION.to_owned(), instance_id: "again".to_owned() });
    // Сведение читает туннели один раз, исполнитель — тоже.
    settled(&h, &mut reads, 2).await;
    assert_eq!((scout_runs(&log).len(), searches(&mut events)), (ran, 0));
    assert_eq!(m.stop().await, exit::OK);
}

// B62, B67: остановка модуля прерывает и автоподмену — не дольше, чем помощнику дано на выход (3 с), хотя
// просьбу выйти он не слышит. Мутация: не отменять операцию / ждать помощника без срока → красный.
#[tokio::test]
async fn shutdown_during_auto_swap() {
    let h = auto_module("fv-auto-stop", |_| true).await;
    let pid = h.d.join("scout-pid");
    h.install_fake_warpscout(&format!(
        "#!/bin/sh\ntrap '' TERM\ncat >/dev/null\necho $$ > '{0}.tmp'\nmv '{0}.tmp' '{0}'\nwhile :; do sleep 1; done\n",
        pid.display()
    ));
    let m = h.started().await;
    goes_down(&h, SWAP_ID);
    let pid = tokio::time::timeout(TEST_WAIT_TIMEOUT, async {
        loop {
            if let Ok(pid) = std::fs::read_to_string(&pid) {
                break pid;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("помощник не запущен");
    let code = tokio::time::timeout(Duration::from_secs(3 + 3), m.stop()).await.expect("остановка ждёт поиска");
    assert_eq!(code, exit::OK);
    assert!(!Path::new("/proc").join(pid.trim()).exists(), "процесс поиска жив");
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
}

// ── Автоподмена в `/state` и выключатель (B70) ──

async fn autoswap_rows(h: &H) -> Vec<Value> {
    let (s, v) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s, 200, "{v}");
    v["autoswap"].as_array().unwrap_or_else(|| panic!("нет autoswap: {v}")).clone()
}

async fn switch(h: &H, id: &str, enabled: bool) -> (u16, Value) {
    h.post("/api/m/freevpn/autoswap", &json!({"tunnelId": id, "enabled": enabled})).await
}

/// Правит файл данных до старта модуля.
fn edit_disk(h: &H, edit: impl FnOnce(&mut Value)) {
    let mut disk = disk_json(h);
    edit(&mut disk);
    std::fs::write(h.data(), disk.to_string()).unwrap();
}

/// `n`-я смена: 162.159.192.n → .n+1.
fn swap_record(n: u64) -> Value {
    json!({"at": 1_766_600_000 + n, "auto": true, "cause": "no_link",
        "oldEndpoint": format!("162.159.192.{n}:2408"), "newEndpoint": format!("162.159.192.{}:2408", n + 1),
        "oldColo": "FRA", "colo": "HEL", "pingMs": 34, "verdict": "works"})
}

// B70: строка есть у каждого своего WARP, и с историей, и без неё; новые смены первыми. Время сервера
// без известной площадки — от последней смены, а если адрес с тех пор другой, его нет. Запас истории (B69)
// страница не видит. Мутация: строить список по истории смен / отдавать все записи → красный.
#[tokio::test]
async fn state_lists_every_own_warp() {
    let own = |id: &str, ep: &str| tunnel_json(id, "WARP", ep, Some("freevpn"));
    let list = json!([own("t-rowaaa", OLD), own("t-rowbbb", "162.159.192.3:2408"), own("t-rowccc", OLD), own("t-rowddd", OLD)]);
    let h = gw_module("fv-rows", list).await;
    edit_disk(&h, |d| {
        d["owned"] = json!(["t-rowaaa", "t-rowbbb", "t-rowccc", "t-rowddd"]);
        d["places"] = json!({"t-rowaaa": {"colo": "HEL", "endpoint": OLD, "since": 1_766_600_100}});
        let log = json!({"total": 7, "items": [swap_record(1), swap_record(2)]});
        let full = json!({"total": 30, "items": (1..=22).map(swap_record).collect::<Vec<_>>()});
        d["swaps"] = json!({"t-rowbbb": log, "t-rowddd": full});
        d["autoswapOff"] = json!(["t-rowbbb"]);
    });
    let m = h.started().await;
    let idle = |id: &str, enabled: bool, total: u32, swaps: Value| {
        json!({"tunnelId": id, "enabled": enabled, "phase": "idle", "total": total, "swaps": swaps})
    };
    let with_since = |mut row: Value, since: u64| {
        row["since"] = json!(since);
        row
    };
    let swaps = json!([swap_record(2), swap_record(1)]);
    assert_eq!(
        autoswap_rows(&h).await,
        [
            with_since(idle("t-rowaaa", true, 0, json!([])), 1_766_600_100),
            with_since(idle("t-rowbbb", false, 7, swaps), 1_766_600_002),
            idle("t-rowccc", true, 0, json!([])),
            idle("t-rowddd", true, 30, (3..=22).rev().map(swap_record).collect()),
        ]
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B70: у чужого WARP и у своего туннеля с другим сервером автоподмены нет; удалённый туннель уходит из
// списка. Мутация: `own_warp` без условия `owned` либо `is_warp` / не убирать удалённый → красный.
#[tokio::test]
async fn foreign_warp_absent() {
    let foreign = tunnel_json("t-rowfor", "Чужой WARP", OLD, None);
    let mut plain = tunnel_json("t-rowpln", "Свой, не WARP", "203.0.113.5:51820", Some("freevpn"));
    plain["peer"]["publicKey"] = json!("AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=");
    let h = gw_module("fv-rows-foreign", json!([foreign, plain, own_warp_tunnel(OLD)])).await;
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    let rows = autoswap_rows(&h).await;
    assert_eq!(rows.iter().map(|r| r["tunnelId"].clone()).collect::<Vec<_>>(), [json!(SWAP_ID)]);
    for id in ["t-rowfor", "t-rowpln", "t-nosuch"] {
        let (s, v) = switch(&h, id, false).await;
        assert_eq!((s, &v["code"]), (400, &json!("freevpn.invalid_input")), "{id}: {v}");
    }
    assert_eq!(disk_json(&h).get("autoswapOff"), None);
    h.fake.emit(CoreEvent::TunnelDeleted { id: SWAP_ID.parse().unwrap() });
    wait_event_reason(&mut events, "tunnel_deleted").await;
    assert_eq!(autoswap_rows(&h).await, Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B70: выключатель переживает перезапуск, и страница о нём узнаёт. Мутация: держать в памяти / не
// публиковать → красный.
#[tokio::test]
async fn switch_persists_and_publishes() {
    let h = gw_module("fv-switch", json!([own_warp_tunnel(OLD)])).await;
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let (s, v) = switch(&h, SWAP_ID, false).await;
    assert_eq!((s, &v["tunnelId"], &v["enabled"]), (200, &json!(SWAP_ID), &json!(false)), "{v}");
    wait_event_reason(&mut events, "autoswap_switched").await;
    assert_eq!(autoswap_rows(&h).await, [v]);
    assert_eq!(m.stop().await, exit::OK);

    let m = h.started().await;
    assert_eq!(autoswap_rows(&h).await[0]["enabled"], false);
    let (s, v) = switch(&h, SWAP_ID, true).await;
    assert_eq!((s, &v["enabled"]), (200, &json!(true)), "{v}");
    assert_eq!(disk_json(&h).get("autoswapOff"), None);
    assert_eq!(m.stop().await, exit::OK);
}

// B70. Мутация: не сравнивать со старым значением → красный.
#[tokio::test]
async fn switch_same_value_writes_nothing() {
    let h = gw_module("fv-switch-same", json!([own_warp_tunnel(OLD)])).await;
    let m = h.started().await;
    let before = std::fs::metadata(h.data()).unwrap().modified().unwrap();
    let mut events = h.hits("POST", "/events");
    let (s, v) = switch(&h, SWAP_ID, true).await;
    assert_eq!((s, &v["enabled"]), (200, &json!(true)), "{v}");
    assert_eq!(std::fs::metadata(h.data()).unwrap().modified().unwrap(), before);
    let (s, _) = switch(&h, SWAP_ID, false).await;
    assert_eq!(s, 200);
    // Первое сообщение — уже о настоящей смене.
    wait_event_reason(&mut events, "autoswap_switched").await;
    let after = std::fs::metadata(h.data()).unwrap().modified().unwrap();
    let (s, _) = switch(&h, SWAP_ID, false).await;
    assert_eq!(s, 200);
    assert_eq!(std::fs::metadata(h.data()).unwrap().modified().unwrap(), after);
    assert_eq!(m.stop().await, exit::OK);
    let mut extra = 0;
    while let Ok(ev) = events.try_recv() {
        extra += usize::from(ev.body["reason"] == "autoswap_switched");
    }
    assert_eq!(extra, 0);
}

// B67, B70: у выключенного лежащий туннель никто не трогает; включили — поиск начинается сразу, а не
// через полторы минуты. Мутация: ждать следующего события → красный.
#[tokio::test]
async fn enable_on_down_tunnel_starts_search() {
    let h = auto_module("fv-switch-on", |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    edit_disk(&h, |d| {
        d["owned"] = json!([SWAP_ID]);
        d["autoswapOff"] = json!([SWAP_ID]);
    });
    let m = h.started().await;
    let mut reads = h.hits("GET", "/tunnels");
    goes_down(&h, SWAP_ID);
    settled(&h, &mut reads, 1).await;
    assert_eq!(scout_runs_or_none(&log), 0);
    let mut events = h.hits("POST", "/events");
    let (s, v) = switch(&h, SWAP_ID, true).await;
    assert_eq!(s, 200, "{v}");
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_eq!(put_bodies(&h).len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B67, B70: выключили — идущий поиск отменён, туннель не тронут. Мутация: выключатель исполнителя не
// будит → красный.
#[tokio::test]
async fn switch_off_cancels_swap() {
    let h = auto_module("fv-switch-off", |_| true).await;
    let (_, _gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    let (s, v) = switch(&h, SWAP_ID, false).await;
    assert_eq!((s, &v["enabled"]), (200, &json!(false)), "{v}");
    wait_event_reason(&mut events, "get_warp_finished").await;
    assert_eq!(put_bodies(&h), Vec::<Value>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B69, B70: сервер поставлен автоподменой, её выключили — итог в истории всё равно появится. Мутация:
// выключенные пропускать целиком → красный.
#[tokio::test]
async fn switched_off_still_gets_verdict() {
    let h = auto_module("fv-switch-verdict", |_| true).await;
    let log = install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    let (s, _) = switch(&h, SWAP_ID, false).await;
    assert_eq!(s, 200);
    assert_eq!(swap_items(&h)[0].get("verdict"), None);
    goes_down(&h, SWAP_ID);
    verdict_is(&h, &mut events, "not_working").await;
    let mut reads = h.hits("GET", "/tunnels");
    settled(&h, &mut reads, 0).await;
    assert_eq!((scout_runs(&log).len(), put_bodies(&h).len()), (1, 1));
    assert_eq!(m.stop().await, exit::OK);
}

// B66, B70: пока один туннель ищет, второй ждёт очереди; пустой поиск виден как последняя попытка со
// счётом до следующей. Удачная смена её убирает. Мутация: `queued`/`nextIn` не отдавать / не убирать
// `lastAttempt` → красный.
#[tokio::test]
async fn state_follows_search() {
    let mut second = own_warp_tunnel(OLD);
    second["id"] = json!("t-swpbbb");
    let mut h = gw_module("fv-rows-phase", json!([own_warp_tunnel(OLD), second])).await;
    h.waits.connect = WAIT_SHORT;
    let (_, gate) = install_gated_scout(&h, &scout_done(400));
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    wait_event_reason(&mut events, "get_warp_stage").await;
    goes_down(&h, "t-swpbbb");
    phase_is(&h, &mut events, "t-swpbbb", "queued").await;
    let rows = autoswap_rows(&h).await;
    assert_eq!((&rows[0]["phase"], &rows[1]["phase"]), (&json!("running"), &json!("queued")), "{rows:?}");
    assert_eq!((rows[0].get("nextIn"), rows[1].get("nextIn")), (None, None));

    // Второй ожил — поиск ему не нужен; у первого кончаются оба поиска, и с подбором маскировки.
    core_set(&h, "t-swpbbb", |t| set_check(t, "ok", None));
    check_event(&h, "t-swpbbb", CheckEvent::Recovered);
    phase_is(&h, &mut events, "t-swpbbb", "idle").await;
    // Подменять помощника можно, только когда первый уже запущен.
    let waiting = open_gate(&gate).await;
    install_scout_lines(&h, &[scout_done(400)]);
    drop(waiting);
    phase_is(&h, &mut events, SWAP_ID, "idle").await;
    let rows = autoswap_rows(&h).await;
    let at = rows[0]["lastAttempt"]["at"].clone();
    assert!(at.as_u64().unwrap() > 1_700_000_000, "{at}");
    assert_eq!(
        rows[0],
        json!({"tunnelId": SWAP_ID, "enabled": true, "phase": "idle", "nextIn": 1, "total": 0, "swaps": [],
            "lastAttempt": {"at": at, "cause": "no_link", "result": "empty",
                "errorCode": "freevpn.no_working_attempt"}})
    );
    assert_eq!((rows[1].get("nextIn"), rows[1].get("lastAttempt")), (None, None));

    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    auto_end(&h, &mut events).await;
    let rows = autoswap_rows(&h).await;
    assert_eq!((rows[0].get("lastAttempt"), &rows[0]["total"]), (None, &json!(1)), "{rows:?}");
    assert_eq!(m.stop().await, exit::OK);
}

// B62, B70: `/state` после автоподмены не содержит ни ключей, ни токенов. Мутация: отдать в строке
// счёт туннеля → красный.
#[tokio::test]
async fn state_has_no_secrets() {
    let h = auto_module("fv-rows-secrets", |_| true).await;
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    auto_end(&h, &mut events).await;
    let (_, v) = h.get("/api/m/freevpn/state").await;
    assert_eq!(v["autoswap"][0]["total"], 1, "{v}");
    let text = v.to_string();
    for (tok, seed) in [("tok-gw-prim", 81u8), ("tok-gw-scan", 82)] {
        assert!(!text.contains(tok), "токен в /state");
        let acct = sample_acct("x", tok, [seed; 32]);
        assert!(!text.contains(&acct.private_key), "ключ в /state");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B49, B70: 20 туннелей с полной историей — ответ целый, а в шину уходит только повод перечитать.
// Мутация: слать строки `autoswap` событием → красный.
#[tokio::test]
async fn state_bounded() {
    let ids: Vec<String> = (0..20).map(|n| format!("t-manyx{}", char::from(b'a' + n))).collect();
    let list: Vec<Value> =
        ids.iter().map(|id| tunnel_json(id, "WARP", "162.159.192.21:2408", Some("freevpn"))).collect();
    let h = gw_module("fv-rows-many", json!(list)).await;
    edit_disk(&h, |d| {
        d["owned"] = json!(ids);
        let items: Vec<Value> = (1..=20).map(swap_record).collect();
        for id in &ids {
            d["swaps"][id] = json!({"total": 20, "items": items});
        }
    });
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    let rows = autoswap_rows(&h).await;
    assert_eq!(rows.len(), 20);
    assert!(rows.iter().all(|r| r["swaps"].as_array().unwrap().len() == 20 && r["since"] == 1_766_600_020));
    let (s, _) = switch(&h, &ids[0], false).await;
    assert_eq!(s, 200);
    assert_eq!(m.stop().await, exit::OK);
    let mut seen = 0;
    while let Ok(ev) = events.try_recv() {
        seen += 1;
        let size = ev.body.to_string().len();
        assert!(size < 512, "{size} байт в событии {}", ev.body["reason"]);
    }
    assert!(seen > 0);
}

// B67: `down`, но последняя проба удалась — первая удача из двух, сервер ответил: ни запись, ни идущий
// поиск этого сервера не меняют. Поиск отменяет и событие, не дожидаясь записи. Мутация: `wanted` без
// `last.ok` → `PUT` (первый случай) либо поиск не отменён (второй), красный.
#[tokio::test]
async fn first_success_in_down_keeps_server() {
    for by_event in [false, true] {
        let h = auto_module(&format!("fv-auto-first-ok-{by_event}"), |_| true).await;
        let (_, gate) = install_gated_scout(&h, &scout_hit(THREE[0], 20, "FRA", "DE"));
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        wait_event_reason(&mut events, "get_warp_stage").await;
        core_set(&h, SWAP_ID, |t| set_check(t, "down", None));
        if by_event {
            changed(&h, SWAP_ID);
            phase_is(&h, &mut events, SWAP_ID, "idle").await;
        } else {
            drop(open_gate(&gate).await);
            phase_is(&h, &mut events, SWAP_ID, "idle").await;
        }
        assert_eq!(auto_row(&h, SWAP_ID).await["lastAttempt"]["result"], "cancelled", "{by_event}");
        assert_eq!(put_bodies(&h), Vec::<Value>::new(), "{by_event}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B67: автоподмена записала сервер, а kernel его не применил — не успел за срок либо отказал с причиной,
// новой или прежней: модуль возвращает прежний сервер, запись истории о смене снята, следующая серия
// провалов ищет снова. У nativewg проверка на паузу не встаёт, а с вставшим сервером, к которому нет
// маршрута, она уже о новом: там сервер остаётся. Мутации: возвращать только по сроку → один `PUT`
// (`refused`, `same`); не смотреть на `backend` / на `stale` → лишний `PUT` (`nativewg` / `route`); красный.
#[tokio::test]
async fn auto_returns_server_the_core_did_not_apply() {
    for (name, mode, backend, wait, returned) in [
        ("silent", CoreMode::Accepts, "kernel", WAIT_SHORT, true),
        ("refused", CoreMode::Fails { applied: false }, "kernel", WAIT_FOREVER, true),
        ("same", CoreMode::Fails { applied: false }, "kernel", WAIT_SHORT, true),
        ("nativewg", CoreMode::Fails { applied: false }, "nativewg", WAIT_FOREVER, false),
        ("route", CoreMode::Fails { applied: true }, "kernel", WAIT_FOREVER, false),
    ] {
        let mut h = auto_module(&format!("fv-auto-not-applied-{name}"), |_| true).await;
        h.waits = Waits { apply: wait, connect: WAIT_SHORT };
        *h.core_mode.lock().unwrap() = mode;
        core_set(&h, SWAP_ID, |t| {
            t["backend"] = json!(backend);
            if name == "same" {
                t["state"] = json!("error");
                t["reason"] = json!(CORE_REFUSAL);
            }
        });
        let log = install_scout_runs(
            &h,
            &[vec![scout_hit(THREE[0], 20, "FRA", "DE")], vec![scout_hit(THREE[1], 20, "FRA", "DE")]],
        );
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        let row = auto_end(&h, &mut events).await;
        assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.tunnel_error", "{name}: {row}");
        if !returned {
            assert_eq!(written_endpoints(&h), pairs("PUT", &THREE[..1]), "{name}");
            assert_eq!(swap_items(&h).len(), 1, "{name}");
            assert_eq!(m.stop().await, exit::OK);
            continue;
        }
        assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], OLD]), "{name}");
        assert_eq!(swap_items(&h), Vec::<Value>::new(), "{name}");
        assert_eq!(h.tunnels.lock().unwrap()[0]["peer"]["endpoint"], OLD, "{name}");

        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
        assert_eq!(scout_runs(&log).len(), 2, "{name}: следующая серия ищет снова");
        assert_eq!(written_endpoints(&h), pairs("PUT", &[THREE[0], OLD, THREE[1], OLD]), "{name}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B66: ядро не применяет ни одной правки. Поиск — на первых трёх сериях, дальше на каждой шестой: за
// пятнадцать серий пять операций, по записи и возврату на каждую. Мутация: отказ после записи не считать
// негодной сменой → поиск на каждой серии, красный.
#[tokio::test]
async fn refusing_core_is_not_written_to_every_series() {
    let mut h = auto_module("fv-auto-refusing", |_| true).await;
    h.waits.apply = WAIT_FOREVER;
    *h.core_mode.lock().unwrap() = CoreMode::Fails { applied: false };
    install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let mut searched = Vec::new();
    let mut next = json!(1);
    for n in 1..=15 {
        goes_down(&h, SWAP_ID);
        let row = if next == 1 {
            searched.push(n);
            auto_end(&h, &mut events).await
        } else {
            loop {
                let row = auto_row(&h, SWAP_ID).await;
                if row["nextIn"] != next {
                    break row;
                }
                recv_timeout(&mut events, "серия сочтена").await;
            }
        };
        next = row["nextIn"].clone();
    }
    assert_eq!(searched, [1, 2, 3, 9, 15]);
    assert_eq!(count(&h, "PUT", "/tunnels"), 2 * searched.len());
    assert_eq!(m.stop().await, exit::OK);
}

// B68: связь есть (`skipped_place`), свободного ключа нет — поиск ключом самого туннеля идёт один раз
// за обрыв, дальше поисков нет: `nextIn` пуст уже после него, а на следующих сериях `/state` не говорит,
// что поиск идёт. При `no_link` ничего не меняется. Мутации: не смотреть на причину / не считать поиск →
// второй запуск помощника; `halted` со второй серии → `nextIn` 1; `is_quiet` всегда `false` → `running`,
// красный.
#[tokio::test]
async fn own_key_search_runs_once_while_link_is_up() {
    let mut h = auto_module("fv-auto-own-key-once", |_| true).await;
    FetchServer::install(&mut h, |_| (200, reg_ok_json("new-reg", "tok-new")));
    edit_disk(&h, |d| {
        d.as_object_mut().unwrap().remove("scanAccount");
    });
    let log = install_scout_lines(&h, &[scout_done(400)]);
    let mut core = SilentCore::install(&mut h);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    core_set(&h, SWAP_ID, |t| set_check(t, "down", Some("skipped_place")));
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(row["lastAttempt"]["errorCode"], "freevpn.no_working_attempt", "{row}");
    assert_eq!(row.get("nextIn"), None, "{row}");
    // Поиск — несколько запусков помощника: с маскировкой и без.
    let runs = scout_runs(&log).len();

    // Операция началась, но ключ ещё не выбран.
    core.hold("GET /ndms/interfaces");
    check_event(&h, SWAP_ID, CheckEvent::Failed);
    recv_timeout(&mut core.held, "GET /ndms/interfaces").await;
    assert_eq!(auto_row(&h, SWAP_ID).await["phase"], "idle");
    core.hold("-");
    core.release.notify_one();
    let row = loop {
        let row = auto_row(&h, SWAP_ID).await;
        if row["lastAttempt"]["errorCode"] == "freevpn.key_in_use" {
            break row;
        }
        recv_timeout(&mut events, "ключа нет").await;
    };
    assert_eq!((scout_runs(&log).len(), row.get("nextIn")), (runs, None), "{row}");

    goes_down(&h, SWAP_ID);
    while auto_row(&h, SWAP_ID).await["lastAttempt"]["errorCode"] == "freevpn.key_in_use" {
        recv_timeout(&mut events, "поиск кончился").await;
    }
    assert!(scout_runs(&log).len() > runs, "связи не было");
    assert_eq!(m.stop().await, exit::OK);
}

// B67: туннель или его проверку выключили до итога смены — запись истории закрыта, и дальше
// `tunnel.changed` туннели для неё не читает; проверка выключена — обрыв забыт. Мутация: не закрывать
// запись → лишнее чтение на каждое событие; `off` без ветви → `nextIn` остаётся; красный.
#[tokio::test]
async fn disabled_tunnel_closes_the_record_and_off_forgets_the_outage() {
    for off in ["tunnel", "check"] {
        let h = auto_module(&format!("fv-auto-disabled-{off}"), |_| true).await;
        // Своих `tunnel.changed` ядро не шлёт: все они — из теста.
        *h.core_mode.lock().unwrap() = CoreMode::NoEvents;
        install_scout_lines(&h, &[scout_hit(THREE[0], 20, "FRA", "DE")]);
        let m = h.started().await;
        let mut events = h.hits("POST", "/events");
        goes_down(&h, SWAP_ID);
        auto_end(&h, &mut events).await;
        assert_eq!(swap_items(&h)[0].get("closed"), None, "{off}");
        core_set(&h, SWAP_ID, |t| match off {
            "tunnel" => t["enabled"] = json!(false),
            _ => set_check(t, "off", None),
        });
        changed(&h, SWAP_ID);
        // Прочли оба: сведение с ядром и исполнитель автоподмены.
        let mut converged = false;
        while !converged || swap_items(&h)[0].get("closed").is_none() {
            converged |= recv_timeout(&mut events, "запись закрыта").await.body["reason"] == "tunnel_changed";
        }
        // Дальше сведение читает по разу на событие, исполнитель — только на чужую серию провалов.
        let mut reads = h.hits("GET", "/tunnels");
        for _ in 0..3 {
            changed(&h, SWAP_ID);
            recv_timeout(&mut reads, "чтение сведения").await;
            // События, пришедшие за время сведения, слились бы в одно.
            wait_event_reason(&mut events, "tunnel_changed").await;
        }
        check_event(&h, "t-barrie", CheckEvent::Failed);
        recv_timeout(&mut reads, "чтение исполнителя").await;
        tokio::time::sleep(WAIT_SHORT).await;
        assert!(reads.try_recv().is_err(), "{off}: лишнее чтение");
        assert_eq!(m.stop().await, exit::OK);
    }

    let h = auto_module("fv-auto-check-off", |_| true).await;
    install_scout_lines(&h, &[scout_done(400)]);
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    goes_down(&h, SWAP_ID);
    let row = auto_end(&h, &mut events).await;
    assert_eq!(row["nextIn"], 1, "{row}");
    core_set(&h, SWAP_ID, |t| set_check(t, "off", None));
    changed(&h, SWAP_ID);
    while auto_row(&h, SWAP_ID).await.get("nextIn").is_some() {
        recv_timeout(&mut events, "обрыв забыт").await;
    }
    assert_eq!(m.stop().await, exit::OK);
}
