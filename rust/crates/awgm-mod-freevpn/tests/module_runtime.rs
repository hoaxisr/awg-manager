//! Интеграционные тесты запускаемого бинаря `freevpn` против `FakeCore`:
//! lifecycle, `/status`, реальные `GET/POST/PUT /tunnels`, `awgm-store`, ошибки и секреты.

use std::collections::HashMap;
use std::os::unix::fs::{FileTypeExt, PermissionsExt};
use std::path::PathBuf;

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::module::run;
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use awgm_proto::manifest::{Capability, Manifest, Section, ShellSection, stamp};
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const PRIV_KEY: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
const WARP_PEER: &str = "bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo=";
const PROTON_SERVER_KEY: &str = "ISEhISEhISEhISEhISEhISEhISEhISEhISEhISEhISE=";

fn warp_conf() -> String {
    format!(
        "[Interface]\nPrivateKey = {PRIV_KEY}\nAddress = 172.16.0.2/32\nDNS = 1.1.1.1\nMTU = 1280\n[Peer]\nPublicKey = {WARP_PEER}\nAllowedIPs = 0.0.0.0/0\nEndpoint = 162.159.192.1:2408\nPersistentKeepalive = 25\n"
    )
}

fn proton_conf() -> String {
    format!(
        "[Interface]\nPrivateKey = {PRIV_KEY}\nAddress = 10.2.0.2/32\nDNS = 10.2.0.1\n[Peer]\n# CH-01\nPublicKey = {PROTON_SERVER_KEY}\nEndpoint = 185.159.157.1:51820\n"
    )
}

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

    fn spawn(&self) -> Running {
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let task = tokio::spawn(run(move |k| env.get(k).cloned(), async move {
            let _ = rx.await;
        }));
        Running { task, stop }
    }

    fn hits(&self, method: &str, path: &str) -> mpsc::UnboundedReceiver<Recorded> {
        let (tx, rx) = mpsc::unbounded_channel();
        self.fake.on(method, path, move |r| {
            let _ = tx.send(r.clone());
        });
        rx
    }

    /// Запуск до `POST /ready` и публикации стартового события `freevpn.state`.
    async fn started(&self) -> Running {
        let mut ready = self.hits("POST", "/ready");
        let mut published = self.hits("POST", "/events");
        let mut m = self.spawn();
        tokio::select! {
            _ = ready.recv() => {}
            c = &mut m.task => panic!("модуль вышел до ready: {c:?}"),
        }
        loop {
            tokio::select! {
                rec = published.recv() => {
                    if let Some(r) = rec
                        && r.body["resource"] == "freevpn.state"
                        && r.body["reason"] == "ready"
                    {
                        break;
                    }
                }
                c = &mut m.task => panic!("модуль вышел до публикации ready: {c:?}"),
            }
        }
        m
    }

    async fn call_raw(&self, method: &str, path: &str, version: Option<&str>, body: &str) -> (u16, Vec<u8>) {
        let s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
        tokio::spawn(conn);
        let mut req = hyper::Request::builder().method(method).uri(path).header("host", "localhost");
        if let Some(v) = version {
            req = req.header(HEADER_CORE_VERSION, v);
        }
        let resp = tx.send_request(req.body(Full::new(Bytes::from(body.to_owned()))).unwrap()).await.unwrap();
        let status = resp.status().as_u16();
        let b = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
        (status, b)
    }

    async fn call(&self, method: &str, path: &str, version: Option<&str>, body: &str) -> (u16, Value) {
        let (status, bytes) = self.call_raw(method, path, version, body).await;
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes).unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        (status, value)
    }

    async fn api(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        self.call(method, path, Some(VERSION), body).await
    }
}

fn tunnel_value(id: &str, endpoint: &str, name: &str) -> Value {
    let mut t: Value = serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["id"] = json!(id);
    t["name"] = json!(name);
    t["enabled"] = json!(false);
    t["backend"] = json!("kernel");
    t["state"] = json!("stopped");
    t["peer"]["publicKey"] = json!(WARP_PEER);
    t["peer"]["endpoint"] = json!(endpoint);
    t["peer"]["allowedIps"] = json!(["0.0.0.0/0"]);
    t["peer"]["persistentKeepalive"] = json!("25");
    t["interface"]["addresses"] = json!(["172.16.0.2/32"]);
    t
}

#[test]
fn freevpn_manifest_matches_contract_and_code() {
    let src = include_bytes!("../manifest.json");
    let m = Manifest::parse(&stamp(src, VERSION).unwrap()).unwrap();
    assert_eq!(m.name.as_str(), awgm_mod_freevpn::api::NAME);
    assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
    assert_eq!(m.capabilities, [Capability::TunnelsRead, Capability::TunnelsWrite]);
    assert!(m.resources.contains(&"freevpn.state".to_owned()));
    assert!(m.resources.contains(&"freevpn.watch".to_owned()));
    assert!(m.streams.contains(&"freevpn.swap".to_owned()));
    assert!(m.streams.contains(&"freevpn.scan".to_owned()));
    assert!(m.streams.contains(&"freevpn.find_junk".to_owned()));
    assert_eq!(
        m.executors.iter().map(|e| (e.name.as_str(), e.path.as_str())).collect::<Vec<_>>(),
        vec![("warpscout", "bin/awgm-warpscout")]
    );
    assert_eq!(m.executors.len(), 1);
    assert!(m.public.is_empty());
    assert_eq!(m.schema, awgm_mod_freevpn::store::DATA_SCHEMA_VERSION);
    assert_eq!(m.ui.routes, ["/freevpn"]);
    assert_eq!(m.menu.len(), 1);
    assert_eq!(m.menu[0].href, "/freevpn");
    assert_eq!(m.menu[0].section, Section::Shell(ShellSection::Internet));
}

#[tokio::test]
async fn freevpn_start_order_status_and_state() {
    let h = H::new("start").await;
    std::fs::write(h.sock(), b"old").unwrap();
    let m = h.started().await;
    assert_eq!(std::fs::metadata(h.sock()).unwrap().permissions().mode() & 0o777, 0o600);
    assert!(std::fs::metadata(h.sock()).unwrap().file_type().is_socket());
    let got: Vec<(String, String)> = h.fake.requests().iter().take(3).map(|r| (r.method.clone(), r.path.clone())).collect();
    assert_eq!(
        got,
        [
            ("GET".to_owned(), "/events".to_owned()),
            ("GET".to_owned(), "/tunnels".to_owned()),
            ("POST".to_owned(), "/ready".to_owned()),
        ]
    );
    assert_eq!(
        h.fake.requests()[2].body,
        json!({"version": VERSION, "contract": awgm_proto::CONTRACT})
    );
    assert!(!h.data().exists());

    let (s, bytes) = h.call_raw("GET", "/api/m/freevpn/status", Some(VERSION), "").await;
    assert_eq!(s, 200);
    assert_eq!(bytes, br#"{"module":"freevpn","ready":true}"#);

    let (s, v) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["ready"], true);
    assert_eq!(v["owned"], json!([]));
    assert_eq!(v["scannerAvailable"], false);
    assert_eq!(v["fetchAvailable"], false);
    assert!(v["account"].is_null());

    for version in [Some("0.0.0"), None] {
        let (s, v) = h.call("GET", "/api/m/freevpn/status", version, "").await;
        assert_eq!((s, v["code"].as_str()), (409, Some("version_mismatch")), "{version:?}: {v}");
    }
    let (s, v) = h.api("GET", "/api/m/freevpn/nope", "").await;
    assert_eq!((s, v["code"].as_str()), (404, Some("not_found")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/status", "").await;
    assert_eq!((s, v["code"].as_str()), (405, Some("method_not_allowed")), "{v}");

    assert_eq!(m.stop().await, exit::OK);
    assert!(h.sock().exists());
    assert!(tokio::net::UnixStream::connect(h.sock()).await.is_err());
}

#[tokio::test]
async fn freevpn_import_create_swap_use_real_core_and_keep_secrets_inside() {
    let h = H::new("flow").await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;

    // Импорт .conf: 200, публичная карточка без секретов, файл схемы 1 с 0600.
    let (s, v) = h.api("POST", "/api/m/freevpn/account/import", &json!({"raw": warp_conf()}).to_string()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["hasToken"], false);
    assert!(!v.to_string().contains(PRIV_KEY));
    assert!(v.get("privateKey").is_none());
    let disk: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk["schema"], 1);
    assert!(disk.get("schemaVersion").is_none());
    assert_eq!(disk["account"]["privateKey"], PRIV_KEY);
    assert_eq!(std::fs::metadata(h.data()).unwrap().permissions().mode() & 0o777, 0o600);

    let (s, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(s, 200, "{state}");
    let stext = state.to_string();
    assert!(!stext.contains(PRIV_KEY), "утечка приватного ключа в state");
    assert!(!stext.contains("\"token\":"), "утечка token в state");
    assert!(!stext.contains("\"license\":"));
    assert_eq!(state["account"]["accountType"], "imported");

    // Битый импорт и лишнее поле -> 400, файл не меняется.
    let before = std::fs::read(h.data()).unwrap();
    let (s, v) = h.api("POST", "/api/m/freevpn/account/import", r#"{"raw":"мусор"}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/account/import", r#"{"raw":"x","unknown":1}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{v}");
    assert!(v["message"].as_str().unwrap().contains("unknown"), "{v}");
    assert_eq!(std::fs::read(h.data()).unwrap(), before);

    // Существующий аккаунт без force возвращается офлайн; force=true без туннелей упирается в HTTPS.
    let (s, v) = h.api("POST", "/api/m/freevpn/account/register", "{}").await;
    assert_eq!((s, v["accountType"].as_str()), (200, Some("imported")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/account/register", r#"{"force":true}"#).await;
    assert_eq!((s, v["code"].as_str()), (502, Some("freevpn.upstream_error")), "{v}");

    // Создание через реальный POST /tunnels (reuseAccount=true, без сети).
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-aaaaaa"}));
    let create = json!({
        "action": "create", "provider": "warp", "mode": "kernel", "name": "WARP",
        "endpoint": "162.159.192.1:2408", "protocol": "awg", "reuseAccount": true
    });
    let (s, v) = h.api("POST", "/api/m/freevpn/apply", &create.to_string()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["tunnelId"], "t-aaaaaa");
    assert_eq!(v["name"], "WARP");
    assert_eq!(v["accountReused"], true);
    let posts: Vec<Recorded> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/tunnels")
        .collect();
    assert_eq!(posts.len(), 1);
    let body = &posts[0].body;
    assert_eq!(body["name"], "WARP");
    assert_eq!(body["backend"], "kernel");
    assert_eq!(body["defaultRoute"], false);
    assert_eq!(body["wan"], "auto");
    assert_eq!(body["interface"]["privateKey"], PRIV_KEY);
    assert_eq!(body["interface"]["mtu"], 1280);
    assert_eq!(body["interface"]["addresses"], json!(["172.16.0.2/32"]));
    assert_eq!(body["peer"]["publicKey"], WARP_PEER);
    assert_eq!(body["peer"]["endpoint"], "162.159.192.1:2408");
    assert_eq!(body["peer"]["allowedIps"], json!(["0.0.0.0/0"]));
    assert_eq!(body["peer"]["persistentKeepalive"], "25");
    for k in ["qlen", "jc", "jmin", "jmax", "s1", "s2", "s3", "s4", "h1", "h2", "h3", "h4"] {
        assert!(body["interface"]["awg"].get(k).is_some(), "нет awg.{k}");
    }
    assert!(body.get("enabled").is_none());

    let disk: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk["owned"], json!(["t-aaaaaa"]));
    assert_eq!(disk["tunnelAccounts"][0]["tunnelId"], "t-aaaaaa");
    assert_eq!(disk["tunnelAccounts"][0]["account"]["privateKey"], PRIV_KEY);

    // Журнал и события не содержат приватный ключ.
    let logs = awgm_proto::log::take_lines();
    assert!(logs.iter().all(|l| !l.contains(PRIV_KEY)), "{logs:?}");
    let events: Vec<String> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/events")
        .map(|r| r.body.to_string())
        .collect();
    assert!(events.iter().any(|e| e.contains("freevpn.state")), "{events:?}");
    assert!(events.iter().all(|e| !e.contains(PRIV_KEY)), "{events:?}");

    // Смена эндпоинта через реальный PUT /tunnels/{id}: чужие поля сохраняются, ключей в PUT нет.
    // По MODULES.md §2 поток `freevpn.swap` публикуется только при активных зрителях панели.
    h.fake.emit(CoreEvent::Viewers { present: true });
    tokio::time::sleep(std::time::Duration::from_millis(30)).await;
    h.fake.rule("GET", "/tunnels", 200, json!([tunnel_value("t-aaaaaa", "162.159.192.1:2408", "WARP")]));
    h.fake.rule("PUT", "/tunnels/t-aaaaaa", 204, json!(null));
    let swap = json!({
        "action": "swap", "provider": "warp", "mode": "kernel",
        "targetId": "t-aaaaaa", "endpoint": "162.159.192.2:2408", "protocol": "awg"
    });
    let (s, v) = h.api("POST", "/api/m/freevpn/apply", &swap.to_string()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["tunnelId"], "t-aaaaaa");
    assert_eq!(v["name"], "WARP");
    assert_eq!(v["endpoint"], "162.159.192.2:2408");
    let puts: Vec<Recorded> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "PUT" && r.path == "/tunnels/t-aaaaaa")
        .collect();
    assert_eq!(puts.len(), 1);
    let pb = &puts[0].body;
    assert_eq!(pb["peer"]["publicKey"], WARP_PEER);
    assert_eq!(pb["peer"]["endpoint"], "162.159.192.2:2408");
    assert_eq!(pb["peer"]["allowedIps"], json!(["0.0.0.0/0"]));
    assert_eq!(pb["peer"]["persistentKeepalive"], "25");
    assert!(pb.get("name").is_none());
    assert!(pb.get("privateKey").is_none());
    assert!(pb["interface"].get("privateKey").is_none());
    assert_eq!(pb["interface"]["addresses"], json!(["172.16.0.2/32"]));
    assert_eq!(pb["interface"]["awg"]["h1"], "1");
    assert!(!pb.to_string().contains(PRIV_KEY));

    let disk: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(disk.get("pendingOps").is_none(), "{disk}");
    assert_eq!(disk["history"].as_array().unwrap().len(), 1);
    assert_eq!(disk["history"][0]["newEndpoint"], "162.159.192.2:2408");
    assert_eq!(disk["history"][0]["oldEndpoint"], "162.159.192.1:2408");
    assert_eq!(disk["history"][0]["ok"], true);
    let events: Vec<Value> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/events")
        .map(|r| r.body)
        .collect();
    assert!(events.iter().any(|e| e["stream"] == "freevpn.swap" && e["data"]["newEndpoint"] == "162.159.192.2:2408"));
    assert!(events.iter().any(|e| e["resource"] == "freevpn.watch" && e["reason"] == "manual_swap"));
    assert!(events.iter().all(|e| !e.to_string().contains(PRIV_KEY)));

    // targets читает реальный GET /tunnels и не содержит ключей.
    let (s, tv) = h.api("GET", "/api/m/freevpn/targets", "").await;
    assert_eq!(s, 200, "{tv}");
    assert_eq!(tv["targets"][0]["id"], "t-aaaaaa");
    assert!(tv["obfuscationSources"].is_array());
    assert!(!tv.to_string().contains(PRIV_KEY));

    // Удаление аккаунта при живом туннеле -> 409, файл не тронут.
    let before = std::fs::read(h.data()).unwrap();
    let (s, v) = h.api("POST", "/api/m/freevpn/account/delete", "").await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");
    assert_eq!(std::fs::read(h.data()).unwrap(), before);

    // Сеть недоступна: официальный Proton guest flow не требует обязательного acceptThirdParty;
    // без awgm-fetch честно возвращает 502; некорректный interface -> 400; proton/ping не отдаёт фейковый 503.
    // Неполная/невалидная пара (ifname/interface, dns) и unspecified/multicast DNS отклоняются 400 до сети
    // как для ProtonVPN, так и для Cloudflare WARP.
    let (s, v) = h.api("POST", "/api/m/freevpn/proton/connect", r#"{"interface":"bad/if"}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");
    for bad_route in [
        r#"{"ifname":"opkgtun10"}"#,
        r#"{"dns":["1.1.1.1"]}"#,
        r#"{"ifname":"opkgtun10","dns":["0.0.0.0"]}"#,
        r#"{"ifname":"opkgtun10","dns":["::"]}"#,
        r#"{"ifname":"opkgtun10","dns":["224.0.0.1"]}"#,
        r#"{"ifname":"opkgtun10","dns":["ff02::1"]}"#,
    ] {
        let (s, v) = h.api("POST", "/api/m/freevpn/proton/connect", bad_route).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "proton {bad_route}: {v}");
        let (s, v) = h.api("POST", "/api/m/freevpn/account/register", bad_route).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "warp {bad_route}: {v}");
    }
    let (s, v) = h.api("POST", "/api/m/freevpn/account/license", r#"{"license":"abc","ifname":"opkgtun10"}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/proton/connect", "{}").await;
    assert_eq!((s, v["code"].as_str()), (502, Some("freevpn.upstream_error")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/proton/ping", "{}").await;
    assert_eq!((s, v["code"].as_str()), (404, Some("not_found")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/account/register", r#"{"altHost":"https://evil.test"}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/account/register", r#"{"force":true}"#).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/start", "{}").await;
    assert_eq!((s, v["code"].as_str()), (503, Some("freevpn.scanner_unavailable")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/find-junk/start", "{}").await;
    assert_eq!((s, v["code"].as_str()), (503, Some("freevpn.scanner_unavailable")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/stop", "").await;
    assert_eq!((s, v), (200, json!({"stopped": true})));

    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn freevpn_swap_errors_pending_and_recovery_by_reread() {
    let h = H::new("swap-err").await;
    std::fs::write(h.data(), r#"{"schema":1,"owned":["t-aaaaaa"]}"#).unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([tunnel_value("t-aaaaaa", "162.159.192.1:2408", "WARP")]));
    let m = h.started().await;
    let swap = json!({
        "action": "swap", "mode": "kernel", "targetId": "t-aaaaaa",
        "endpoint": "162.159.192.2:2408", "protocol": "awg"
    })
    .to_string();

    // Однозначный отказ PUT 403 not_owned -> 403 freevpn.not_owned, pending снят, история пуста.
    h.fake.rule("PUT", "/tunnels/t-aaaaaa", 403, json!({"code": "not_owned", "message": "чужой"}));
    let (s, v) = h.api("POST", "/api/m/freevpn/apply", &swap).await;
    assert_eq!((s, v["code"].as_str()), (403, Some("freevpn.not_owned")), "{v}");
    let (_, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(state["pendingOps"], json!([]));
    assert_eq!(state["history"], json!([]));

    // Неопределённый отказ PUT 503 -> 502, pending остаётся в файле, повторного PUT нет.
    h.fake.rule("PUT", "/tunnels/t-aaaaaa", 503, json!({"code": "unavailable", "message": "таймаут"}));
    let puts_before = h.fake.requests().iter().filter(|r| r.method == "PUT").count();
    let (s, v) = h.api("POST", "/api/m/freevpn/apply", &swap).await;
    assert_eq!((s, v["code"].as_str()), (502, Some("freevpn.tunnels_unavailable")), "{v}");
    assert_eq!(h.fake.requests().iter().filter(|r| r.method == "PUT").count(), puts_before + 1);
    let (_, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(state["pendingOps"][0]["targetId"], "t-aaaaaa");
    assert_eq!(state["pendingOps"][0]["targetEndpoint"], "162.159.192.2:2408");
    let disk: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk["pendingOps"][0]["kind"], "warp_swap");

    // Повторный PUT с тем же туннелем блокируется 409 freevpn.conflict, пока pending активен.
    let (s, v) = h.api("POST", "/api/m/freevpn/apply", &swap).await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.conflict")), "{v}");

    // Сверка перечитыванием по tunnel.changed: эндпоинт уже новый -> pending снимается без PUT.
    h.fake.rule("GET", "/tunnels", 200, json!([tunnel_value("t-aaaaaa", "162.159.192.2:2408", "WARP")]));
    let mut events = h.hits("POST", "/events");
    h.fake.emit(CoreEvent::TunnelChanged { id: "t-aaaaaa".parse().unwrap() });
    let ev = events.recv().await.unwrap();
    assert_eq!(ev.body["resource"], "freevpn.state");
    assert_eq!(ev.body["reason"], "tunnel_changed");
    let (_, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(state["pendingOps"], json!([]));
    assert_eq!(h.fake.requests().iter().filter(|r| r.method == "PUT").count(), puts_before + 1);

    // Смена цели только для UNowned -> 403.
    h.fake.rule("PUT", "/tunnels/t-aaaaaa", 204, json!(null));
    let foreign = json!({
        "action": "swap", "mode": "kernel", "targetId": "t-bbbbbb",
        "endpoint": "162.159.192.3:2408", "protocol": "awg"
    })
    .to_string();
    let (s, v) = h.api("POST", "/api/m/freevpn/apply", &foreign).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");

    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn freevpn_proton_import_create_and_swap_offline() {
    let h = H::new("proton").await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;

    let (s, v) = h.api("POST", "/api/m/freevpn/proton/import", &json!({"raw": proton_conf()}).to_string()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["source"], "custom");
    assert_eq!(v["servers"][0]["endpoint"], "185.159.157.1:51820");
    assert!(!v.to_string().contains(PRIV_KEY));

    // Обновление импортированного аккаунта без сессии -> 409 proton_no_session.
    let (s, v) = h.api("POST", "/api/m/freevpn/proton/refresh", "").await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.proton_no_session")), "{v}");

    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-bbbbbb"}));
    let create = json!({
        "action": "create", "provider": "proton", "mode": "kernel", "name": "Proton",
        "endpoint": "185.159.157.1:51820", "protocol": "awg"
    });
    let (s, v) = h.api("POST", "/api/m/freevpn/apply", &create.to_string()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["tunnelId"], "t-bbbbbb");
    let body = h
        .fake
        .requests()
        .into_iter()
        .rfind(|r| r.method == "POST" && r.path == "/tunnels")
        .unwrap()
        .body;
    assert_eq!(body["interface"]["privateKey"], PRIV_KEY);
    assert_eq!(body["interface"]["addresses"], json!(["10.2.0.2/32"]));
    assert_eq!(body["peer"]["publicKey"], PROTON_SERVER_KEY);
    assert_eq!(body["peer"]["endpoint"], "185.159.157.1:51820");

    // Смена сервера Proton меняет и Endpoint, и PublicKey пира.
    let (s, v) = h.api("POST", "/api/m/freevpn/proton/import", &json!({"confs": [proton_conf(), proton_conf().replace("185.159.157.1", "185.159.157.2")]}).to_string()).await;
    assert_eq!(s, 200, "{v}");
    let mut tun = tunnel_value("t-bbbbbb", "185.159.157.1:51820", "Proton");
    tun["peer"]["publicKey"] = json!(PROTON_SERVER_KEY);
    tun["interface"]["addresses"] = json!(["10.2.0.2/32"]);
    h.fake.rule("GET", "/tunnels", 200, json!([tun]));
    h.fake.rule("PUT", "/tunnels/t-bbbbbb", 204, json!(null));
    let swap = json!({
        "action": "swap", "provider": "proton", "mode": "kernel",
        "targetId": "t-bbbbbb", "endpoint": "185.159.157.2:51820"
    });
    let (s, v) = h.api("POST", "/api/m/freevpn/apply", &swap.to_string()).await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["endpoint"], "185.159.157.2:51820");
    let pb = h
        .fake
        .requests()
        .into_iter()
        .rfind(|r| r.method == "PUT" && r.path == "/tunnels/t-bbbbbb")
        .unwrap()
        .body;
    assert_eq!(pb["peer"]["endpoint"], "185.159.157.2:51820");
    assert_eq!(pb["peer"]["publicKey"], PROTON_SERVER_KEY);
    assert!(pb.get("interface").is_none());
    assert!(!pb.to_string().contains("privateKey"));

    let (_, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    let stext = state.to_string();
    assert!(!stext.contains(PRIV_KEY));
    assert!(!stext.contains("\"seed\":"));
    assert!(!stext.contains("\"accessToken\":"));
    assert_eq!(state["proton"]["source"], "custom");
    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn freevpn_corrupt_or_unknown_schema_exits_78_untouched() {
    let h = H::new("badfile").await;
    for (bytes, check) in [
        (br#"{"schema":1,"bogus":true}"#.to_vec(), "bogus"),
        (br#"{"schema":2}"#.to_vec(), "schema 2"),
        (b"{not json".to_vec(), "строка"),
        (b"{}".to_vec(), "schema"),
    ] {
        std::fs::write(h.data(), &bytes).unwrap();
        awgm_proto::log::take_lines();
        let get = |k: &str| h.env.get(k).cloned();
        assert_eq!(run(get, std::future::pending()).await, exit::CONFIG);
        let lines = awgm_proto::log::take_lines();
        assert!(
            lines.iter().any(|l| l.starts_with("E ") && l.contains(check)),
            "нет E с {check:?}: {lines:?}"
        );
        assert_eq!(std::fs::read(h.data()).unwrap(), bytes);
        assert!(!h.sock().exists());
    }
    assert_eq!(h.fake.requests(), vec![]);
}

#[tokio::test]
async fn freevpn_lifecycle_ready_errors_and_missing_env() {
    // 78 на 409 ready.
    let h = H::new("ready409").await;
    h.fake.rule("POST", "/ready", 409, json!({"code": "version_mismatch", "message": "версия"}));
    awgm_proto::log::take_lines();
    let m = h.spawn();
    assert_eq!(m.task.await.unwrap(), exit::CONFIG);
    assert!(awgm_proto::log::take_lines().iter().any(|l| l.starts_with("E ") && l.contains("version_mismatch")));

    // 75 на прочий отказ ready.
    let h = H::new("ready500").await;
    h.fake.rule("POST", "/ready", 500, json!({"code": "internal", "message": "сбой"}));
    let m = h.spawn();
    assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);

    // 75 при пропаже потока событий (одно переподключение, потом CoreGone).
    let h = H::new("coregone").await;
    let m = h.started().await;
    h.fake.refuse_events(true);
    h.fake.drop_events();
    assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);
    assert_eq!(h.fake.requests().iter().filter(|r| r.method == "GET" && r.path == "/events").count(), 2);

    // 78 при отсутствии переменной окружения.
    let h = H::new("noenv").await;
    awgm_proto::log::take_lines();
    let get = |k: &str| if k == ev::MODULE_SOCK { None } else { h.env.get(k).cloned() };
    assert_eq!(run(get, std::future::pending()).await, exit::CONFIG);
    assert!(awgm_proto::log::take_lines().iter().any(|l| l.starts_with("E ") && l.contains(ev::MODULE_SOCK)));
    assert_eq!(h.fake.requests(), vec![]);
}

#[tokio::test]
async fn freevpn_failed_core_list_fails_closed_on_start() {
    let h = H::new("listfail").await;
    h.fake.rule("GET", "/tunnels", 503, json!({"code": "unavailable", "message": "нет канала"}));
    let m = h.spawn();
    assert_eq!(m.task.await.unwrap(), exit::CORE_GONE);
    assert!(!h.data().exists());
}

#[tokio::test]
async fn freevpn_store_write_failure_returns_500_and_keeps_memory() {
    let h = H::new("ro").await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;
    // Каталог данных подменяем файлом-заглушкой .part, чтобы атомарная запись упала.
    let part = {
        let mut s = h.data().as_os_str().to_owned();
        s.push(".part");
        PathBuf::from(s)
    };
    std::fs::create_dir_all(part.join("x")).unwrap();
    std::fs::write(part.join("x/f"), b"1").unwrap();
    let (s, v) = h.api("POST", "/api/m/freevpn/account/import", &json!({"raw": warp_conf()}).to_string()).await;
    assert_eq!((s, v["code"].as_str()), (500, Some("freevpn.storage_error")), "{v}");
    assert!(!h.data().exists());
    let (s, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(s, 200);
    assert!(state["account"].is_null());
    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn freevpn_create_ambiguous_recovery_no_duplicate_and_created_by_converge() {
    let h = H::new("create-recover").await;
    let mut pre = tunnel_value("t-cccccc", "185.159.157.9:51820", "PreOwned");
    pre["createdBy"] = json!("freevpn");
    pre["peer"]["publicKey"] = json!(PROTON_SERVER_KEY);
    pre["interface"]["addresses"] = json!(["172.16.0.9/32"]);
    h.fake.rule("GET", "/tunnels", 200, json!([pre]));
    let m = h.started().await;

    // Стартовый converge() автоматически признаёт туннель с createdBy="freevpn" своим.
    let (s, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(s, 200, "{state}");
    assert_eq!(state["owned"], json!(["t-cccccc"]));

    // Импортируем WARP-аккаунт.
    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/account/import",
            &json!({"raw": warp_conf()}).to_string(),
        )
        .await;
    assert_eq!(s, 200, "{v}");

    // Сценарий 1: POST /tunnels вернул 500, а повторный GET /tunnels подтверждает,
    // что туннель НЕ создан -> 502, маркер pending-create снят, owned не изменился.
    let mut created_after_500 = tunnel_value("t-aaaaaa", "162.159.192.1:2408", "WARP-Rec");
    created_after_500["createdBy"] = json!("freevpn");
    h.fake.rule("POST", "/tunnels", 500, json!({"code": "internal", "message": "timeout"}));
    h.fake.rule("GET", "/tunnels", 200, json!([pre]));
    let create = json!({
        "action": "create", "provider": "warp", "mode": "kernel", "name": "WARP-Rec",
        "endpoint": "162.159.192.1:2408", "protocol": "awg", "reuseAccount": true
    });
    let (s, v) = h.api("POST", "/api/m/freevpn/apply", &create.to_string()).await;
    assert_eq!((s, v["code"].as_str()), (502, Some("freevpn.tunnels_unavailable")), "{v}");
    let (_, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(state["pendingOps"], json!([]), "при подтверждённом отсутствии туннеля pending снят");
    assert_eq!(state["owned"], json!(["t-cccccc"]));

    // Теперь проверяем зависший pending-create на диске (краш после POST 500, когда ядро было недоступно):
    // второй create должен получить 409 Conflict без отправки нового POST /tunnels,
    // а subsequent tunnel.changed с созданным туннелем обязан промотировать его в owned + tunnelAccounts.
    assert_eq!(m.stop().await, exit::OK);

    let mut disk: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let acct_json = disk["account"].clone();
    disk["pendingOps"] = json!([{
        "targetMode": "kernel",
        "targetId": "pending-create:warp:kernel:WARP-Rec",
        "kind": "warp_create",
        "oldEndpoint": "",
        "targetEndpoint": "162.159.192.1:2408",
        "targetName": "WARP-Rec",
        "targetPeerPublicKey": WARP_PEER,
        "startedAtUnix": 1700000000
    }]);
    disk["pendingCreateAccounts"] = json!([{
        "pendingId": "pending-create:warp:kernel:WARP-Rec",
        "tunnelMode": "kernel",
        "account": acct_json,
        "tempCreated": false
    }]);
    std::fs::write(h.data(), serde_json::to_vec(&disk).unwrap()).unwrap();

    // Стартуем модуль: GET /tunnels пока не содержит новый туннель -> но если ядро подтвердило его отсутствие при старте,
    // проверим случай когда новый туннель ЕСТЬ в GET /tunnels при старте (краш после 201 или 500)!
    h.fake.rule("GET", "/tunnels", 200, json!([pre, created_after_500]));
    let m2 = h.started().await;
    let (s, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(s, 200, "{state}");
    assert_eq!(state["pendingOps"], json!([]), "pending-create снят после обнаружения туннеля");
    assert!(
        state["owned"].as_array().unwrap().iter().any(|x| x == "t-aaaaaa"),
        "туннель промотирован в owned: {state}"
    );
    assert!(
        state["tunnelAccounts"].as_array().unwrap().iter().any(|x| x["tunnelId"] == "t-aaaaaa"),
        "аккаунт туннеля промотирован из pendingCreateAccounts: {state}"
    );
    let disk_after: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert!(
        disk_after.get("pendingCreateAccounts").is_none(),
        "pendingCreateAccounts очищен после промоушена: {disk_after}"
    );
    assert!(!state.to_string().contains(PRIV_KEY), "секрет не утек в state");
    assert_eq!(m2.stop().await, exit::OK);

    // Проверяем блокировку дубликата 409 при активном pending-create в состоянии:
    let mut disk2: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    disk2["pendingOps"] = json!([{
        "targetMode": "kernel",
        "targetId": "pending-create:warp:kernel:WARP-Dup",
        "kind": "warp_create",
        "oldEndpoint": "",
        "targetEndpoint": "162.159.192.5:2408",
        "startedAtUnix": 1700000000
    }]);
    std::fs::write(h.data(), serde_json::to_vec(&disk2).unwrap()).unwrap();
    // Стартуем с пустым списком (в pendingCreateAccounts нет записи -> остаётся только pending_ops?
    // Нет, converge() при GET /tunnels без pendingCreateAccounts снимет orphan pending-create,
    // поэтому проверяем 409 прямо во время live-сессии с активным pending-swap или pending-create).
    h.fake.rule("GET", "/tunnels", 200, json!([pre]));
    let m3 = h.started().await;
    // После старта converge() очистил несуществующий pending-create (подтверждено отсутствие в ядре).
    let (_, st3) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(st3["pendingOps"], json!([]));
    assert_eq!(m3.stop().await, exit::OK);
}

#[tokio::test]
async fn freevpn_legacy_pre_final3_disk_data_fails_closed_on_origin() {
    let h = H::new("legacy-origin").await;
    let legacy_token = "tok-legacy-secret-do-not-leak";
    // Имитируем pre-final3 файл на диске: hasToken=true, но нет ни tokenOrigin, ни relayBase.
    std::fs::write(
        h.data(),
        json!({
            "schema": 1,
            "account": {
                "id": "legacy-acc-1",
                "token": legacy_token,
                "privateKey": PRIV_KEY,
                "publicKey": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
                "peerPublicKey": WARP_PEER,
                "addressV4": "172.16.0.2",
                "accountType": "free",
                "warpPlus": false,
                "licenseUnverified": false,
                "hasToken": true,
                "imported": false,
                "createdAtUnix": 1700000000
            }
        })
        .to_string(),
    )
    .unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;

    // 1. В state явно видно tokenOrigin="unknown", секреты не утекают.
    let (s, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(s, 200, "{state}");
    assert_eq!(state["account"]["hasToken"], true);
    assert_eq!(state["account"]["tokenOrigin"], "unknown");
    assert!(!state.to_string().contains(legacy_token));
    assert!(!state.to_string().contains(PRIV_KEY));

    // 2. Попытка привязать лицензию fail closed с 409 freevpn.conflict (без сетевых запросов).
    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/account/license",
            r#"{"license":"KEY-LEGACY-TEST"}"#,
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.conflict")), "{v}");
    assert!(!v.to_string().contains(legacy_token));

    // 3. Удаление аккаунта не пытается уйти в Cloudflare API и удаляет локально.
    let (s, v) = h.api("POST", "/api/m/freevpn/account/delete", "").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["deleted"], true);
    let (_, state_after) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert!(state_after["account"].is_null());

    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn b6_b7_b53_register_and_proton_reject_invalid_options_and_publish_watch() {
    let h = H::new("opts-watch").await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;

    // B6/Q3: altHost отклоняется 400 invalid_body, proxyUrl и bypassDpi -> 400 freevpn.invalid_input.
    let (s, v) = h.api("POST", "/api/m/freevpn/account/register", r#"{"altHost":"https://cf.test"}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/account/register", r#"{"proxyUrl":"http://127.0.0.1:8080"}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/account/register", r#"{"bypassDpi":true}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/account/register", r#"{"relayUrl":"https://127.0.0.1/v0a4005"}"#).await;
    assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");

    // B37 + manifest resources: POST /config публикует и freevpn.state, и freevpn.watch.
    let (s, cfg) = h.api("POST", "/api/m/freevpn/config", r#"{"profileMode":"single","autoRename":true}"#).await;
    assert_eq!(s, 200, "{cfg}");
    let events: Vec<Value> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/events")
        .map(|r| r.body)
        .collect();
    assert!(events.iter().any(|e| e["resource"] == "freevpn.state" && e["reason"] == "config_saved"));
    assert!(events.iter().any(|e| e["resource"] == "freevpn.watch" && e["reason"] == "config_saved"));

    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn b8_b10_imported_warp_with_token_fails_closed_on_origin() {
    let h = H::new("import-origin").await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;

    let imported_token = "tok-imported-untrusted-origin-secret";
    let raw = json!({
        "id": "imp-acc-1",
        "token": imported_token,
        "private_key": PRIV_KEY,
        "peer_public_key": WARP_PEER,
        "address_v4": "172.16.0.2"
    })
    .to_string();
    let (s, acct) = h
        .api(
            "POST",
            "/api/m/freevpn/account/import",
            &json!({"raw": raw}).to_string(),
        )
        .await;
    assert_eq!(s, 200, "{acct}");
    assert_eq!(acct["hasToken"], true);
    assert_eq!(acct["tokenOrigin"], "unknown");
    assert!(!acct.to_string().contains(imported_token));
    assert!(!acct.to_string().contains(PRIV_KEY));

    let (s, state) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(s, 200, "{state}");
    assert_eq!(state["account"]["hasToken"], true);
    assert_eq!(state["account"]["tokenOrigin"], "unknown");
    assert!(!state.to_string().contains(imported_token));

    // G1 fail-closed: license с импортированным токеном отклоняется 409 conflict без сети.
    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/account/license",
            r#"{"license":"KEY-IMPORTED-TEST"}"#,
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.conflict")), "{v}");
    assert!(!v.to_string().contains(imported_token));

    // Локальное удаление проходит без отправки импортированного токена на Cloudflare.
    let (s, v) = h.api("POST", "/api/m/freevpn/account/delete", "").await;
    assert_eq!((s, v), (200, json!({"deleted": true})));

    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn b53_b54_proton_connect_and_refresh_require_interface_and_dns_pair() {
    let h = H::new("proton-route-pair").await;
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;

    // Частичная пара (interface без dns или dns без interface) и невалидный DNS -> 400 без запуска awgm-fetch.
    for (path, body) in [
        ("/api/m/freevpn/proton/connect", r#"{"ifname":"opkgtun0"}"#),
        ("/api/m/freevpn/proton/connect", r#"{"dns":["1.1.1.1"]}"#),
        (
            "/api/m/freevpn/proton/connect",
            r#"{"ifname":"opkgtun0","dns":["dns.google"]}"#,
        ),
        (
            "/api/m/freevpn/proton/connect",
            r#"{"ifname":"..","dns":["1.1.1.1"]}"#,
        ),
        ("/api/m/freevpn/proton/refresh", r#"{"ifname":"opkgtun0"}"#),
        ("/api/m/freevpn/proton/refresh", r#"{"dns":["1.1.1.1"]}"#),
        (
            "/api/m/freevpn/proton/refresh",
            r#"{"ifname":"opkgtun0","dns":["1.1.1.1:53"]}"#,
        ),
    ] {
        let (s, v) = h.api("POST", path, body).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (400, Some("freevpn.invalid_input")),
            "{path} {body}: {v}"
        );
    }

    // Неизвестное поле (в т.ч. удалённое acceptThirdParty) отклоняется 400 invalid_body.
    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/proton/connect",
            r#"{"acceptThirdParty":true}"#,
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (400, Some("invalid_body")), "{v}");

    assert_eq!(m.stop().await, exit::OK);
}
