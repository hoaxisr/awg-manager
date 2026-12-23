//! Интеграционные регрессионные тесты маршрута и отмены WARP:
//! сквозной запрет обхода явного маршрута WARP `(interface, dns)` во всех путях мутации и `converge()`,
//! fail-closed сохранение `warpApiRoute`/`apiRoute`, фильтрация `freevpn.swap` по `viewers`,
//! и немедленная отмена/уборка дочернего `awgm-fetch` при остановке модуля.

use std::collections::HashMap;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::module::run;
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinHandle;

const WARP_PEER: &str = "bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo=";
const PRIV_KEY_IMP: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";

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

    async fn api(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        let s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
        tokio::spawn(conn);
        let req = hyper::Request::builder()
            .method(method)
            .uri(path)
            .header("host", "localhost")
            .header(HEADER_CORE_VERSION, VERSION)
            .body(Full::new(Bytes::from(body.to_owned())))
            .unwrap();
        let resp = tx.send_request(req).await.unwrap();
        let status = resp.status().as_u16();
        let bytes = resp.into_body().collect().await.unwrap().to_bytes().to_vec();
        let value = if bytes.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&bytes)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&bytes).into_owned()))
        };
        (status, value)
    }
}

fn write_fake_fetch(dir: &Path, log_file: &Path, hang_marker: &Path) -> PathBuf {
    let script_path = dir.join("fake-awgm-fetch");
    let body = format!(
        r#"#!/bin/sh
set -eu
line="$(cat)"
printf '%s\n' "$line" >> '{}'
if [ -f '{}' ]; then
    echo $$ > '{}.pid'
    sleep 20 &
    wait
    exit 0
fi
case "$line" in
    *'"method":"POST"'*'/reg'*)
        printf '{{"status":200,"headers":{{}}}}\n{{"id":"cf-acc-1","token":"tok-cf-secret","warp_enabled":true,"account":{{"account_type":"free","warp_plus":false}},"config":{{"peers":[{{"public_key":"{}"}}],"interface":{{"addresses":{{"v4":"172.16.0.2"}}}}}}}}'
        ;;
    *'"method":"PUT"'*'/account'*)
        printf '{{"status":200,"headers":{{}}}}\n{{"account_type":"unlimited","warp_plus":true,"quota":1000}}'
        ;;
    *'"method":"GET"'*'/account'*)
        printf '{{"status":200,"headers":{{}}}}\n{{"account_type":"unlimited","warp_plus":true,"quota":1000}}'
        ;;
    *'"method":"DELETE"'*'/reg/'*)
        printf '{{"status":204,"headers":{{}}}}\n'
        ;;
    *)
        printf '{{"status":500,"headers":{{}}}}\n{{"error":"UPSTREAM_BODY_SECRET_DO_NOT_LEAK"}}'
        ;;
esac
"#,
        log_file.display(),
        hang_marker.display(),
        hang_marker.display(),
        WARP_PEER
    );
    std::fs::write(&script_path, body).unwrap();
    std::fs::set_permissions(&script_path, std::fs::Permissions::from_mode(0o755)).unwrap();
    script_path
}

fn read_recorded_requests(log_file: &Path) -> Vec<Value> {
    if !log_file.exists() {
        return Vec::new();
    }
    std::fs::read_to_string(log_file)
        .unwrap()
        .lines()
        .filter(|l| !l.trim().is_empty())
        .map(|l| serde_json::from_str(l).unwrap())
        .collect()
}

fn tunnel_value(id: &str, endpoint: &str) -> Value {
    let mut t: Value =
        serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["id"] = json!(id);
    t["name"] = json!("WARP");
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

/// Один последовательный тест на весь бинарь: управляет `AWGM_FETCH` без гонок с другими тестами.
#[tokio::test]
async fn warp_route_enforced_across_all_mutation_paths_converge_viewers_and_cancel() {
    let h = H::new("warp-route-e2e").await;
    let log_file = h.d.join("fetch.jsonl");
    let hang_marker = h.d.join("hang.flag");
    let fake_fetch = write_fake_fetch(&h.d, &log_file, &hang_marker);

    // SAFETY: этот интеграционный бинарь содержит ровно один тест, потоков до запуска модуля нет.
    unsafe {
        std::env::set_var("AWGM_FETCH", &fake_fetch);
    }

    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m = h.started().await;

    // 1. POST /config сохраняет warpApiRoute и отклоняет неполный/битый маршрут fail-closed.
    for bad_cfg in [
        r#"{"warpApiRoute":{"ifname":"opkgtun10","dns":[]}}"#,
        r#"{"warpApiRoute":{"ifname":"bad/if","dns":["1.1.1.1"]}}"#,
        r#"{"warpApiRoute":{"ifname":"opkgtun10","dns":["0.0.0.0"]}}"#,
        r#"{"warpApiRoute":{"ifname":"opkgtun10","dns":["224.0.0.1"]}}"#,
    ] {
        let (s, v) = h.api("POST", "/api/m/freevpn/config", bad_cfg).await;
        assert_eq!(s, 400, "битый warpApiRoute должен отклоняться 400: {bad_cfg} -> {v}");
    }
    let (s, cfg) = h
        .api(
            "POST",
            "/api/m/freevpn/config",
            r#"{"warpApiRoute":{"ifname":"opkgtun10","dns":["1.1.1.1"]}}"#,
        )
        .await;
    assert_eq!(s, 200, "{cfg}");
    assert_eq!(cfg["warpApiRoute"]["ifname"], "opkgtun10");
    assert_eq!(cfg["warpApiRoute"]["dns"], json!(["1.1.1.1"]));

    // 2. Невалидный маршрут на account/delete, account/import и apply create -> 400 до сети.
    for (path, body) in [
        ("/api/m/freevpn/account/delete", r#"{"ifname":"opkgtun10"}"#),
        (
            "/api/m/freevpn/account/import",
            r#"{"raw":"x","ifname":"opkgtun10","dns":["224.0.0.1"]}"#,
        ),
        (
            "/api/m/freevpn/apply",
            r#"{"action":"create","provider":"warp","mode":"kernel","endpoint":"162.159.192.1:2408","ifname":"opkgtun10"}"#,
        ),
    ] {
        let (s, v) = h.api("POST", path, body).await;
        assert_eq!(
            (s, v["code"].as_str()),
            (400, Some("freevpn.invalid_input")),
            "{path} {body}: {v}"
        );
    }
    assert!(
        read_recorded_requests(&log_file).is_empty(),
        "невалидный маршрут не должен запускать awgm-fetch"
    );

    // 3. Регистрация WARP без явных полей использует сохранённый config.warpApiRoute и штампует apiRoute в аккаунт.
    let (s, reg) = h.api("POST", "/api/m/freevpn/account/register", "{}").await;
    assert_eq!(s, 200, "{reg}");
    assert!(!reg.to_string().contains("tok-cf-secret"));
    let disk: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk["account"]["apiRoute"]["ifname"], "opkgtun10");
    assert_eq!(disk["account"]["apiRoute"]["dns"], json!(["1.1.1.1"]));

    // 4. Привязка лицензии без явного маршрута берёт apiRoute/config.warpApiRoute (PUT + GET).
    let (s, lic) = h
        .api("POST", "/api/m/freevpn/account/license", r#"{"license":"KEY-TEST-1"}"#)
        .await;
    assert_eq!(s, 200, "{lic}");
    assert_eq!(lic["warpPlus"], true);

    // 5. Создание туннеля с reuseAccount=false и сбой POST /tunnels -> регистрация + откат DELETE оба идут строго через opkgtun10!
    h.fake.rule("POST", "/tunnels", 400, json!({"code": "bad_request", "message": "boom"}));
    let create_req = json!({
        "action": "create", "provider": "warp", "mode": "kernel", "name": "WARP-Temp",
        "endpoint": "162.159.192.1:2408", "protocol": "awg", "reuseAccount": false
    });
    let (s, err_v) = h.api("POST", "/api/m/freevpn/apply", &create_req.to_string()).await;
    assert_eq!(s, 400, "{err_v}");

    // 6. Импорт поверх официального аккаунта (отзывает старый аккаунт DELETE) идёт через opkgtun10.
    let warp_conf = format!(
        "[Interface]\nPrivateKey = {PRIV_KEY_IMP}\nAddress = 172.16.0.2/32\n[Peer]\nPublicKey = {WARP_PEER}\nEndpoint = 162.159.192.1:2408\n"
    );
    let (s, imp) = h
        .api("POST", "/api/m/freevpn/account/import", &json!({"raw": warp_conf}).to_string())
        .await;
    assert_eq!(s, 200, "{imp}");

    // 7. Перевыпуск (force=true) + удаление account/delete без явного маршрута (после сброса config.warpApiRoute)
    //    всё равно используют apiRoute самого аккаунта — без утечки в прямой WAN!
    let (s, _) = h
        .api("POST", "/api/m/freevpn/account/register", r#"{"force":true}"#)
        .await;
    assert_eq!(s, 200);
    let (s, _) = h
        .api("POST", "/api/m/freevpn/config", r#"{"warpApiRoute":null}"#)
        .await;
    assert_eq!(s, 200);
    let (s, del) = h.api("POST", "/api/m/freevpn/account/delete", "").await;
    assert_eq!((s, del["deleted"].as_bool()), (200, Some(true)), "{del}");

    // 8. Проверка Viewers { present: false }: поток freevpn.swap НЕ должен публиковаться.
    let (s, _) = h
        .api("POST", "/api/m/freevpn/account/import", &json!({"raw": warp_conf}).to_string())
        .await;
    assert_eq!(s, 200);
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-abcdef"}));
    let (s, v_create) = h
        .api(
            "POST",
            "/api/m/freevpn/apply",
            &json!({
                "action": "create", "provider": "warp", "mode": "kernel", "name": "WARP-V",
                "endpoint": "162.159.192.1:2408", "protocol": "awg", "reuseAccount": true
            })
            .to_string(),
        )
        .await;
    assert_eq!(s, 200, "{v_create}");
    h.fake.emit(CoreEvent::Viewers { present: false });
    tokio::time::sleep(Duration::from_millis(40)).await;
    h.fake.rule("GET", "/tunnels", 200, json!([tunnel_value("t-abcdef", "162.159.192.1:2408")]));
    h.fake.rule("PUT", "/tunnels/t-abcdef", 204, json!(null));
    let events_before = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/events")
        .count();
    let (s, v_swap) = h
        .api(
            "POST",
            "/api/m/freevpn/apply",
            &json!({
                "action": "swap", "provider": "warp", "mode": "kernel",
                "targetId": "t-abcdef", "endpoint": "162.159.192.2:2408", "protocol": "awg"
            })
            .to_string(),
        )
        .await;
    assert_eq!(s, 200, "{v_swap}");
    let new_events: Vec<Value> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/events")
        .skip(events_before)
        .map(|r| r.body)
        .collect();
    assert!(
        !new_events.iter().any(|e| e["stream"] == "freevpn.swap"),
        "при viewers=false поток freevpn.swap не должен публиковаться: {new_events:?}"
    );
    assert_eq!(m.stop().await, exit::OK);

    // 9. Проверка converge(): зависший pendingCreateAccounts с apiRoute отзывается строго через opkgtun10!
    let mut disk2: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    disk2["pendingOps"] = json!([{
        "targetMode": "kernel",
        "targetId": "pending-create:warp:kernel:WARP-Crash",
        "kind": "warp_create",
        "oldEndpoint": "",
        "targetEndpoint": "162.159.192.9:2408",
        "targetName": "WARP-Crash",
        "targetPeerPublicKey": WARP_PEER,
        "startedAtUnix": 1700000000
    }]);
    disk2["pendingCreateAccounts"] = json!([{
        "pendingId": "pending-create:warp:kernel:WARP-Crash",
        "tunnelMode": "kernel",
        "tempCreated": true,
        "account": {
            "id": "cf-crash-1",
            "token": "tok-crash-secret",
            "privateKey": PRIV_KEY_IMP,
            "publicKey": "aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa=",
            "peerPublicKey": WARP_PEER,
            "addressV4": "172.16.0.2",
            "accountType": "free",
            "warpPlus": false,
            "licenseUnverified": false,
            "hasToken": true,
            "imported": false,
            "tokenOrigin": "official",
            "apiRoute": {"ifname": "opkgtun10", "dns": ["1.1.1.1"]},
            "createdAtUnix": 1700000000
        }
    }]);
    std::fs::write(h.data(), serde_json::to_vec(&disk2).unwrap()).unwrap();
    h.fake.rule("GET", "/tunnels", 200, json!([]));
    let m2 = h.started().await;

    let recorded = read_recorded_requests(&log_file);
    assert!(
        recorded.len() >= 8,
        "ожидалось не менее 8 сетевых вызовов WARP, получено {}: {recorded:?}",
        recorded.len()
    );
    for (idx, req) in recorded.iter().enumerate() {
        assert_eq!(
            req["interface"], "opkgtun10",
            "утечка в прямой WAN на запросе #{idx}: {req}"
        );
        assert_eq!(
            req["dns"],
            json!(["1.1.1.1"]),
            "отсутствует явный DNS на запросе #{idx}: {req}"
        );
    }
    assert!(
        recorded.iter().any(|r| {
            r["method"] == "DELETE"
                && r["url"].as_str().unwrap_or("").ends_with("/reg/cf-crash-1")
        }),
        "converge() должен отозвать незавершённый pending-аккаунт через opkgtun10"
    );

    // 10. Остановка модуля (SIGTERM) немедленно отменяет и убирает зависший awgm-fetch.
    std::fs::write(&hang_marker, b"1").unwrap();
    let pid_path = PathBuf::from(format!("{}.pid", hang_marker.display()));
    let sock_for_req = h.sock();
    let inflight = tokio::spawn(async move {
        let s = tokio::net::UnixStream::connect(sock_for_req).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
        tokio::spawn(conn);
        let req = hyper::Request::builder()
            .method("POST")
            .uri("/api/m/freevpn/account/register")
            .header("host", "localhost")
            .header(HEADER_CORE_VERSION, VERSION)
            .body(Full::new(Bytes::from(
                r#"{"force":true,"ifname":"opkgtun10","dns":["1.1.1.1"]}"#.to_owned(),
            )))
            .unwrap();
        let _ = tx.send_request(req).await;
    });
    for _ in 0..100 {
        if pid_path.exists() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(15)).await;
    }
    assert!(pid_path.exists(), "зависший awgm-fetch не успел стартовать");
    let child_pid: u32 = std::fs::read_to_string(&pid_path)
        .unwrap()
        .trim()
        .parse()
        .unwrap();

    let stop_started = Instant::now();
    assert_eq!(m2.stop().await, exit::OK);
    let _ = inflight.await;
    assert!(
        stop_started.elapsed() < Duration::from_secs(3),
        "остановка модуля с активным awgm-fetch заняла {:?}",
        stop_started.elapsed()
    );
    assert!(
        !Path::new("/proc").join(child_pid.to_string()).exists(),
        "awgm-fetch остался сиротой после остановки модуля (pid={child_pid})"
    );
}
