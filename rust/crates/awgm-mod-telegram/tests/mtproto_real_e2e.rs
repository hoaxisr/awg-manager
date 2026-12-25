//! Сквозные интеграционные тесты реального взаимодействия `awgm-mod-telegram`
//! с настоящим скомпилированным бинарём `awgm-mtproto`, неблокирующего чтения
//! `GET /state` во время длинной мутации (`B11`) и сериализованной проверки
//! TLS-сертификата через `AWGM_FETCH` (`Q13`, `MODULES.md §8`).

use std::collections::{HashMap, HashSet};
use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex as StdMutex, OnceLock};
use std::time::Duration;

use awgm_devkit::TmpDir;
use awgm_proto::testkit::FakeCore;
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev, exit};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

use awgm_mod_telegram::module;
use awgm_mod_telegram::service::{UpstreamHealthProber, WanFirewallController};
use awgm_mod_telegram::wan_firewall::{
    DirectWanFirewallState, WanFirewallError, WanFirewallSyncOutcome,
};

static REAL_MTPROTO_BIN: OnceLock<PathBuf> = OnceLock::new();
static ALLOCATED_PORTS: OnceLock<StdMutex<HashSet<u16>>> = OnceLock::new();

fn ensure_real_mtproto_bin() -> &'static Path {
    REAL_MTPROTO_BIN
        .get_or_init(|| {
            let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
            let workspace_root = manifest_dir
                .parent()
                .and_then(Path::parent)
                .expect("rust/ workspace root");
            let workspace_manifest = workspace_root.join("Cargo.toml");
            let target_dir = std::env::var_os("CARGO_TARGET_DIR")
                .map(PathBuf::from)
                .or_else(|| {
                    std::env::current_exe().ok().and_then(|exe| {
                        exe.ancestors()
                            .find(|dir| dir.join("CACHEDIR.TAG").is_file())
                            .map(Path::to_path_buf)
                    })
                })
                .unwrap_or_else(|| workspace_root.join("target"));
            let cargo = std::env::var_os("CARGO")
                .map(PathBuf::from)
                .unwrap_or_else(|| PathBuf::from(env!("CARGO")));
            let out = std::process::Command::new(&cargo)
                .args([
                    "build",
                    "--locked",
                    "--message-format=json",
                    "--manifest-path",
                ])
                .arg(&workspace_manifest)
                .arg("--target-dir")
                .arg(&target_dir)
                .args(["-p", "awgm-mtproto", "--bin", "awgm-mtproto"])
                .output()
                .expect("запуск cargo build -p awgm-mtproto");
            assert!(
                out.status.success(),
                "cargo build awgm-mtproto failed:\nstdout: {}\nstderr: {}",
                String::from_utf8_lossy(&out.stdout),
                String::from_utf8_lossy(&out.stderr)
            );
            let mut bin: Option<PathBuf> = None;
            for line in String::from_utf8_lossy(&out.stdout).lines() {
                let Ok(msg) = serde_json::from_str::<Value>(line) else {
                    continue;
                };
                if msg.get("reason").and_then(Value::as_str) == Some("compiler-artifact")
                    && msg
                        .get("target")
                        .and_then(|t| t.get("name"))
                        .and_then(Value::as_str)
                        == Some("awgm-mtproto")
                    && let Some(exe) = msg.get("executable").and_then(Value::as_str)
                {
                    bin = Some(PathBuf::from(exe));
                }
            }
            let bin = bin.unwrap_or_else(|| target_dir.join("debug").join("awgm-mtproto"));
            assert!(
                bin.is_file(),
                "бинарь awgm-mtproto не найден после сборки: {}",
                bin.display()
            );
            bin
        })
        .as_path()
}

fn free_loopback_ports(count: usize) -> Vec<u16> {
    let mut used = ALLOCATED_PORTS
        .get_or_init(|| StdMutex::new(HashSet::new()))
        .lock()
        .unwrap();
    let mut held = Vec::with_capacity(count);
    let mut ports = Vec::with_capacity(count);
    while ports.len() < count {
        let listener = TcpListener::bind("0.0.0.0:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        if ![2398, 8084, 8085, 8086, 8443].contains(&port) && used.insert(port) {
            ports.push(port);
            held.push(listener);
        }
    }
    drop(held);
    ports
}

struct StubProber;

impl UpstreamHealthProber for StubProber {
    fn probe_upstream_health(
        &self,
        _cfg: &awgm_mod_telegram::TelegramConfig,
        _tunnels: &[awgm_mod_telegram::CoreTunnelView],
        _ifaces: Option<&[awgm_mod_telegram::CoreInterfaceSnapshot]>,
    ) -> awgm_mod_telegram::UpstreamHealthStatus {
        awgm_mod_telegram::UpstreamHealthStatus::Ok
    }
}

struct OpenedWanController {
    opened_port: StdMutex<Option<u16>>,
}

impl OpenedWanController {
    fn new() -> Arc<Self> {
        Arc::new(Self {
            opened_port: StdMutex::new(None),
        })
    }
}

impl WanFirewallController for OpenedWanController {
    fn sync_direct_wan(
        &self,
        desired_port: Option<u16>,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        let mut guard = self.opened_port.lock().unwrap();
        *guard = desired_port;
        Ok(match desired_port {
            Some(port) => WanFirewallSyncOutcome::Opened { port },
            None => WanFirewallSyncOutcome::Closed,
        })
    }

    fn inspect(&self, port: u16) -> Result<DirectWanFirewallState, WanFirewallError> {
        let guard = self.opened_port.lock().unwrap();
        Ok(if *guard == Some(port) {
            DirectWanFirewallState::Open
        } else {
            DirectWanFirewallState::Closed
        })
    }
}

struct BlockingWanController {
    entered_tx: StdMutex<Option<std::sync::mpsc::SyncSender<()>>>,
    release_rx: StdMutex<Option<std::sync::mpsc::Receiver<()>>>,
}

impl BlockingWanController {
    fn new() -> (
        Arc<Self>,
        std::sync::mpsc::Receiver<()>,
        std::sync::mpsc::SyncSender<()>,
    ) {
        let (entered_tx, entered_rx) = std::sync::mpsc::sync_channel(1);
        let (release_tx, release_rx) = std::sync::mpsc::sync_channel(1);
        (
            Arc::new(Self {
                entered_tx: StdMutex::new(Some(entered_tx)),
                release_rx: StdMutex::new(Some(release_rx)),
            }),
            entered_rx,
            release_tx,
        )
    }
}

impl WanFirewallController for BlockingWanController {
    fn sync_direct_wan(
        &self,
        desired_port: Option<u16>,
    ) -> Result<WanFirewallSyncOutcome, WanFirewallError> {
        if let Some(port) = desired_port {
            if let Some(tx) = self.entered_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            if let Some(rx) = self.release_rx.lock().unwrap().take() {
                let _ = rx.recv_timeout(Duration::from_secs(10));
            }
            Ok(WanFirewallSyncOutcome::Opened { port })
        } else {
            Ok(WanFirewallSyncOutcome::Closed)
        }
    }

    fn inspect(&self, _port: u16) -> Result<DirectWanFirewallState, WanFirewallError> {
        Ok(DirectWanFirewallState::Closed)
    }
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

async fn http_req(sock: &Path, method: &str, path: &str, body: Option<Value>) -> (u16, Value) {
    let stream = tokio::net::UnixStream::connect(sock).await.unwrap();
    let (mut sender, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream))
        .await
        .unwrap();
    tokio::spawn(async move {
        let _ = conn.await;
    });
    let payload = match body {
        Some(v) => Bytes::from(serde_json::to_vec(&v).unwrap()),
        None => Bytes::new(),
    };
    let req = hyper::Request::builder()
        .method(method)
        .uri(path)
        .header("host", "module")
        .header(HEADER_CORE_VERSION, VERSION)
        .header("content-type", "application/json")
        .body(Full::new(payload))
        .unwrap();
    let res = sender.send_request(req).await.unwrap();
    let status = res.status().as_u16();
    let bytes = res.into_body().collect().await.unwrap().to_bytes();
    let json = if bytes.is_empty() {
        Value::Null
    } else {
        serde_json::from_slice(&bytes).unwrap_or_else(|e| {
            panic!(
                "невалидный JSON ({status}): {e}: {}",
                String::from_utf8_lossy(&bytes)
            )
        })
    };
    (status, json)
}

async fn setup_harness(
    name: &str,
    stage_real_bin: bool,
    fetch_bin: Option<PathBuf>,
    wan: Arc<dyn WanFirewallController>,
) -> (TmpDir, FakeCore, PathBuf, PathBuf, Running) {
    let d = TmpDir::new(name);
    std::fs::create_dir_all(d.join("data")).unwrap();
    std::fs::create_dir_all(d.join("mod/bin")).unwrap();
    if stage_real_bin {
        let src = ensure_real_mtproto_bin();
        let dst = d.join("mod/bin/awgm-mtproto");
        std::fs::copy(src, &dst).unwrap();
        std::fs::set_permissions(&dst, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let (ready_tx, ready_rx) = oneshot::channel::<()>();
    let ready_tx = Arc::new(StdMutex::new(Some(ready_tx)));
    fake.on("POST", "/ready", move |_| {
        if let Some(tx) = ready_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
    });
    let p = |s: &str| d.join(s).to_string_lossy().into_owned();
    let mut env = HashMap::from([
        (ev::CORE_SOCK, p("c.sock")),
        (ev::MODULE_SOCK, p("m.sock")),
        (ev::MODULE_DIR, p("mod")),
        (ev::DATA_FILE, p("data/telegram.json")),
        (ev::RUN_DIR, p("run")),
        (ev::CORE_VERSION, VERSION.to_owned()),
    ]);
    if let Some(fetch) = fetch_bin {
        env.insert(ev::FETCH, fetch.to_string_lossy().into_owned());
    }
    let (stop, rx) = oneshot::channel::<()>();
    let task = tokio::spawn(module::run_with_deps(
        move |k| env.get(k).cloned(),
        async move {
            let _ = rx.await;
        },
        wan,
        Arc::new(StubProber),
    ));
    let sock = d.join("m.sock");
    let run_dir = d.join("run");
    tokio::time::timeout(Duration::from_secs(5), ready_rx)
        .await
        .expect("модуль должен прислать POST /ready")
        .expect("канал готовности закрыт");
    (d, fake, sock, run_dir, Running { task, stop })
}

// Сквозной тест: awgm-mod-telegram запускает настоящий скомпилированный ELF `awgm-mtproto`
// по контракту `--config 0600 --ready-fd --stats-sock`, открывает реальные слушатели
// direct + raw + TProxy (без admin_listen :8086), читает статистику из mtproto-stats.sock
// и чисто останавливает процесс с немедленным освобождением портов.
#[tokio::test]
async fn real_awgm_mtproto_end_to_end_lifecycle_and_tcp_listeners() {
    let wan = OpenedWanController::new();
    let (_d, _fake, sock, run_dir, running) =
        setup_harness("real-mtproto-e2e", true, None, wan).await;

    let ports = free_loopback_ports(4);
    let (mux_port, web_port, direct_port, raw_port) = (ports[0], ports[1], ports[2], ports[3]);

    let (st, cfg_out) = http_req(
        &sock,
        "PUT",
        "/api/m/telegram/config",
        Some(json!({
            "enabled": true,
            "scenario": "dual",
            "listenPort": mux_port,
            "publicHostname": "edge.example.com",
            "endpoints": [{
                "id": "primary",
                "hostname": "edge.example.com",
                "listenPort": web_port,
                "enabled": true
            }],
            "directHost": "203.0.113.10",
            "directPort": direct_port,
            "backend": format!("127.0.0.1:{raw_port}"),
            "secret": "0123456789abcdef0123456789abcdef",
            "tlsDomain": "example.com"
        })),
    )
    .await;
    assert_eq!(st, 200, "PUT /config failed: {cfg_out}");

    // 1. Проверяем статус реального исполнителя через GET /engines.
    let (st, engines) = http_req(&sock, "GET", "/api/m/telegram/engines", None).await;
    assert_eq!(st, 200);
    assert_eq!(engines["mtproto"]["available"], true);
    assert_eq!(engines["mtproto"]["running"], true);
    assert_eq!(
        engines["mtproto"]["info"]["direct"],
        format!("0.0.0.0:{direct_port}")
    );
    assert_eq!(
        engines["mtproto"]["info"]["raw"],
        format!("127.0.0.1:{raw_port}")
    );
    assert!(engines["mtproto"]["error"].is_null());

    // 2. Проверяем GET /state: все 3 слушателя активны, admin_listen (:8086) отсутствует (Q14).
    let (st, state) = http_req(&sock, "GET", "/api/m/telegram/state", None).await;
    assert_eq!(st, 200);
    assert_eq!(state["status"]["running"], true);
    assert_eq!(state["status"]["directOnline"], true);
    assert_eq!(state["status"]["rawOnline"], true);
    assert_eq!(state["status"]["webProxyOnline"], true);
    assert_eq!(state["transport"]["directMtproto"], "listening");
    assert_eq!(state["transport"]["rawMtproto"], "listening");
    assert_eq!(state["transport"]["webTproxy"], "listening");
    assert_eq!(state["transport"]["hostNetwork"], "wan_open");
    assert_eq!(state["listeners"][0]["id"], "primary");
    assert_eq!(
        state["listeners"][0]["listen"],
        format!("127.0.0.1:{web_port}")
    );
    assert!(
        state["listeners"][0].get("admin").is_none(),
        "Q14: отдельный admin_listen не должен открываться по умолчанию: {}",
        state["listeners"][0]
    );
    assert_eq!(state["status"]["stats"]["mtproto"]["connectedCount"], 0);

    // 3. Проверяем права 0600 для mtproto-runtime.json и mtproto-stats.sock.
    let runtime_cfg = run_dir.join("mtproto-runtime.json");
    let stats_sock = run_dir.join("mtproto-stats.sock");
    assert_eq!(
        std::fs::symlink_metadata(&runtime_cfg)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::symlink_metadata(&stats_sock)
            .unwrap()
            .permissions()
            .mode()
            & 0o777,
        0o600
    );

    // 4. Реальные TCP-подключения к обоим слушателям настоящего `awgm-mtproto` и к TProxy.
    let direct_conn =
        TcpStream::connect_timeout(&format!("127.0.0.1:{direct_port}").parse().unwrap(), Duration::from_secs(2))
            .expect("прямой слушатель реального awgm-mtproto должен принимать TCP");
    drop(direct_conn);

    let raw_conn =
        TcpStream::connect_timeout(&format!("127.0.0.1:{raw_port}").parse().unwrap(), Duration::from_secs(2))
            .expect("локальный raw-слушатель реального awgm-mtproto должен принимать TCP");
    drop(raw_conn);

    let mut web_conn =
        TcpStream::connect_timeout(&format!("127.0.0.1:{web_port}").parse().unwrap(), Duration::from_secs(2))
            .expect("веб-слушатель TProxy должен принимать TCP");
    web_conn
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    web_conn
        .write_all(b"GET / HTTP/1.1\r\nHost: edge.example.com\r\nConnection: close\r\n\r\n")
        .unwrap();
    let mut web_resp = String::new();
    web_conn.read_to_string(&mut web_resp).unwrap();
    assert!(
        web_resp.starts_with("HTTP/1.1 200 OK"),
        "TProxy builtin fallback: {web_resp}"
    );

    // 5. Остановка через POST /action stop: процесс выходит, файлы удалены, порты свободны сразу.
    let (st, stopped) = http_req(
        &sock,
        "POST",
        "/api/m/telegram/action",
        Some(json!({"action": "stop"})),
    )
    .await;
    assert_eq!(st, 200, "stop failed: {stopped}");
    assert_eq!(stopped["running"], false);
    assert!(!runtime_cfg.exists());

    let (st, engines_after) = http_req(&sock, "GET", "/api/m/telegram/engines", None).await;
    assert_eq!(st, 200);
    assert_eq!(engines_after["mtproto"]["running"], false);

    // #1489: порты освобождаются немедленно после остановки.
    let _rebind_direct = TcpListener::bind(format!("127.0.0.1:{direct_port}"))
        .expect("direct порт должен освободиться сразу");
    let _rebind_raw = TcpListener::bind(format!("127.0.0.1:{raw_port}"))
        .expect("raw порт должен освободиться сразу");
    let _rebind_web = TcpListener::bind(format!("127.0.0.1:{web_port}"))
        .expect("web порт должен освободиться сразу");

    assert_eq!(running.stop().await, exit::OK);
}

// B11 + неблокирующее чтение: пока PUT /config ждёт длинного вызова WAN-файрвола, конкурентный
// GET /state отвечает немедленно (не блокируется на мутационном мьютексе), а вторая мутация получает 409.
#[tokio::test]
async fn concurrent_get_state_not_blocked_during_slow_mutation() {
    let (wan, entered_rx, release_tx) = BlockingWanController::new();
    let (_d, _fake, sock, _run_dir, running) =
        setup_harness("nonblocking-state", true, None, wan).await;

    let ports = free_loopback_ports(2);
    let (direct_port, raw_port) = (ports[0], ports[1]);

    let sock_put = sock.clone();
    let mut_task = tokio::spawn(async move {
        http_req(
            &sock_put,
            "PUT",
            "/api/m/telegram/config",
            Some(json!({
                "enabled": true,
                "scenario": "direct_fake_tls",
                "directHost": "203.0.113.20",
                "directPort": direct_port,
                "backend": format!("127.0.0.1:{raw_port}"),
                "secret": "abcdef0123456789abcdef0123456789"
            })),
        )
        .await
    });

    // Ждём фактического входа мутации в BlockingWanController (без sleep).
    tokio::task::spawn_blocking(move || {
        entered_rx
            .recv_timeout(Duration::from_secs(5))
            .expect("PUT /config должен дойти до WAN-файрвола");
    })
    .await
    .unwrap();

    // Конкурентный GET /state обязан вернуться немедленно, пока мутация держит WAN-файрвол.
    let (state_status, state_body) = tokio::time::timeout(
        Duration::from_secs(2),
        http_req(&sock, "GET", "/api/m/telegram/state", None),
    )
    .await
    .expect("GET /state не должен блокироваться на длинной мутации");
    assert_eq!(state_status, 200);
    assert_eq!(state_body["ready"], true);

    // B11: вторая мутация во время первой получает 409 conflict.
    let (conflict_status, conflict_body) = tokio::time::timeout(
        Duration::from_secs(2),
        http_req(
            &sock,
            "POST",
            "/api/m/telegram/action",
            Some(json!({"action": "stop"})),
        ),
    )
    .await
    .expect("параллельная мутация должна сразу вернуть 409");
    assert_eq!(conflict_status, 409);
    assert_eq!(conflict_body["code"], "conflict");

    // Отпускаем WAN-файрвол и убеждаемся, что исходная мутация завершилась успешно.
    release_tx.send(()).unwrap();
    let (put_status, put_body) = mut_task.await.unwrap();
    assert_eq!(put_status, 200, "PUT /config failed: {put_body}");

    assert_eq!(running.stop().await, exit::OK);
}

// Q13 (MODULES.md §8): POST /wizard/verify вызывает AWGM_FETCH `request` с JSON в stdin
// и честно различает код 0 (Ok), код 14 (Blocked — ошибка TLS-сертификата) и код 10 (Warning).
#[tokio::test]
async fn q13_wizard_verify_probes_tls_cert_via_awgm_fetch_request() {
    let d_fetch = TmpDir::new("fake-fetch");
    let mode_file = d_fetch.join("exit_code");
    let seen_file = d_fetch.join("seen.json");
    let lock_dir = d_fetch.join("active.lock");
    let overlap_file = d_fetch.join("overlap");
    let fetch_script = d_fetch.join("awgm-fetch");
    let script = format!(
        "#!/bin/sh\n\
if [ \"$#\" -ne 1 ] || [ \"$1\" != \"request\" ]; then\n\
  exit 2\n\
fi\n\
if ! mkdir '{lock}' 2>/dev/null; then\n\
  echo overlap > '{overlap}'\n\
  exit 99\n\
fi\n\
cat > '{seen}'\n\
sleep 0.05\n\
rc=$(cat '{mode}')\n\
rmdir '{lock}'\n\
if [ \"$rc\" = \"0\" ]; then\n\
  printf '{{\"status\":200,\"headers\":{{}}}}\\n'\n\
fi\n\
exit \"$rc\"\n",
        lock = lock_dir.to_string_lossy(),
        overlap = overlap_file.to_string_lossy(),
        seen = seen_file.to_string_lossy(),
        mode = mode_file.to_string_lossy(),
    );
    std::fs::write(&fetch_script, script).unwrap();
    std::fs::set_permissions(&fetch_script, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::write(&mode_file, "0").unwrap();

    let wan = OpenedWanController::new();
    let (_d, _fake, sock, _run_dir, running) =
        setup_harness("q13-verify", true, Some(fetch_script), wan).await;

    let ports = free_loopback_ports(3);
    let (mux_port, web_port, raw_port) = (ports[0], ports[1], ports[2]);
    let (st, body) = http_req(
        &sock,
        "PUT",
        "/api/m/telegram/config",
        Some(json!({
            "enabled": true,
            "scenario": "cdn_http",
            "listenPort": mux_port,
            "publicHostname": "edge.example.com",
            "endpoints": [{
                "id": "primary",
                "hostname": "edge.example.com",
                "listenPort": web_port,
                "enabled": true
            }],
            "backend": format!("127.0.0.1:{raw_port}"),
            "secret": "11223344556677889900aabbccddeeff"
        })),
    )
    .await;
    assert_eq!(st, 200, "PUT /config failed: {body}");

    // MODULES.md §8: параллельные POST /wizard/verify сериализуют вызов AWGM_FETCH (<= 1 одновременно).
    let ((st1, verify_ok), (st2, verify_ok_2)) = tokio::join!(
        http_req(&sock, "POST", "/api/m/telegram/wizard/verify", Some(json!({}))),
        http_req(&sock, "POST", "/api/m/telegram/wizard/verify", Some(json!({}))),
    );
    assert_eq!(st1, 200);
    assert_eq!(st2, 200);
    assert!(
        !overlap_file.exists(),
        "MODULES.md §8: обнаружен одновременный запуск двух процессов AWGM_FETCH"
    );
    assert_eq!(verify_ok_2["overallStatus"], "ok");
    let checks = verify_ok["checks"].as_array().unwrap();
    assert!(
        checks
            .iter()
            .any(|c| c["id"] == "tls_cert:edge.example.com" && c["status"] == "ok"),
        "checks: {checks:?}"
    );
    assert!(
        checks
            .iter()
            .any(|c| c["id"] == "core_ingress_publications" && c["status"] == "not_applicable"),
        "checks: {checks:?}"
    );
    let seen: Value = serde_json::from_str(&std::fs::read_to_string(&seen_file).unwrap()).unwrap();
    assert_eq!(seen["method"], "HEAD");
    assert_eq!(seen["url"], "https://edge.example.com/");
    assert_eq!(seen["redirects"], 0);

    // Код 14 (awgm_proto::fetch::exit::TLS) → blocked.
    std::fs::write(&mode_file, "14").unwrap();
    let (st, verify_tls) = http_req(&sock, "POST", "/api/m/telegram/wizard/verify", Some(json!({}))).await;
    assert_eq!(st, 200);
    assert_eq!(verify_tls["overallStatus"], "blocked");
    let checks = verify_tls["checks"].as_array().unwrap();
    assert!(
        checks
            .iter()
            .any(|c| c["id"] == "tls_cert:edge.example.com" && c["status"] == "blocked"),
        "checks: {checks:?}"
    );

    // Код 10 (awgm_proto::fetch::exit::DOWNLOAD) → warning.
    std::fs::write(&mode_file, "10").unwrap();
    let (st, verify_net) = http_req(&sock, "POST", "/api/m/telegram/wizard/verify", Some(json!({}))).await;
    assert_eq!(st, 200);
    assert_eq!(verify_net["overallStatus"], "warning");
    let checks = verify_net["checks"].as_array().unwrap();
    assert!(
        checks
            .iter()
            .any(|c| c["id"] == "tls_cert:edge.example.com" && c["status"] == "warning"),
        "checks: {checks:?}"
    );

    assert_eq!(running.stop().await, exit::OK);
}
