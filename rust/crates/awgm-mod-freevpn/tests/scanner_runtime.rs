//! Регрессионные и интеграционные тесты реального сканера `awgm-warpscout` и `find-junk`:
//! детекция `AWGM_MODULE_DIR/bin/awgm-warpscout`, stdin JSON по контракту `c-core/warpscout`,
//! потоковый JSONL (`stdout` <= 1 MiB, `stderr` <= 2 KiB), статус/стоп/отмена (`SIGTERM`->`SIGKILL`),
//! занятость и полная защита `active_scan_key` (B17/B18), адаптивный подбор маски (B28–B30),
//! `find-junk` + `apply` с `run_id` (B31–B36), очистка осиротевших процессов с проверкой владения
//! (B62/B65), фильтрация секретов и завершение процесса при остановке модуля (B64).
//!
//! Все ожидания синхронизированы детерминированно через каналы событий `FakeCore` и именованные
//! каналы (FIFO), без `sleep` и без wall-clock дедлайнов (`AGENTS.md:137-138`).

use std::collections::HashMap;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;

use awgm_devkit::TmpDir;
use awgm_mod_freevpn::module::run;
use awgm_mod_freevpn::scanner::{
    EngineEvent, MAX_ENGINE_LINE_BYTES, MAX_SCAN_ERROR_BYTES, ScanParams, scanner_binary_path,
};
use awgm_mod_freevpn::scanner_exec::{
    ProcessOutcome, WARPSCOUT_PID_FILE, cleanup_orphaned_scanners, run_warpscout_process,
};
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use awgm_proto::testkit::{FakeCore, Recorded};
use awgm_proto::{HEADER_CORE_VERSION, VERSION, env as ev};
use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper_util::rt::TokioIo;
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::JoinHandle;
use tokio::time::Instant;

const PRIV_KEY: &str = "AQIDBAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyA=";
const PRIV_KEY_2: &str = "BAUGBwgJCgsMDQ4PEBESExQVFhcYGRobHB0eHyAhIiM=";
const WARP_PEER: &str = "bmXOC+F1FxEMF9dyiK2H5/1SUtzH0JuVo51h2wPfgyo=";

fn warp_conf_with(priv_key: &str) -> String {
    format!(
        "[Interface]\nPrivateKey = {priv_key}\nAddress = 172.16.0.2/32\nDNS = 1.1.1.1\nMTU = 1280\n[Peer]\nPublicKey = {WARP_PEER}\nAllowedIPs = 0.0.0.0/0\nEndpoint = 162.159.192.1:2408\nPersistentKeepalive = 25\n"
    )
}

fn warp_conf() -> String {
    warp_conf_with(PRIV_KEY)
}

fn mkfifo(path: &Path) {
    let st = std::process::Command::new("mkfifo")
        .arg(path)
        .status()
        .expect("mkfifo exec");
    assert!(st.success(), "mkfifo failed for {}", path.display());
}

/// Пишет исполняемый скрипт через внешний `install -m755`, не в этом процессе:
/// копия дескриптора записи в чужом `fork()` параллельного теста иначе даёт `ETXTBSY` при запуске.
fn install_executable_script(path: &Path, body: &str) {
    let src = path.with_extension("src");
    std::fs::write(&src, format!("#!/bin/sh\n{body}\n")).unwrap();
    let st = std::process::Command::new("install")
        .arg("-m755")
        .arg(&src)
        .arg(path)
        .status()
        .expect("install exec");
    assert!(st.success(), "install failed for {}", path.display());
    let _ = std::fs::remove_file(&src);
}

#[cfg(target_os = "linux")]
fn proc_starttime(pid: u32) -> u64 {
    let raw = std::fs::read_to_string(format!("/proc/{pid}/stat")).expect("read /proc/pid/stat");
    let close = raw.rfind(')').expect("comm end");
    raw[close + 1..]
        .split_ascii_whitespace()
        .nth(19)
        .expect("starttime field")
        .parse()
        .expect("starttime u64")
}

#[cfg(target_os = "linux")]
fn proc_is_live(pid: u32, expected_starttime: u64) -> bool {
    let Ok(raw) = std::fs::read_to_string(format!("/proc/{pid}/stat")) else {
        return false;
    };
    let Some(close) = raw.rfind(')') else {
        return false;
    };
    let mut fields = raw[close + 1..].split_ascii_whitespace();
    let Some(state) = fields.next() else {
        return false;
    };
    let Some(st) = fields.nth(18).and_then(|s| s.parse::<u64>().ok()) else {
        return false;
    };
    state != "Z" && st == expected_starttime
}

struct Harness {
    d: TmpDir,
    fake: FakeCore,
    env: HashMap<&'static str, String>,
}

struct Running {
    task: JoinHandle<u8>,
    stop: oneshot::Sender<()>,
    events: mpsc::UnboundedReceiver<Recorded>,
}

impl Running {
    async fn stop(self) -> u8 {
        self.stop.send(()).unwrap();
        self.task.await.unwrap()
    }
}

impl Harness {
    async fn new(name: &str) -> Self {
        let d = TmpDir::new(name);
        std::fs::create_dir(d.join("data")).unwrap();
        std::fs::create_dir(d.join("mod")).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        fake.rule("GET", "/tunnels", 200, json!([]));
        let p = |s: &str| d.join(s).to_string_lossy().into_owned();
        let env = HashMap::from([
            (ev::CORE_SOCK, p("c.sock")),
            (ev::MODULE_SOCK, p("m.sock")),
            (ev::MODULE_DIR, p("mod")),
            (ev::DATA_FILE, p("data/freevpn.json")),
            (ev::RUN_DIR, p("run")),
            (ev::CORE_VERSION, VERSION.to_owned()),
        ]);
        Self { d, fake, env }
    }

    fn sock(&self) -> PathBuf {
        self.d.join("m.sock")
    }

    fn data(&self) -> PathBuf {
        self.d.join("data/freevpn.json")
    }

    fn run_dir(&self) -> PathBuf {
        self.d.join("run")
    }

    fn bin_path(&self) -> PathBuf {
        self.d.join("mod/bin/awgm-warpscout")
    }

    fn install_scanner_script(&self, body: &str) -> PathBuf {
        let bin_dir = self.d.join("mod/bin");
        std::fs::create_dir_all(&bin_dir).unwrap();
        let path = self.bin_path();
        install_executable_script(&path, body);
        path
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
        let mut events = self.hits("POST", "/events");
        let env = self.env.clone();
        let (stop, rx) = oneshot::channel::<()>();
        let mut task = tokio::spawn(run(move |k| env.get(k).cloned(), async move {
            let _ = rx.await;
        }));
        tokio::select! {
            _ = ready.recv() => {}
            c = &mut task => panic!("модуль вышел до ready: {c:?}"),
        }
        loop {
            tokio::select! {
                rec = events.recv() => {
                    if let Some(r) = rec
                        && r.body["resource"] == "freevpn.state"
                        && r.body["reason"] == "ready"
                    {
                        break;
                    }
                }
                c = &mut task => panic!("модуль вышел до публикации ready: {c:?}"),
            }
        }
        Running { task, stop, events }
    }

    /// Детерминированно применяет `CoreEvent::Viewers` и ждёт его обработки модулем
    /// через FIFO-барьер `CoreEvent::TunnelChanged -> freevpn.state(tunnel_changed)` без sleep.
    async fn sync_viewers(&self, m: &mut Running, present: bool) {
        self.fake.emit(CoreEvent::Viewers { present });
        self.fake.emit(CoreEvent::TunnelChanged {
            id: "t-abcdef".parse().unwrap(),
        });
        loop {
            tokio::select! {
                rec = m.events.recv() => {
                    let r = rec.expect("events channel open");
                    if r.body["resource"] == "freevpn.state"
                        && r.body["reason"] == "tunnel_changed"
                    {
                        return;
                    }
                }
                c = &mut m.task => panic!("модуль вышел во время sync_viewers: {c:?}"),
            }
        }
    }

    async fn api(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
        let s = tokio::net::UnixStream::connect(self.sock()).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s))
            .await
            .unwrap();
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
        let b = resp.into_body().collect().await.unwrap().to_bytes();
        let value = if b.is_empty() {
            Value::Null
        } else {
            serde_json::from_slice(&b)
                .unwrap_or_else(|_| Value::String(String::from_utf8_lossy(&b).into_owned()))
        };
        (status, value)
    }

    async fn import_warp(&self) {
        let (s, v) = self
            .api(
                "POST",
                "/api/m/freevpn/account/import",
                &json!({"raw": warp_conf()}).to_string(),
            )
            .await;
        assert_eq!(s, 200, "import warp failed: {v}");
    }

    /// Ждёт финального события потока `freevpn.scan` (`running == false`) для конкретного `run_id`.
    async fn wait_scan_finished(&self, m: &mut Running, run_id: u64) -> Value {
        loop {
            tokio::select! {
                rec = m.events.recv() => {
                    let r = rec.expect("events channel open");
                    if r.body["stream"] == "freevpn.scan"
                        && r.body["data"]["runId"].as_u64() == Some(run_id)
                        && r.body["data"]["running"] == false
                    {
                        break;
                    }
                }
                c = &mut m.task => panic!("модуль вышел до завершения scan: {c:?}"),
            }
        }
        let (s, state) = self.api("GET", "/api/m/freevpn/state", "").await;
        assert_eq!(s, 200, "{state}");
        assert_eq!(state["scanner"]["running"], false, "{state}");
        state
    }

    /// Ждёт финального события потока `freevpn.find_junk` (`running == false`) для конкретного `run_id`.
    async fn wait_find_junk_finished(&self, m: &mut Running, run_id: u64) -> Value {
        loop {
            tokio::select! {
                rec = m.events.recv() => {
                    let r = rec.expect("events channel open");
                    if r.body["stream"] == "freevpn.find_junk"
                        && r.body["data"]["runId"].as_u64() == Some(run_id)
                        && r.body["data"]["running"] == false
                    {
                        break;
                    }
                }
                c = &mut m.task => panic!("модуль вышел до завершения find-junk: {c:?}"),
            }
        }
        let (s, state) = self.api("GET", "/api/m/freevpn/state", "").await;
        assert_eq!(s, 200, "{state}");
        assert_eq!(state["findJunk"]["running"], false, "{state}");
        state
    }

    /// Ждёт первого `hit` в потоке `freevpn.scan` для конкретного `run_id` без sleep/polling.
    async fn wait_scan_hit(&self, m: &mut Running, run_id: u64) {
        loop {
            tokio::select! {
                rec = m.events.recv() => {
                    let r = rec.expect("events channel open");
                    if r.body["stream"] == "freevpn.scan"
                        && r.body["data"]["runId"].as_u64() == Some(run_id)
                        && r.body["data"]["hits"].as_array().is_some_and(|a| !a.is_empty())
                    {
                        return;
                    }
                }
                c = &mut m.task => panic!("модуль вышел до получения hit: {c:?}"),
            }
        }
    }

    /// Ждёт события потока `freevpn.find_junk` для `run_id`, когда попытка 1 в `best` и стартовала попытка 2.
    async fn wait_find_junk_attempt2(&self, m: &mut Running, run_id: u64) {
        loop {
            tokio::select! {
                rec = m.events.recv() => {
                    let r = rec.expect("events channel open");
                    if r.body["stream"] == "freevpn.find_junk"
                        && r.body["data"]["runId"].as_u64() == Some(run_id)
                        && r.body["data"]["attempt"].as_u64() == Some(2)
                        && r.body["data"]["best"]["attempt"].as_u64() == Some(1)
                    {
                        return;
                    }
                }
                c = &mut m.task => panic!("модуль вышел до старта попытки 2 find-junk: {c:?}"),
            }
        }
    }
}

#[test]
fn b22_scanner_binary_detection_requires_regular_executable_in_module_bin() {
    let tmp = TmpDir::new("scanner-detect");
    assert!(scanner_binary_path(&tmp).is_none());

    let bin_dir = tmp.join("bin");
    std::fs::create_dir_all(&bin_dir).unwrap();
    assert!(scanner_binary_path(&tmp).is_none());

    // Неисполняемый файл отклоняется.
    let bin = bin_dir.join("awgm-warpscout");
    std::fs::write(&bin, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o644)).unwrap();
    assert!(scanner_binary_path(&tmp).is_none());

    // Исполняемый регулярный файл принимается.
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(scanner_binary_path(&tmp).as_deref(), Some(bin.as_path()));

    // Симлинк на исполняемый файл отклоняется (безопасность AWGM_MODULE_DIR/bin).
    let real = tmp.join("real-bin");
    std::fs::write(&real, "#!/bin/sh\nexit 0\n").unwrap();
    std::fs::set_permissions(&real, std::fs::Permissions::from_mode(0o755)).unwrap();
    std::fs::remove_file(&bin).unwrap();
    symlink(&real, &bin).unwrap();
    assert!(scanner_binary_path(&tmp).is_none());
}

#[tokio::test]
async fn b20_b21_b22_b24_scan_end_to_end_invokes_warpscout_parses_jsonl_and_bounds_hits() {
    let h = Harness::new("scan-e2e").await;
    let stdin_cap = h.d.join("stdin.json");
    let argv_cap = h.d.join("argv.txt");
    let env_cap = h.d.join("env.txt");
    h.install_scanner_script(&format!(
        r#"cat > '{stdin}'
printf '%s' "$*" > '{argv}'
env > '{env}'
printf 'noise line without brace\n'
printf '{{"broken json\n'
printf '{{"type":"start","total":4,"version":"1.0.0"}}\n'
printf '{{"type":"progress","done":2,"total":4,"hits":2}}\n'
printf '{{"type":"hit","endpoint":"162.159.192.1:2408","handshake_ms":10,"ping_ms":0,"colo":"HEL","loc":"FI","warp":"on","tg_ok":false}}\n'
printf '{{"type":"hit","endpoint":"162.159.192.2:2408","handshake_ms":15,"ping_ms":42,"colo":"FRA","loc":"DE","warp":"on","tg_ok":true}}\n'
printf '{{"type":"hit","endpoint":"162.159.192.2:2408","handshake_ms":11,"ping_ms":19,"colo":"FRA","loc":"DE","warp":"on","tg_ok":true}}\n'
printf '{{"type":"hit","endpoint":"162.159.192.3:2408","handshake_ms":12,"ping_ms":27,"colo":"AMS","loc":"NL","warp":"plus","tg_ok":false}}\n'
printf '{{"type":"done","scanned":4,"hits":3,"elapsed_ms":321,"aborted":false}}\n'
"#,
        stdin = stdin_cap.display(),
        argv = argv_cap.display(),
        env = env_cap.display(),
    ));

    let mut m = h.started().await;
    h.sync_viewers(&mut m, true).await;
    let (s, st0) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(s, 200, "{st0}");
    assert_eq!(st0["scannerAvailable"], true);

    // Без аккаунта -> 409 no_account.
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/start", "{}").await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.no_account")), "{v}");

    h.import_warp().await;

    // Невалидный ввод -> 400 до запуска бинаря.
    let (s, v) = h
        .api("POST", "/api/m/freevpn/scan/start", r#"{"timeoutMs":50}"#)
        .await;
    assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");
    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/scan/start",
            r#"{"ifname":"this_interface_name_is_too_long"}"#,
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");
    assert!(!stdin_cap.exists());

    // Реальный запуск с maxHits=2.
    let req = json!({
        "maxHits": 2,
        "maxCandidates": 50,
        "timeoutMs": 1200,
        "endpoints": ["162.159.192.1:2408", "162.159.192.2:2408", "162.159.192.3:2408"],
        "ifname": "eth3",
        "filters": {
            "protocol": "awg",
            "excludeColos": ["DME"],
            "allowedCountries": ["FI", "DE", "NL"],
            "maxRttMs": 100,
            "requireTelegram": true
        }
    });
    let (s, started) = h
        .api("POST", "/api/m/freevpn/scan/start", &req.to_string())
        .await;
    assert_eq!(s, 200, "{started}");
    assert_eq!(started["running"], true);
    assert_eq!(started["owner"], "manual");
    let run_id = started["runId"].as_u64().unwrap();
    assert!(run_id >= 1);

    let state = h.wait_scan_finished(&mut m, run_id).await;
    let sc = &state["scanner"];
    assert_eq!(sc["runId"], run_id);
    assert_eq!(sc["running"], false);
    assert_eq!(sc["aborted"], false);
    assert_eq!(sc["error"], Value::Null);
    assert_eq!(sc["done"], 4);
    assert_eq!(sc["total"], 4);
    assert_eq!(sc["elapsedMs"], 321);

    // 3 разных хита (1 дубль, 1 с ping_ms=0) обрезаны до maxHits=2 и отсортированы: 19ms, 27ms.
    let hits = sc["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 2, "{sc}");
    assert_eq!(hits[0]["endpoint"], "162.159.192.2:2408");
    assert_eq!(hits[0]["pingMs"], 19);
    assert_eq!(hits[0]["handshakeMs"], 11);
    assert_eq!(hits[0]["colo"], "FRA");
    assert_eq!(hits[0]["tgOk"], true);
    assert_eq!(hits[1]["endpoint"], "162.159.192.3:2408");
    assert_eq!(hits[1]["pingMs"], 27);

    // Контракт c-core/warpscout: пустой argv, пустой env, точный stdin JSON.
    assert_eq!(std::fs::read_to_string(&argv_cap).unwrap(), "");
    assert!(!std::fs::read_to_string(&env_cap).unwrap().contains(PRIV_KEY));
    let stdin_json: Value =
        serde_json::from_str(&std::fs::read_to_string(&stdin_cap).unwrap()).unwrap();
    assert_eq!(stdin_json["private_key"], PRIV_KEY);
    assert_eq!(stdin_json["peer_public_key"], WARP_PEER);
    assert_eq!(stdin_json["reserved"], json!([0, 0, 0]));
    assert_eq!(stdin_json["ifname"], "eth3");
    assert_eq!(stdin_json["max_hits"], 2);
    assert_eq!(stdin_json["timeout_ms"], 1200);
    assert_eq!(stdin_json["durability_pings"], 8);
    assert_eq!(stdin_json["durability_interval_ms"], 180);
    assert!(stdin_json["seed"].as_i64().unwrap() >= 0);
    assert_eq!(stdin_json["probe_tg"], true);
    assert_eq!(stdin_json["require_tg"], true);
    assert_eq!(stdin_json["awg"]["i"].as_array().unwrap().len(), 5);

    // После штатного завершения файл владения warpscout.pid очищен.
    assert!(!h.run_dir().join(WARPSCOUT_PID_FILE).exists());

    // Секрет не утёк ни в state, ни в события freevpn.scan.
    assert!(!state.to_string().contains(PRIV_KEY));
    let scan_events: Vec<Value> = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/events" && r.body["stream"] == "freevpn.scan")
        .map(|r| r.body)
        .collect();
    assert!(!scan_events.is_empty(), "ожидались события потока freevpn.scan");
    assert!(scan_events.iter().all(|e| !e.to_string().contains(PRIV_KEY)));

    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn b17_b18_b23_b25_scan_busy_active_key_blocks_all_account_mutations_and_stop_preserves_hits() {
    let h = Harness::new("scan-stop").await;
    let hold_fifo = h.d.join("hold.fifo");
    mkfifo(&hold_fifo);
    h.install_scanner_script(&format!(
        r#"cat >/dev/null
printf '{{"type":"start","total":10,"version":"1.0.0"}}\n'
printf '{{"type":"hit","endpoint":"162.159.192.9:2408","handshake_ms":9,"ping_ms":21,"colo":"HEL","loc":"FI","warp":"on","tg_ok":false}}\n'
exec cat '{hold}' >/dev/null 2>&1
"#,
        hold = hold_fifo.display(),
    ));

    let mut m = h.started().await;
    h.sync_viewers(&mut m, true).await;
    h.import_warp().await;

    let (s, v) = h.api("POST", "/api/m/freevpn/scan/start", "{}").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["running"], true);
    let run_id_1 = v["runId"].as_u64().unwrap();

    // Детерминированно ждём первый hit через поток freevpn.scan (без sleep).
    h.wait_scan_hit(&mut m, run_id_1).await;

    // Повторный scan/start и find-junk/start -> 409 scanner_busy.
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/start", "{}").await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/find-junk/start", "{}").await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v}");

    // G3 (B17/B18): пока скан держит ключ, ВСЕ мутации аккаунта и apply(reuseAccount=true)
    // обязаны возвращать 409 freevpn.key_in_use.
    let create = json!({
        "action": "create", "provider": "warp", "mode": "kernel", "name": "WARP-Race",
        "endpoint": "162.159.192.9:2408", "protocol": "awg", "reuseAccount": true
    });
    let (s, v) = h
        .api("POST", "/api/m/freevpn/apply", &create.to_string())
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");

    let (s, v) = h
        .api("POST", "/api/m/freevpn/account/register", r#"{"force":true}"#)
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");

    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/account/import",
            &json!({"raw": warp_conf()}).to_string(),
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");

    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/account/import",
            &json!({"raw": warp_conf_with(PRIV_KEY_2)}).to_string(),
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");

    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/account/license",
            r#"{"license":"KEY-DURING-SCAN"}"#,
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");

    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/account/address",
            r#"{"address":"172.16.0.99"}"#,
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");

    let (s, v) = h.api("POST", "/api/m/freevpn/account/delete", "").await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");

    // Остановка: процесс завершён, частичный хит сохранён, aborted=true.
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/stop", "").await;
    assert_eq!((s, v), (200, json!({"stopped": true})));

    let (_, st) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(st["scanner"]["running"], false);
    assert_eq!(st["scanner"]["aborted"], true);
    assert_eq!(st["scanner"]["hits"].as_array().unwrap().len(), 1);
    assert_eq!(st["scanner"]["hits"][0]["endpoint"], "162.159.192.9:2408");

    // После остановки сканера мутации аккаунта снова разрешены.
    let (s, addr_out) = h
        .api(
            "POST",
            "/api/m/freevpn/account/address",
            r#"{"address":"172.16.0.99"}"#,
        )
        .await;
    assert_eq!(s, 200, "{addr_out}");
    assert_eq!(addr_out["addressV4"], "172.16.0.99");

    // Идемпотентность повторного stop.
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/stop", "").await;
    assert_eq!((s, v), (200, json!({"stopped": true})));

    // Слот свободен: сразу можно запустить следующий скан; остановка модуля снимет его (B64).
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/start", "{}").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(v["running"], true);
    let run_id_2 = v["runId"].as_u64().unwrap();
    h.wait_scan_hit(&mut m, run_id_2).await;

    assert_eq!(m.stop().await, exit::OK);
    assert!(!h.run_dir().join(WARPSCOUT_PID_FILE).exists());
}

#[tokio::test]
async fn b22_scan_enforces_stdout_line_limit_stderr_redaction_and_error_reporting() {
    let h = Harness::new("scan-errors").await;

    // 1. Строка JSONL > 1 MiB даёт явную ошибку (не тихий пустой успех).
    h.install_scanner_script(
        r#"cat >/dev/null
printf '{"type":"progress","message":"'
dd if=/dev/zero bs=1024 count=1030 2>/dev/null | tr '\0' 'a'
printf '"}\n'
"#,
    );
    let mut m = h.started().await;
    h.sync_viewers(&mut m, true).await;
    h.import_warp().await;

    let (s, v) = h.api("POST", "/api/m/freevpn/scan/start", "{}").await;
    assert_eq!(s, 200, "{v}");
    let st = h.wait_scan_finished(&mut m, v["runId"].as_u64().unwrap()).await;
    let err = st["scanner"]["error"].as_str().unwrap_or("");
    assert!(err.contains("превышает предел"), "ожидалась ошибка лимита строки: {st}");

    // 2. Ненулевой выход с огромным stderr и секретом внутри -> ошибка ограничена и секрет вырезан.
    h.install_scanner_script(&format!(
        r#"cat >/dev/null
printf 'boom secret=%s ' '{PRIV_KEY}' >&2
dd if=/dev/zero bs=1024 count=6 2>/dev/null | tr '\0' 'e' >&2
exit 2
"#
    ));
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/start", "{}").await;
    assert_eq!(s, 200, "{v}");
    let st = h.wait_scan_finished(&mut m, v["runId"].as_u64().unwrap()).await;
    let err = st["scanner"]["error"].as_str().unwrap_or("");
    assert!(err.contains("кодом 2"), "ожидался код выхода 2: {st}");
    assert!(err.len() <= MAX_SCAN_ERROR_BYTES, "ошибка не ограничена: {}", err.len());
    assert!(!err.contains(PRIV_KEY), "утечка приватного ключа через stderr: {err}");

    // 3. JSON-событие {"type":"error","message":...} сохраняется в scanner.error.
    h.install_scanner_script(
        r#"cat >/dev/null
printf '{"type":"error","message":"SO_BINDTODEVICE(eth99) failed: No such device"}\n'
exit 2
"#,
    );
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/start", "{}").await;
    assert_eq!(s, 200, "{v}");
    let st = h.wait_scan_finished(&mut m, v["runId"].as_u64().unwrap()).await;
    let err = st["scanner"]["error"].as_str().unwrap_or("");
    assert!(err.contains("SO_BINDTODEVICE"), "ожидалось сообщение из error-события: {st}");

    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn b28_b29_b30_scan_adaptive_tries_alternative_mask_and_attaches_winning_awg() {
    let h = Harness::new("scan-adaptive").await;
    let counter = h.d.join("count");
    h.install_scanner_script(&format!(
        r#"cat >/dev/null
n=0
if [ -f '{counter}' ]; then n=$(cat '{counter}'); fi
n=$((n + 1))
echo "$n" > '{counter}'
printf '{{"type":"start","total":5,"version":"1.0.0"}}\n'
if [ "$n" -ge 2 ]; then
  printf '{{"type":"hit","endpoint":"162.159.193.7:2408","handshake_ms":13,"ping_ms":24,"colo":"FRA","loc":"DE","warp":"on","tg_ok":false}}\n'
  printf '{{"type":"done","scanned":5,"hits":1,"elapsed_ms":40,"aborted":false}}\n'
else
  printf '{{"type":"done","scanned":5,"hits":0,"elapsed_ms":30,"aborted":false}}\n'
fi
"#,
        counter = counter.display(),
    ));

    let mut m = h.started().await;
    h.sync_viewers(&mut m, true).await;
    h.import_warp().await;

    // Задаём флаги AWG 3.0/3.1 в конфигурации, чтобы проверить их перенос на победившую маску.
    let cfg = json!({
        "profileMode": "single",
        "autoRename": true,
        "profiles": [],
        "awg": {
            "signatureProfile": "quic_initial",
            "jc": 4, "jmin": 20, "jmax": 60,
            "timingJitter": true,
            "contentPadding": "16-64",
            "randomTrailers": true,
            "disableCookies": true
        }
    });
    let (s, v) = h
        .api("POST", "/api/m/freevpn/config", &cfg.to_string())
        .await;
    assert_eq!(s, 200, "{v}");

    let req = json!({
        "maxHits": 5,
        "filters": {
            "protocol": "awg",
            "adaptive": true,
            "searchSeconds": 12
        }
    });
    let (s, v) = h
        .api("POST", "/api/m/freevpn/scan/start", &req.to_string())
        .await;
    assert_eq!(s, 200, "{v}");

    let st = h.wait_scan_finished(&mut m, v["runId"].as_u64().unwrap()).await;
    assert_eq!(std::fs::read_to_string(&counter).unwrap().trim(), "2");
    let hits = st["scanner"]["hits"].as_array().unwrap();
    assert_eq!(hits.len(), 1, "{st}");
    assert_eq!(hits[0]["endpoint"], "162.159.193.7:2408");
    let won = &hits[0]["awg"];
    assert!(won.is_object(), "победившая маска должна быть прикреплена к hit: {st}");
    assert_eq!(won["timingJitter"], true);
    assert_eq!(won["contentPadding"], "16-64");
    assert_eq!(won["randomTrailers"], true);
    assert_eq!(won["disableCookies"], true);

    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn b31_b32_b33_b35_b36_find_junk_workflow_ranks_completed_stops_at_threshold_and_applies() {
    let h = Harness::new("findjunk-e2e").await;
    let counter = h.d.join("fj_count");
    let ifaces = h.d.join("fj_ifaces");
    h.install_scanner_script(&format!(
        r#"cfg=$(cat)
printf '%s\n' "$cfg" >> '{ifaces}'
n=0
if [ -f '{counter}' ]; then n=$(cat '{counter}'); fi
n=$((n + 1))
echo "$n" > '{counter}'
printf '{{"type":"start","total":15,"version":"1.0.0"}}\n'
if [ "$n" -eq 1 ]; then
  printf '{{"type":"hit","endpoint":"162.159.192.1:2408","handshake_ms":8,"ping_ms":15,"colo":"HEL","loc":"FI","warp":"on","tg_ok":false}}\n'
  printf '{{"type":"done","scanned":1,"hits":1,"elapsed_ms":20,"aborted":false}}\n'
else
  i=1
  while [ "$i" -le 15 ]; do
    printf '{{"type":"hit","endpoint":"162.159.192.%d:2408","handshake_ms":10,"ping_ms":25,"colo":"FRA","loc":"DE","warp":"on","tg_ok":false}}\n' "$i"
    i=$((i + 1))
  done
  printf '{{"type":"done","scanned":15,"hits":15,"elapsed_ms":55,"aborted":false}}\n'
fi
"#,
        counter = counter.display(),
        ifaces = ifaces.display(),
    ));

    let mut m = h.started().await;
    h.sync_viewers(&mut m, true).await;
    h.import_warp().await;

    // Фиксируем сторонние настройки конфигурации, чтобы убедиться в узком применении (B35).
    let cfg = json!({
        "profileMode": "single",
        "scanInterface": "eth2",
        "autoRename": false,
        "profiles": [],
        "awg": {"signatureProfile": "none", "jc": 0, "jmin": 0, "jmax": 0}
    });
    let (s, v) = h
        .api("POST", "/api/m/freevpn/config", &cfg.to_string())
        .await;
    assert_eq!(s, 200, "{v}");

    let start_req = json!({
        "i1Profile": "quic_initial",
        "domains": "ya.ru, vk.com",
        "maxAttempts": 5,
        "thresholdPct": 80,
        "perSubnet": 1,
        "ifname": "ppp0",
        "autoApply": false
    });
    let (s, fj0) = h
        .api("POST", "/api/m/freevpn/find-junk/start", &start_req.to_string())
        .await;
    assert_eq!(s, 200, "{fj0}");
    assert_eq!(fj0["running"], true);
    assert_eq!(fj0["scanInterface"], "ppp0");
    let run_id = fj0["runId"].as_u64().unwrap();

    let st = h.wait_find_junk_finished(&mut m, run_id).await;
    let fj = &st["findJunk"];
    assert_eq!(fj["runId"], run_id);
    assert_eq!(fj["running"], false);
    assert_eq!(fj["aborted"], false);
    assert_eq!(fj["applied"], false);
    assert_eq!(std::fs::read_to_string(&counter).unwrap().trim(), "2");

    let attempts = fj["attempts"].as_array().unwrap();
    assert_eq!(attempts.len(), 2, "{fj}");
    assert_eq!(attempts[0]["incomplete"], true);
    assert_eq!(attempts[1]["incomplete"], false);
    assert_eq!(attempts[1]["goodEnough"], true);
    assert_eq!(attempts[1]["pct"], 100);
    assert_eq!(fj["best"]["attempt"], 2);
    assert_eq!(attempts[0]["domain"], "ya.ru");
    assert_eq!(attempts[1]["domain"], "vk.com");

    // Все попытки получили зафиксированный ifname="ppp0".
    let captured_raw = std::fs::read_to_string(&ifaces).unwrap();
    let lines: Vec<&str> = captured_raw.lines().collect();
    assert_eq!(lines.len(), 2);
    for line in lines {
        let j: Value = serde_json::from_str(line).unwrap();
        assert_eq!(j["ifname"], "ppp0");
        assert_eq!(j["concurrency"], 24);
        assert_eq!(j["durability_pings"], 3);
    }

    // Неверный runId -> 409 run_id_mismatch.
    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/find-junk/apply",
            &json!({"runId": run_id + 1}).to_string(),
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.run_id_mismatch")), "{v}");

    // Незавершённая попытка #1 -> 409 no_working_attempt.
    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/find-junk/apply",
            &json!({"runId": run_id, "attempt": 1}).to_string(),
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.no_working_attempt")), "{v}");

    // Применение лучшей попытки с переопределениями AWG 3.0/3.1 (B35).
    let apply_req = json!({
        "runId": run_id,
        "attempt": 0,
        "timingJitter": true,
        "contentPadding": "12-64",
        "randomTrailers": true,
        "disableCookies": true
    });
    let (s, applied_awg) = h
        .api("POST", "/api/m/freevpn/find-junk/apply", &apply_req.to_string())
        .await;
    assert_eq!(s, 200, "{applied_awg}");
    assert_eq!(applied_awg["timingJitter"], true);
    assert_eq!(applied_awg["contentPadding"], "12-64");
    assert_eq!(applied_awg["randomTrailers"], true);
    assert_eq!(applied_awg["disableCookies"], true);
    assert_eq!(applied_awg["signatureProfile"], "quic_initial");

    // Проверяем, что обновился только config.awg, а scanInterface и autoRename не тронуты.
    let disk: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk["config"]["scanInterface"], "eth2");
    assert_eq!(disk["config"]["autoRename"], false);
    assert_eq!(disk["config"]["awg"]["contentPadding"], "12-64");
    assert_eq!(disk["config"]["awg"]["timingJitter"], true);

    let (_, st_after) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(st_after["findJunk"]["applied"], true);
    assert_eq!(st_after["findJunk"]["appliedAttempt"], 2);
    assert!(!st_after.to_string().contains(PRIV_KEY));

    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn b17_b34_b35_find_junk_stop_preserves_best_guards_active_key_and_auto_apply_persists() {
    let h = Harness::new("findjunk-stop").await;
    let counter = h.d.join("fj_stop_count");
    let hold_fifo = h.d.join("fj_hold.fifo");
    mkfifo(&hold_fifo);
    h.install_scanner_script(&format!(
        r#"cat >/dev/null
n=0
if [ -f '{counter}' ]; then n=$(cat '{counter}'); fi
n=$((n + 1))
echo "$n" > '{counter}'
printf '{{"type":"start","total":15,"version":"1.0.0"}}\n'
if [ "$n" -eq 1 ]; then
  i=1
  while [ "$i" -le 9 ]; do
    printf '{{"type":"hit","endpoint":"162.159.192.%d:2408","handshake_ms":10,"ping_ms":30,"colo":"HEL","loc":"FI","warp":"on","tg_ok":false}}\n' "$i"
    i=$((i + 1))
  done
  printf '{{"type":"done","scanned":15,"hits":9,"elapsed_ms":30,"aborted":false}}\n'
else
  exec cat '{hold}' >/dev/null 2>&1
fi
"#,
        counter = counter.display(),
        hold = hold_fifo.display(),
    ));

    let mut m = h.started().await;
    h.sync_viewers(&mut m, true).await;
    h.import_warp().await;

    let (s, fj0) = h
        .api(
            "POST",
            "/api/m/freevpn/find-junk/start",
            r#"{"i1Profile":"dns","maxAttempts":5,"thresholdPct":95,"perSubnet":1}"#,
        )
        .await;
    assert_eq!(s, 200, "{fj0}");
    let run_id = fj0["runId"].as_u64().unwrap();

    // Детерминированно ждём завершения попытки 1 и старта попытки 2 через поток freevpn.find_junk.
    h.wait_find_junk_attempt2(&mut m, run_id).await;

    // Пока идёт find-junk — apply запрещён (409 scanner_busy), а мутации аккаунта — 409 key_in_use (G3/B17).
    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/find-junk/apply",
            &json!({"runId": run_id}).to_string(),
        )
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.scanner_busy")), "{v}");
    let (s, v) = h.api("POST", "/api/m/freevpn/account/delete", "").await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");
    let (s, v) = h
        .api("POST", "/api/m/freevpn/account/register", r#"{"force":true}"#)
        .await;
    assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.key_in_use")), "{v}");

    // Останавливаем: попытка 1 сохраняется как best, runId действует для ручного apply.
    let (s, v) = h.api("POST", "/api/m/freevpn/find-junk/stop", "").await;
    assert_eq!((s, v), (200, json!({"stopped": true})));

    let (_, st) = h.api("GET", "/api/m/freevpn/state", "").await;
    assert_eq!(st["findJunk"]["running"], false);
    assert_eq!(st["findJunk"]["aborted"], true);
    assert_eq!(st["findJunk"]["best"]["attempt"], 1);
    assert_eq!(st["findJunk"]["best"]["working"], 9);

    let (s, awg) = h
        .api(
            "POST",
            "/api/m/freevpn/find-junk/apply",
            &json!({"runId": run_id}).to_string(),
        )
        .await;
    assert_eq!(s, 200, "{awg}");
    assert_eq!(awg["signatureProfile"], "dns");

    // Теперь проверяем autoApply=true с мгновенным порогом.
    h.install_scanner_script(
        r#"cat >/dev/null
printf '{"type":"start","total":15,"version":"1.0.0"}\n'
i=1
while [ "$i" -le 15 ]; do
  printf '{"type":"hit","endpoint":"162.159.195.%d:2408","handshake_ms":8,"ping_ms":20,"colo":"HEL","loc":"FI","warp":"on","tg_ok":false}\n' "$i"
  i=$((i + 1))
done
printf '{"type":"done","scanned":15,"hits":15,"elapsed_ms":25,"aborted":false}\n'
"#,
    );
    let (s, v) = h
        .api(
            "POST",
            "/api/m/freevpn/find-junk/start",
            r#"{"i1Profile":"stun","maxAttempts":2,"thresholdPct":90,"perSubnet":1,"autoApply":true}"#,
        )
        .await;
    assert_eq!(s, 200, "{v}");
    let st = h.wait_find_junk_finished(&mut m, v["runId"].as_u64().unwrap()).await;
    assert_eq!(st["findJunk"]["applied"], true);
    assert_eq!(st["findJunk"]["appliedAttempt"], 1);
    let disk: Value = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    assert_eq!(disk["config"]["awg"]["signatureProfile"], "stun");

    assert_eq!(m.stop().await, exit::OK);
}

#[tokio::test]
async fn b23_b64_sigkill_reaps_stubborn_process_and_viewers_gates_scan_stream() {
    // Часть 1 (B23): SIGTERM -> SIGKILL на процессе, игнорирующем SIGTERM, без sleep и без elapsed().
    let tmp = TmpDir::new("sigkill-fallback");
    let hold_fifo = tmp.join("stubborn.fifo");
    mkfifo(&hold_fifo);
    let pid_file = tmp.join("stubborn.pid");
    let stubborn = tmp.join("awgm-warpscout");
    install_executable_script(
        &stubborn,
        &format!(
            "trap '' TERM\ncat >/dev/null\necho $$ > '{pid}'\nprintf '{{\"type\":\"start\",\"total\":5}}\\n'\nexec cat '{hold}' >/dev/null 2>&1",
            pid = pid_file.display(),
            hold = hold_fifo.display(),
        ),
    );

    let params = ScanParams {
        private_key: PRIV_KEY.to_owned(),
        peer_public_key: WARP_PEER.to_owned(),
        preshared_key: String::new(),
        tunnel_ip: "172.16.0.2".to_owned(),
        reserved: [0, 0, 0],
        endpoints: vec!["162.159.192.1:2408".to_owned()],
        prefixes: vec!["162.159.192.0/24".to_owned()],
        ports: vec![2408],
        exclude_endpoints: Vec::new(),
        max_candidates: 1,
        concurrency: 1,
        pps: 10,
        timeout_ms: 1000,
        deadline_ms: 5000,
        max_hits: 1,
        seed: 1,
        ifname: String::new(),
        fwmark: 0,
        awg: Default::default(),
        ping_ip: "1.1.1.1".to_owned(),
        probe_trace: false,
        trace_ip: "104.16.132.229".to_owned(),
        trace_host: "cp.cloudflare.com".to_owned(),
        probe_tg: false,
        exclude_colos: Vec::new(),
        allowed_countries: Vec::new(),
        max_rtt_ms: 0,
        require_trace: false,
        require_tg: false,
        emit_rejects: false,
        durability_pings: 0,
        durability_interval_ms: 0,
    };

    let (cancel_tx, mut cancel_rx) = watch::channel(false);
    let mut events = Vec::<EngineEvent>::new();
    let res = run_warpscout_process(
        Path::new(&stubborn),
        &params,
        &mut cancel_rx,
        Instant::now() + Duration::from_secs(30),
        Duration::from_millis(120),
        |ev| {
            // Детерминированно отменяем ровно в момент получения события "start" от дочернего процесса.
            if ev.kind == "start" {
                let _ = cancel_tx.send(true);
            }
            events.push(ev);
        },
    )
    .await
    .expect("cancelled cleanly");
    assert_eq!(res, ProcessOutcome::Cancelled);
    assert!(events.iter().any(|e| e.kind == "start"));
    let stubborn_pid: u32 = std::fs::read_to_string(&pid_file)
        .expect("pid written")
        .trim()
        .parse()
        .expect("pid u32");
    assert!(
        !Path::new(&format!("/proc/{stubborn_pid}")).exists(),
        "упрямый процесс {stubborn_pid} должен быть завершён и подобран через SIGKILL"
    );

    // Часть 2: CoreEvent::Viewers { present: false } подавляет публикацию потока freevpn.scan (без sleep).
    let h = Harness::new("viewers-gate").await;
    let ready_fifo = h.d.join("ready.fifo");
    let hold_fifo2 = h.d.join("hold2.fifo");
    mkfifo(&ready_fifo);
    mkfifo(&hold_fifo2);
    h.install_scanner_script(&format!(
        r#"cat >/dev/null
printf '{{"type":"start","total":1,"version":"1.0.0"}}\n'
printf '{{"type":"hit","endpoint":"162.159.192.5:2408","handshake_ms":8,"ping_ms":22,"colo":"HEL","loc":"FI","warp":"on","tg_ok":false}}\n'
printf 'READY\n' > '{ready}'
exec cat '{hold}' >/dev/null 2>&1
"#,
        ready = ready_fifo.display(),
        hold = hold_fifo2.display(),
    ));
    let mut m = h.started().await;
    h.import_warp().await;
    h.sync_viewers(&mut m, false).await;

    let ready_path = ready_fifo.clone();
    let ready_wait = tokio::task::spawn_blocking(move || {
        std::fs::read_to_string(&ready_path).expect("read ready fifo")
    });

    let (s, v) = h.api("POST", "/api/m/freevpn/scan/start", "{}").await;
    assert_eq!(s, 200, "{v}");
    assert_eq!(ready_wait.await.unwrap().trim(), "READY");

    // scan/stop синхронно дожидается завершения фоновой задачи сканера.
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/stop", "").await;
    assert_eq!((s, v), (200, json!({"stopped": true})));

    let scan_streams_when_hidden = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/events" && r.body["stream"] == "freevpn.scan")
        .count();
    assert_eq!(
        scan_streams_when_hidden, 0,
        "при viewers.present=false поток freevpn.scan не публикуется"
    );

    // После viewers.present=true поток снова публикуется.
    h.install_scanner_script(
        r#"cat >/dev/null
printf '{"type":"start","total":1,"version":"1.0.0"}\n'
printf '{"type":"hit","endpoint":"162.159.192.5:2408","handshake_ms":8,"ping_ms":22,"colo":"HEL","loc":"FI","warp":"on","tg_ok":false}\n'
printf '{"type":"done","scanned":1,"hits":1,"elapsed_ms":15,"aborted":false}\n'
"#,
    );
    h.sync_viewers(&mut m, true).await;
    let (s, v) = h.api("POST", "/api/m/freevpn/scan/start", "{}").await;
    assert_eq!(s, 200, "{v}");
    let st = h.wait_scan_finished(&mut m, v["runId"].as_u64().unwrap()).await;
    assert_eq!(st["scanner"]["hits"].as_array().unwrap().len(), 1);
    let scan_streams_when_visible = h
        .fake
        .requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/events" && r.body["stream"] == "freevpn.scan")
        .count();
    assert!(scan_streams_when_visible >= 1);

    assert_eq!(MAX_ENGINE_LINE_BYTES, 1024 * 1024);
    assert_eq!(m.stop().await, exit::OK);
}

#[cfg(target_os = "linux")]
#[tokio::test]
async fn b62_b65_startup_cleanup_reaps_verified_orphan_warpscout_and_spares_foreign_processes() {
    let h = Harness::new("orphan-cleanup").await;
    let bin = h.install_scanner_script(
        r#"printf 'READY\n'
IFS= read -r _
"#,
    );

    // Посторонний процесс в другом каталоге (не принадлежит нашему AWGM_MODULE_DIR).
    let foreign_dir = h.d.join("foreign_mod/bin");
    std::fs::create_dir_all(&foreign_dir).unwrap();
    let foreign_bin = foreign_dir.join("awgm-warpscout");
    install_executable_script(&foreign_bin, "printf 'READY\\n'\nIFS= read -r _");

    // 1. Запускаем чужой процесс (отдельная группа процессов) и ждём READY по pipe.
    let mut foreign_cmd = Command::new(&foreign_bin);
    foreign_cmd
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut foreign_child = foreign_cmd.spawn().expect("spawn foreign");
    let _foreign_stdin = foreign_child.stdin.take().unwrap();
    let mut foreign_out = BufReader::new(foreign_child.stdout.take().unwrap());
    let mut line = String::new();
    foreign_out.read_line(&mut line).await.unwrap();
    assert_eq!(line.trim(), "READY");
    let foreign_pid = foreign_child.id().unwrap();
    let foreign_start = proc_starttime(foreign_pid);

    // 2. Сценарий B62 + pidfile: запускаем свой осиротевший awgm-warpscout с валидным warpscout.pid.
    let mut orphan1_cmd = Command::new(&bin);
    orphan1_cmd
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut orphan1 = orphan1_cmd.spawn().expect("spawn orphan1");
    let _orphan1_stdin = orphan1.stdin.take().unwrap();
    let mut orphan1_out = BufReader::new(orphan1.stdout.take().unwrap());
    line.clear();
    orphan1_out.read_line(&mut line).await.unwrap();
    assert_eq!(line.trim(), "READY");
    let orphan1_pid = orphan1.id().unwrap();
    let orphan1_start = proc_starttime(orphan1_pid);

    std::fs::create_dir_all(h.run_dir()).unwrap();
    let pid_file = h.run_dir().join(WARPSCOUT_PID_FILE);
    std::fs::write(
        &pid_file,
        json!({
            "pid": orphan1_pid,
            "starttime": orphan1_start,
            "exe": std::fs::canonicalize(&bin).unwrap().to_string_lossy()
        })
        .to_string(),
    )
    .unwrap();

    // Старт модуля БЕЗ AWGM_DATA_FILE (B65) обязан добить orphan1, удалить pidfile и не тронуть чужой процесс.
    assert!(!h.data().exists());
    let m1 = h.started().await;
    let status1 = orphan1.wait().await.expect("orphan1 exited");
    assert!(!status1.success(), "orphan1 должен быть завершён сигналом");
    assert!(!pid_file.exists(), "warpscout.pid должен быть очищен");
    assert!(
        proc_is_live(foreign_pid, foreign_start),
        "чужой процесс {foreign_pid} не должен быть затронут"
    );
    assert_eq!(m1.stop().await, exit::OK);

    // 3. Сценарий B62/B65 без warpscout.pid (авария до записи pidfile / чистый tmpfs):
    // очистка по /proc/<pid> с проверкой UID, pgrp==pid и точного пути AWGM_MODULE_DIR/bin/awgm-warpscout.
    let mut orphan2_cmd = Command::new(&bin);
    orphan2_cmd
        .process_group(0)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut orphan2 = orphan2_cmd.spawn().expect("spawn orphan2");
    let _orphan2_stdin = orphan2.stdin.take().unwrap();
    let mut orphan2_out = BufReader::new(orphan2.stdout.take().unwrap());
    line.clear();
    orphan2_out.read_line(&mut line).await.unwrap();
    assert_eq!(line.trim(), "READY");

    // Дополнительно подсовываем поддельный warpscout.pid с PID чужого процесса и неверным starttime (PID reuse):
    // чужой процесс обязан остаться жив, а поддельный pidfile — удалён.
    std::fs::write(
        &pid_file,
        json!({
            "pid": foreign_pid,
            "starttime": foreign_start.wrapping_add(9999),
            "exe": std::fs::canonicalize(&bin).unwrap().to_string_lossy()
        })
        .to_string(),
    )
    .unwrap();

    let cleaned = cleanup_orphaned_scanners(
        &h.d.join("mod"),
        &h.run_dir(),
        Duration::from_millis(200),
    )
    .await;
    assert_eq!(cleaned, 1, "должен быть очищен ровно один подтверждённый orphan2");
    let _ = orphan2.wait().await.expect("orphan2 exited");
    assert!(!pid_file.exists(), "поддельный warpscout.pid должен быть снят");
    assert!(
        proc_is_live(foreign_pid, foreign_start),
        "чужой процесс не должен быть убит при несовпадении exe/starttime"
    );

    // 4. Симлинк на месте warpscout.pid не читается и не удаляется по ссылке.
    let sentinel = h.d.join("keep-me.txt");
    std::fs::write(&sentinel, "do-not-delete").unwrap();
    symlink(&sentinel, &pid_file).unwrap();
    let cleaned_sym = cleanup_orphaned_scanners(
        &h.d.join("mod"),
        &h.run_dir(),
        Duration::from_millis(100),
    )
    .await;
    assert_eq!(cleaned_sym, 0);
    assert!(sentinel.exists(), "целевой файл за симлинком не должен быть затронут");
    assert!(pid_file.symlink_metadata().unwrap().file_type().is_symlink());

    // Аккуратно завершаем тестовый чужой процесс.
    drop(_foreign_stdin);
    let _ = foreign_child.wait().await;
}
