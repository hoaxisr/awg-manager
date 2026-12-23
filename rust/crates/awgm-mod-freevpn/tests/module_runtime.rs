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

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::api::RESOURCE_STATE;
use awgm_mod_freevpn::data::{DATA_SCHEMA_VERSION, ModuleData, PendingCreate};
use awgm_mod_freevpn::module::{NAME, run};
use awgm_mod_freevpn::warp::{
    TargetMode, TokenOrigin, TunnelAccount, WARP_PEER_PUBLIC_KEY, WarpAccount,
};
use awgm_mod_freevpn::warp_http::WARP_API_TIMEOUT_SEC;
use awgm_proto::events::CoreEvent;
use awgm_proto::manifest::{Capability, Manifest, stamp};
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::tunnel::TunnelId;
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev, exit};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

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
        let _ = self.stop.send(());
        self.task.await.unwrap()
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
        let line = self.rx.recv().await.expect("запрос к фейковому awgm-fetch");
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
        let req_fifo = h.d.join("fs-req.fifo");
        let resp_fifo = h.d.join("fs-resp.fifo");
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

        h.install_fake_fetch(&format!(
            "#!/bin/sh\n\
             IFS= read -r line\n\
             printf '%s\\n' \"$line\" > '{}'\n\
             IFS= read -r rfile < '{}'\n\
             cat \"$rfile\"\n",
            req_fifo.display(),
            resp_fifo.display()
        ));

        let reply_dir = h.d.join("fs-replies");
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
            let _ = handle.join();
        }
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
        H { d, fake, env }
    }

    fn data(&self) -> PathBuf {
        self.d.join("data/freevpn.json")
    }

    fn sock(&self) -> PathBuf {
        self.d.join("m.sock")
    }

    fn install_fake_fetch(&mut self, script_body: &str) -> PathBuf {
        let path = self.d.join("fake-fetch.sh");
        std::fs::write(&path, script_body).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        self.env
            .insert(ev::FETCH, path.to_string_lossy().into_owned());
        path
    }

    fn spawn(&self) -> Running {
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(run(move |k| env.get(k).cloned(), async move {
            let _ = rx.await;
        }));
        Running { task, stop }
    }

    async fn started(&self) -> Running {
        let mut ready = self.hits("POST", "/ready");
        let mut m = self.spawn();
        tokio::select! {
            _ = ready.recv() => {}
            c = &mut m.task => panic!("модуль вышел до ready: {c:?}"),
        }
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
        use tokio::io::AsyncWriteExt;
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
    t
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
    loop {
        let ev = events_rx.recv().await.expect("событие POST /events");
        if ev.body["reason"] == reason {
            return;
        }
    }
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
    assert_eq!(seen.recv().await.unwrap(), Some((true, 0o600)));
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
        assert_eq!(run(get, std::future::pending()).await, exit::CONFIG);
        let lines = awgm_proto::log::take_lines();
        assert!(has_error(&lines, &parts), "{lines:?}");
        assert_eq!(std::fs::read(h.data()).unwrap(), bytes);
        assert!(!h.sock().exists());
    }
    assert!(h.fake.requests().is_empty());
}

// Неверная версия ядра -> 409; ready 409 -> 78; ready 500 -> 75; CoreGone -> 75.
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
    assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);

    let h409 = H::new("fv-b10a").await;
    h409.fake.rule(
        "POST",
        "/ready",
        409,
        json!({"code":"version_mismatch","message":"версия"}),
    );
    assert_eq!(h409.spawn().task.await.unwrap(), exit::CONFIG);

    let h500 = H::new("fv-b10b").await;
    h500.fake.rule(
        "POST",
        "/ready",
        500,
        json!({"code":"internal","message":"сбой"}),
    );
    assert_eq!(h500.spawn().task.await.unwrap(), exit::CORE_GONE);
}

// B62: стартовое сведение снимает устаревшие регистрации строго ПОСЛЕ POST /ready,
// событие tunnel.deleted снимает регистрацию выделенного туннеля и НЕ трогает основной слот.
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

    let initial = ModuleData {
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
    assert_eq!(req1["timeoutSec"], WARP_API_TIMEOUT_SEC);

    let mut events_rx = h.hits("POST", "/events");
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-aaaaaa".parse::<TunnelId>().unwrap(),
    });
    let req2 = tap.next_request().await;
    assert_eq!(req2["method"], "DELETE");
    assert_eq!(
        req2["url"],
        "https://api.devices.cloudflare.com/v0a4005/reg/ded-del"
    );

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
    assert!(
        tap.rx.try_recv().is_err(),
        "основной слот не должен сниматься"
    );

    assert_eq!(m.stop().await, exit::OK);
}

// Сквозной HTTP API WARP: state, targets (link.kernel — п. 7), частичный config, импорт с
// маршрутом в warpApiRoute (п. 4), лицензия + пустая лицензия 400 (п. 6), addressV4 при
// создании (п. 10), reuse + 409, swap с сохранением qlen (п. 9) + чужой 403, export,
// local_public_key после сброса (п. 3), delete с проверкой снятия warpApiRoute (п. 4).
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
    let mut orphan_own = tunnel_json("t-orphn1", "Old After Reset", "162.159.192.8:2408", Some("freevpn"));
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
            &json!({"awg": {"signatureProfile": "quic_initial"}}),
        )
        .await;
    assert_eq!((s_bad, v_bad["code"].as_str()), (400, Some("freevpn.invalid_input")));

    let (s_c1, c1) = h
        .post("/api/m/freevpn/config", &json!({"autoRename": false}))
        .await;
    assert_eq!(s_c1, 200);
    assert_eq!(c1["autoRename"], false);
    assert_eq!(c1["awg"]["signatureProfile"], "none");

    let (s_c2, c2) = h
        .post("/api/m/freevpn/config", &json!({"awg": {"jc": 6}}))
        .await;
    assert_eq!(s_c2, 200);
    assert_eq!(c2["autoRename"], false, "второе сохранение не затёрло autoRename");
    assert_eq!(c2["awg"]["jc"], 6);

    // П. 4: импорт с маршрутом (ifname, dns) сохраняет маршрут в config.warpApiRoute.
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

    // П. 6: пустая лицензия -> 400.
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
    assert_eq!(lic_calls[0]["timeoutSec"], WARP_API_TIMEOUT_SEC);

    // П. 10: занятый addressV4 (172.16.0.55) при создании отклоняется 409 freevpn.address_in_use.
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

    // П. 3: orphan_own (createdBy=freevpn, но нет в tunnelAccounts) НЕ блокирует reuseAccount=true!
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

    // Обновляем список туннелей в фейке: теперь t-ownaaa жив с ненулевым qlen=1000.
    let mut own = tunnel_json("t-ownaaa", "WARP", "162.159.192.1:2408", Some("freevpn"));
    own["interface"]["awg"]["qlen"] = json!(1000);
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

    // П. 9: Swap на собственный туннель с protocol=awg сохраняет qlen=1000 и применяет global AWG.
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
    let put = put_hits.recv().await.expect("PUT /tunnels/t-ownaaa");
    assert_eq!(put.body["interface"]["awg"]["qlen"], 1000, "swap awg обязан сохранить qlen");
    assert_eq!(put.body["interface"]["awg"]["jc"], 6);
    assert_eq!(put.body["interface"]["awg"]["jmin"], 40);
    assert_eq!(put.body["interface"]["awg"]["h1"], "1");
    assert_eq!(put.body["peer"]["endpoint"], "162.159.192.4:2408");

    // П. 9: Swap с protocol=wg также сохраняет qlen=1000.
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
    let put_wg = put_hits.recv().await.expect("PUT /tunnels/t-ownaaa wg");
    assert_eq!(put_wg.body["interface"]["awg"]["qlen"], 1000, "swap wg обязан сохранить qlen");
    assert_eq!(put_wg.body["interface"]["awg"]["jc"], 0);

    // П. 7: GET /targets отдаёт link.kernel ("opkgtun3"), а не link.ndms ("OpkgTun3").
    let (s_t, targets) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s_t, 200);
    assert!(targets["usedIpv4"].as_array().unwrap().contains(&json!("172.16.0.2")));
    for item in targets["targets"].as_array().unwrap() {
        assert_eq!(item["iface"], "opkgtun3", "iface должен быть link.kernel");
    }
    for src in targets["obfuscationSources"].as_array().unwrap() {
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

    // П. 4: сброс warpApiRoute в настройках немедленно снимает маршрут для последующего DELETE.
    let (s_clr, _) = h
        .post("/api/m/freevpn/config", &json!({"warpApiRoute": null}))
        .await;
    assert_eq!(s_clr, 200);

    // П. 3: в ядре остался orphan_own (без записи в tunnelAccounts), но t-ownaaa удалён -> delete 200!
    h.fake.rule("GET", "/tunnels", 200, json!([orphan_own]));
    let (s_del, del) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
    assert_eq!((s_del, del["deleted"].as_bool()), (200, Some(true)));
    let del_call = fs.calls().into_iter().last().unwrap();
    assert_eq!(del_call["method"], "DELETE");
    assert!(
        del_call.get("interface").is_none() || del_call["interface"].is_null(),
        "после сброса warpApiRoute запрос DELETE не должен привязываться к старому маршруту: {del_call}"
    );

    assert_eq!(m.stop().await, exit::OK);
}

// Тесты из замечаний: reuseAccount=false через HTTP, отказ ядра с откатом,
// неопределённый отказ (оба исхода + хвост pendingCreate без ложного 409) и
// восстановление после падения (включая переименованный туннель — п. 2).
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
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-ded001"}));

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
    assert_eq!(v1["tunnelId"], "t-ded001");
    assert_eq!(v1["name"], "WARP HEL");
    assert_eq!(v1["accountReused"], false);
    assert!(v1.get("warnings").is_none());
    let create_req = post_hits.recv().await.unwrap();
    assert_ne!(
        create_req.body["interface"]["privateKey"],
        primary.private_key,
        "при reuseAccount=false туннель получает отдельный ключ"
    );
    assert_eq!(create_req.body["backend"], "kernel");
    assert!(
        create_req.body.get("enabled").is_none(),
        "enabled в POST /tunnels не добавляется"
    );
    let (_st_s, st1) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st1["tunnelAccounts"][0]["tunnelId"], "t-ded001");
    assert_eq!(st1["tunnelAccounts"][0]["account"]["id"], "ded-1");
    assert_eq!(st1["tunnelAccounts"][0]["account"]["warpPlus"], true);

    // 2. Определённый отказ ядра (400) -> откат временной регистрации через DELETE /reg/ded-2.
    let tun1 = tunnel_json("t-ded001", "WARP HEL", "162.159.192.1:2408", Some("freevpn"));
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
    assert_eq!((s2, v2["code"].as_str()), (400, Some("freevpn.invalid_input")));
    assert!(
        fs.calls()
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/ded-2")),
        "при определённом отказе ядра временная регистрация должна быть снята"
    );

    // 3. Неопределённый отказ ядра (500), но туннель появился в ядре (переименованный пользователем — п. 2).
    let fake_amb = h.fake.clone();
    let tun1_amb = tun1.clone();
    h.fake.on("POST", "/tunnels", move |_| {
        let created_renamed =
            tunnel_json("t-ambig1", "Renamed Immediately", "1.2.3.4:51820", Some("freevpn"));
        fake_amb.rule("GET", "/tunnels", 200, json!([tun1_amb.clone(), created_renamed]));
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
    assert_eq!(v3["tunnelId"], "t-ambig1");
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

    // 4. Неопределённый отказ ядра (500), туннель НЕ появился -> откат DELETE;
    //    а затем 500 на POST и 500 на GET -> хвост pendingCreate сводится следующим POST /apply без 409!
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
    h2.fake.rule("GET", "/tunnels", 200, json!([]));
    h2.fake.rule(
        "POST",
        "/tunnels",
        500,
        json!({"code": "internal", "message": "boom"}),
    );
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

    // Отказ POST 500 + GET 500 -> pendingCreate остаётся, но следующий /apply сводит его без 409.
    let fake_down = h2.fake.clone();
    let break_get_once = Arc::new(AtomicBool::new(true));
    h2.fake.on("POST", "/tunnels", move |_| {
        if break_get_once.swap(false, Ordering::SeqCst) {
            fake_down.rule(
                "GET",
                "/tunnels",
                500,
                json!({"code": "internal", "message": "still down"}),
            );
        }
    });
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

    // Ядро ожило (туннель так и не создался): следующее /apply сводит хвост amb-2 без ложного 409.
    h2.fake.rule("GET", "/tunnels", 200, json!([]));
    h2.fake.rule("POST", "/tunnels", 201, json!({"id": "t-rec003"}));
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
    assert_eq!(v6["tunnelId"], "t-rec003");
    assert!(
        del_amb2_rx.recv().await.is_some(),
        "брошенный хвост amb-2 должен сняться при сведении"
    );
    assert_eq!(m2.stop().await, exit::OK);
    assert!(
        fs2.calls()
            .iter()
            .any(|c| c["method"] == "DELETE" && c["url"].as_str().unwrap().ends_with("/reg/amb-2")),
        "брошенный хвост amb-2 должен сняться при сведении"
    );

    // 5. Восстановление после падения (старт модуля с pendingCreate на диске):
    //    Подслучай A: туннель был создан до падения и переименован пользователем (п. 2).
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
                tunnel_mode: TargetMode::Kernel,
                account: crashed_acct,
                temp_created: true,
            }),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h3.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([
            tunnel_json("t-oldaaa", "Old", "162.159.192.1:2408", Some("freevpn")),
            tunnel_json("t-renamd", "User Renamed It", "198.51.100.9:51820", Some("freevpn")),
        ]),
    );
    let m3 = h3.started().await;
    let (_s, st3) = h3.get("/api/m/freevpn/state").await;
    assert!(st3["owned"].as_array().unwrap().contains(&json!("t-renamd")));
    assert_eq!(st3["tunnelAccounts"][0]["tunnelId"], "t-renamd");
    assert_eq!(st3["tunnelAccounts"][0]["account"]["id"], "crash-ok");
    assert!(
        tap_c.rx.try_recv().is_err(),
        "переименованный созданный туннель не должен считаться брошенным"
    );
    assert_eq!(m3.stop().await, exit::OK);

    //    Подслучай B: туннеля в ядре нет -> брошенная регистрация снимается после POST /ready.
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
                tunnel_mode: TargetMode::Kernel,
                account: sample_acct("crash-lost", "tok-lost", [65u8; 32]),
                temp_created: true,
            }),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h4.fake.rule("GET", "/tunnels", 200, json!([]));
    let m4 = h4.started().await;
    let del_req = tap_a.next_request().await;
    assert_eq!(del_req["method"], "DELETE");
    assert!(del_req["url"].as_str().unwrap().ends_with("/reg/crash-lost"));
    assert_eq!(m4.stop().await, exit::OK);
}

// П. 1: обрыв HTTP-соединения клиентом во время запроса к Cloudflare НЕ прерывает
// регистрацию и создание туннеля — задачи в tokio::spawn доводят запись до конца.
#[tokio::test]
async fn freevpn_client_disconnect_completes_mutations() {
    let mut h = H::new("fv-disconn").await;
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let reg_n = Arc::new(AtomicUsize::new(0));
    let reg_n_in = reg_n.clone();

    let _fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("").to_owned();
        let _ = entered_tx.send(url);
        let _ = release_rx.lock().unwrap().recv();
        let n = reg_n_in.fetch_add(1, Ordering::Relaxed) + 1;
        (200, reg_ok_json(&format!("surv-{n}"), &format!("tok-s{n}")))
    });

    h.fake.rule("GET", "/tunnels", 200, json!([]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-survv1"}));
    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    wait_event_reason(&mut events_rx, "ready").await;

    // 1. Обрыв POST /account/register: клиент закрывает сокет до ответа Cloudflare.
    let sock1 = h.send_and_hold("/api/m/freevpn/account/register", &json!({})).await;
    let u1 = entered_rx.recv().await.unwrap();
    assert!(u1.ends_with("/reg"));
    drop(sock1); // Закрытая вкладка!
    release_tx.send(()).unwrap();
    wait_event_reason(&mut events_rx, "account_registered").await;

    let (s_st, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(s_st, 200);
    assert_eq!(st["account"]["id"], "surv-1");
    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk.account.unwrap().token, "tok-s1");

    // 2. Обрыв POST /apply (create, reuseAccount=false): клиент закрывает сокет во время POST /reg.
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
    let u2 = entered_rx.recv().await.unwrap();
    assert!(u2.ends_with("/reg"));
    drop(sock2); // Обрыв клиента!
    release_tx.send(()).unwrap();
    wait_event_reason(&mut events_rx, "apply_create").await;

    let (_, st2) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st2["owned"], json!(["t-survv1"]));
    assert_eq!(st2["tunnelAccounts"][0]["account"]["id"], "surv-2");

    // Следующий POST /apply работает штатно и НЕ отвечает 409.
    h.fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([tunnel_json("t-survv1", "WARP", "162.159.192.1:2408", Some("freevpn"))]),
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

// П. 1 и П. 5 (реальный рабочий путь, без подделки):
// - во время реального POST /apply (reuseAccount=false), держащего op_lock:
//   * POST /export отвечает 200 немедленно (не ждёт op_lock);
//   * поток /events принимает >64 событий TunnelChanged без блокировки;
//   * фоновый converge дожидается op_lock и не считает создаваемый туннель брошенным.
#[tokio::test]
async fn freevpn_converge_waits_for_op_lock_without_blocking_events() {
    let mut h = H::new("fv-real-oplock").await;
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<String>();
    let (release_tx, release_rx) = std::sync::mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));

    let fs = FetchServer::install(&mut h, move |req| {
        let method = req["method"].as_str().unwrap_or("");
        let _ = entered_tx.send(method.to_owned());
        if method == "POST" {
            let _ = release_rx.lock().unwrap().recv();
            (200, reg_ok_json("in-flight-1", "tok-flight"))
        } else {
            (204, String::new())
        }
    });

    std::fs::write(
        h.data(),
        serde_json::to_vec_pretty(&ModuleData {
            account: Some(sample_acct("prim-op", "tok-op", [71u8; 32])),
            ..ModuleData::default()
        })
        .unwrap(),
    )
    .unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let fake_after_create = h.fake.clone();
    h.fake.on("POST", "/tunnels", move |_| {
        fake_after_create.rule(
            "GET",
            "/tunnels",
            200,
            json!([tunnel_json("t-newaaa", "WARP", "162.159.192.1:2408", Some("freevpn"))]),
        );
    });
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-newaaa"}));

    let mut events_rx = h.hits("POST", "/events");
    let m = h.started().await;
    wait_event_reason(&mut events_rx, "ready").await;

    // Стартуем реальное создание туннеля в фоне — оно возьмёт op_lock и остановится на POST /reg.
    let sock_path = h.sock();
    let create_task = tokio::spawn(async move {
        let s = tokio::net::UnixStream::connect(sock_path).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
            .await
            .unwrap();
        tokio::spawn(conn);
        let body = json!({
            "action": "create",
            "endpoint": "162.159.192.1:2408",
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
    });

    assert_eq!(entered_rx.recv().await.as_deref(), Some("POST"));

    // П. 5: пока op_lock занят, /export обязан ответить немедленно без ожидания op_lock.
    let (s_exp, exp) = h
        .post(
            "/api/m/freevpn/export",
            &json!({"endpoint": "162.159.192.1:2408", "colo": "HEL"}),
        )
        .await;
    assert_eq!(s_exp, 200);
    assert_eq!(exp["filename"], "warp-hel.conf");

    // П. 5: шлём 70 событий TunnelChanged, пока op_lock занят — цикл чтения /events не блокируется.
    for _ in 0..70 {
        h.fake.emit(CoreEvent::TunnelChanged {
            id: "t-newaaa".parse::<TunnelId>().unwrap(),
        });
    }

    // Отпускаем POST /reg -> туннель создаётся, op_lock освобождается, converge завершается.
    release_tx.send(()).unwrap();
    let (s_cr, v_cr) = create_task.await.unwrap();
    assert_eq!(s_cr, 200);
    assert_eq!(v_cr["tunnelId"], "t-newaaa");

    wait_event_reason(&mut events_rx, "tunnel_changed").await;

    let (_s, st) = h.get("/api/m/freevpn/state").await;
    assert_eq!(st["owned"], json!(["t-newaaa"]));
    assert_eq!(st["tunnelAccounts"][0]["account"]["id"], "in-flight-1");
    assert!(
        fs.calls().iter().all(|c| c["method"] != "DELETE"),
        "живой созданный аккаунт не должен сниматься"
    );

    assert_eq!(m.stop().await, exit::OK);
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

// Манифест валиден и совпадает с кодом (без UI-маршрутов и меню); прямых println!/eprintln!/dbg! нет.
#[test]
fn freevpn_manifest_matches_code_and_logs_only_via_log() {
    let raw = include_bytes!("../manifest.json");
    let m = Manifest::parse(&stamp(raw, VERSION).unwrap()).unwrap();
    assert_eq!(m.name.as_str(), NAME);
    assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
    assert!(m.executors.is_empty());
    assert_eq!(m.resources, [RESOURCE_STATE]);
    assert!(m.streams.is_empty());
    assert!(m.menu.is_empty());
    assert!(m.ui.routes.is_empty());
    assert_eq!(
        m.capabilities,
        [Capability::TunnelsRead, Capability::TunnelsWrite]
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
            } else if p.extension().is_some_and(|e| e == "rs") && !p.ends_with("log.rs") {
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
    assert!(files >= 11);
}
