//! Интеграционные тесты запускаемого модуля `freevpn` с реальным `FakeCore` и Unix-сокетом
//! (MODULES.md §0–§5, пункты 1, 2, 4, 6, 7, 18–21).

use std::collections::HashMap;
use std::fs::OpenOptions;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::api::RESOURCE_STATE;
use awgm_mod_freevpn::data::{DATA_SCHEMA_VERSION, ModuleData};
use awgm_mod_freevpn::module::{NAME, run};
use awgm_mod_freevpn::warp::{TargetMode, TokenOrigin, TunnelAccount, WARP_PEER_PUBLIC_KEY, WarpAccount};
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
        api_route: None,
    }
}

fn has_error(lines: &[String], parts: &[&str]) -> bool {
    lines
        .iter()
        .any(|l| l.starts_with("E ") && parts.iter().all(|p| l.contains(p)))
}

// B1, B7: порядок старта (старый сокет снят, 0600, /events -> /tunnels -> /ready),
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

// B8: битый или более новый файл данных -> выход 78, файл не тронут, к ядру не подключается.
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

// B9, B10, B6: неверная версия ядра -> 409; ready 409 -> 78; ready 500 -> 75; CoreGone -> 75.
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

// Пункты 1 и 2: стартовое сведение снимает устаревшие регистрации строго ПОСЛЕ POST /ready,
// а событие tunnel.deleted снимает регистрацию выделенного туннеля и НЕ трогает основной слот.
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

    // На старте в ядре живы только t-aaaaaa и t-aaaaab (t-stalea удалён до старта).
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

    // 1. Устаревшая регистрация t-stalea снимается ПОСЛЕ ready!
    let req1 = tap.next_request().await;
    assert!(
        ready_seen.load(Ordering::SeqCst),
        "запрос к Cloudflare не должен уходить до POST /ready"
    );
    assert_eq!(req1["method"], "DELETE");
    assert_eq!(req1["url"], "https://api.devices.cloudflare.com/v0a4005/reg/stale-gone");

    // 2. Событие tunnel.deleted для выделенного туннеля снимает его регистрацию.
    let mut events_rx = h.hits("POST", "/events");
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-aaaaaa".parse::<TunnelId>().unwrap(),
    });
    let req2 = tap.next_request().await;
    assert_eq!(req2["method"], "DELETE");
    assert_eq!(req2["url"], "https://api.devices.cloudflare.com/v0a4005/reg/ded-del");

    // 3. Событие tunnel.deleted для туннеля на ключе основного слота НЕ трогает основной слот.
    h.fake.emit(CoreEvent::TunnelDeleted {
        id: "t-aaaaab".parse::<TunnelId>().unwrap(),
    });
    // Ждём публикации события tunnel_deleted (гарантирует завершение handle_tunnel_deleted).
    loop {
        let ev = events_rx.recv().await.unwrap();
        if ev.body["reason"] == "tunnel_deleted" {
            let (_s, st) = h.get("/api/m/freevpn/state").await;
            if st["owned"].as_array().unwrap().is_empty() {
                break;
            }
        }
    }

    let (status, state) = h.get("/api/m/freevpn/state").await;
    assert_eq!(status, 200);
    assert_eq!(state["account"]["id"], "primary-keep");
    assert_eq!(state["owned"], json!([]));
    assert_eq!(state["tunnelAccounts"], json!([]));
    assert!(tap.rx.try_recv().is_err(), "основной слот не должен сниматься");

    assert_eq!(m.stop().await, exit::OK);
}

// Сквозной HTTP API WARP: state, targets, частичный config (п. 4), импорт с токеном (п. 7),
// address, apply create (reuse) + второй reuse 409, apply swap + чужой 403, export, delete.
#[tokio::test]
async fn freevpn_http_api_end_to_end_warp() {
    let mut h = H::new("fv-e2e").await;
    h.install_fake_fetch(
        "#!/bin/sh\nread -r line\ncase \"$line\" in\n  *'\"method\":\"PUT\"'*) printf '{\"status\":200,\"headers\":{}}\\n{}\\n' ;;\n  *'\"method\":\"GET\"'*) printf '{\"status\":200,\"headers\":{}}\\n{\"account_type\":\"unlimited\",\"warp_plus\":true,\"quota\":100}\\n' ;;\n  *'\"method\":\"DELETE\"'*) printf '{\"status\":204,\"headers\":{}}\\n' ;;\n  *) printf '{\"status\":200,\"headers\":{}}\\n{}\\n' ;;\nesac\n",
    );
    let foreign = tunnel_json("t-forgn2", "Foreign WARP", "162.159.192.9:2408", None);
    h.fake.rule("GET", "/tunnels", 200, json!([foreign.clone()]));
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-ownaaa"}));
    h.fake.rule("PUT", "/tunnels/t-ownaaa", 204, Value::Null);

    let m = h.started().await;

    let (s, st) = h.get("/api/m/freevpn/status").await;
    assert_eq!((s, st["module"].as_str(), st["ready"].as_bool()), (200, Some("freevpn"), Some(true)));

    // Частичный POST /config (п. 4) и отказ на неподдерживаемый профиль сигнатуры (п. 6).
    let (s_bad, v_bad) = h
        .post("/api/m/freevpn/config", &json!({"awg": {"signatureProfile": "quic_initial"}}))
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

    // Импорт аккаунта с токеном -> лицензия доступна (п. 7).
    let (priv_k, _pub_k) = awgm_mod_freevpn::warp::keypair_from_secret_bytes([41u8; 32]);
    let import_json = json!({
        "id": "imp-e2e",
        "token": "tok-e2e",
        "privateKey": priv_k
    })
    .to_string();
    let (s_imp, imp) = h
        .post("/api/m/freevpn/account/import", &json!({"raw": import_json}))
        .await;
    assert_eq!(s_imp, 200);
    assert_eq!(imp["hasToken"], true);
    assert_eq!(imp["tokenOrigin"], "official");

    let (s_lic, lic) = h
        .post("/api/m/freevpn/account/license", &json!({"license": "WARP-PLUS-KEY"}))
        .await;
    assert_eq!(s_lic, 200);
    assert_eq!(lic["warpPlus"], true);

    // Создание туннеля с reuseAccount=true.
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

    // Обновляем список туннелей в фейке: теперь t-ownaaa жив.
    let own = tunnel_json("t-ownaaa", "WARP", "162.159.192.1:2408", Some("freevpn"));
    h.fake.rule("GET", "/tunnels", 200, json!([foreign, own]));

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

    // Swap на собственный туннель -> 200; protocol=awg без явного awg обязан применить
    // глобальную маскировку (п. 6, регрессия: interface.awg в PUT /tunnels/{id}).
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
    assert_eq!(
        put.body["interface"]["awg"]["jc"], 6,
        "swap с protocol=awg должен применить глобальные параметры AWG"
    );
    assert_eq!(put.body["interface"]["awg"]["jmin"], 40);
    assert_eq!(put.body["interface"]["awg"]["h1"], "1");
    assert_eq!(put.body["peer"]["endpoint"], "162.159.192.4:2408");

    // GET /targets включает usedIpv4 и owned.
    let (s_t, targets) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(s_t, 200);
    assert!(targets["usedIpv4"].as_array().unwrap().contains(&json!("172.16.0.2")));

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

    // Удаляем собственный туннель в ядре и удаляем аккаунт -> 200.
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let (s_del, del) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
    assert_eq!((s_del, del["deleted"].as_bool()), (200, Some(true)));

    assert_eq!(m.stop().await, exit::OK);
}

// Пункт 1: converge берёт op_lock и не считает незавершённое создание брошенным,
// пока идёт конкурентная операция создания туннеля.
#[tokio::test]
async fn freevpn_item1_converge_waits_for_op_lock() {
    use awgm_mod_freevpn::api::St;
    use awgm_mod_freevpn::data::{PENDING_CREATE_PREFIX, PendingCreateAccount, PendingOpKind, PendingTunnelOp};
    use awgm_mod_freevpn::fetch::FetchClient;
    use awgm_mod_freevpn::module::converge;
    use awgm_proto::core::Core;

    let d = TmpDir::new("fv-oplock");
    std::fs::create_dir(d.join("data")).unwrap();
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let core = Core::new(d.join("c.sock"), NAME.parse().unwrap());
    let store = awgm_store::load::<ModuleData>(d.join("data/freevpn.json"), DATA_SCHEMA_VERSION, |_| {}).unwrap();
    let st = St::new(store, core.clone(), Arc::new(AtomicBool::new(true)), FetchClient::new(None, None));

    let temp_acct = sample_acct("in-flight-1", "tok-flight", [51u8; 32]);
    let pending_id = format!("{PENDING_CREATE_PREFIX}abc");
    let op = PendingTunnelOp {
        kind: PendingOpKind::WarpCreate,
        target_mode: TargetMode::Kernel,
        target_id: pending_id.clone(),
        old_endpoint: String::new(),
        target_endpoint: "162.159.192.1:2408".into(),
        target_peer_public_key: WARP_PEER_PUBLIC_KEY.into(),
        target_name: "WARP".into(),
        started_at_unix: 100,
        tunnel_applied: false,
    };
    let op_ins = op.clone();
    let pid_ins = pending_id.clone();
    let acct_ins = temp_acct.clone();

    // Захватываем op_lock, как это делает warp_create во время POST /tunnels.
    let guard = st.lock_op().await;
    st.update(move |d| {
        d.try_insert_pending_op(op_ins)?;
        d.upsert_pending_create_account(PendingCreateAccount {
            pending_id: pid_ins,
            tunnel_mode: TargetMode::Kernel,
            account: acct_ins,
            temp_created: true,
        });
        Ok(())
    })
    .await
    .unwrap();

    // В ядре туннеля ещё нет (POST /tunnels в полёте), но converge стартует параллельно.
    fake.rule("GET", "/tunnels", 200, json!([]));
    let core_c = core.clone();
    let st_c = st.clone();
    let conv_task = tokio::spawn(async move { converge(&core_c, &st_c).await });
    tokio::task::yield_now().await;
    assert!(!conv_task.is_finished(), "converge обязан ждать op_lock");

    // Теперь POST /tunnels завершился: туннель появился в ядре, маркер снят, op_lock отпущен.
    fake.rule(
        "GET",
        "/tunnels",
        200,
        json!([tunnel_json("t-newaaa", "WARP", "162.159.192.1:2408", Some("freevpn"))]),
    );
    st.update(move |d| {
        d.clear_matching_pending_op(&op);
        d.take_pending_create_account(&pending_id);
        d.mark_owned("t-newaaa".into());
        d.tunnel_accounts.push(TunnelAccount {
            tunnel_mode: TargetMode::Kernel,
            tunnel_id: "t-newaaa".into(),
            account: temp_acct,
        });
        Ok(())
    })
    .await
    .unwrap();
    drop(guard);

    let outcome = conv_task.await.unwrap().unwrap();
    assert!(outcome.retired.is_empty(), "живой созданный аккаунт не должен сниматься");
    assert_eq!(st.data().owned, vec!["t-newaaa".to_owned()]);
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

// Манифест валиден и совпадает с кодом; прямых println!/eprintln!/dbg! в src/ нет.
#[test]
fn freevpn_manifest_matches_code_and_logs_only_via_log() {
    let raw = include_bytes!("../manifest.json");
    let m = Manifest::parse(&stamp(raw, VERSION).unwrap()).unwrap();
    assert_eq!(m.name.as_str(), NAME);
    assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
    assert!(m.executors.is_empty());
    assert_eq!(m.resources, [RESOURCE_STATE]);
    assert!(m.streams.is_empty());
    assert_eq!(m.capabilities, [Capability::TunnelsRead, Capability::TunnelsWrite]);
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
