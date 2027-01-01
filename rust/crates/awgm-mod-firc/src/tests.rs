//! Тесты бинаря модуля FIRC: запуск, статус интеграции, операции жизненного цикла и отказы.

use super::*;
use crate::testutil::{exclusive_rules, write_control};
use awgm_devkit::rig::{Rig, Running};
use awgm_devkit::wired::{foreign_core, refuses_bad_data, wired};
use awgm_mod_firc::proxy::RESOURCE_DATA;
use awgm_mod_firc::{FIRC_SCHEMA, MINIMUM_VERSION, RESOURCE_STATUS};
use awgm_proto::events::HookName;
use awgm_proto::manifest::{Capability, Manifest, stamp};
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use serde_json::{Value, json};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use tokio::sync::mpsc;

mod package;
mod shared;
mod traffic;
mod v1;
mod watch;

const WRITES: &[(&str, &str, &str)] = &[
    ("POST", "/api/m/firc/adopt", ""),
    ("POST", "/api/m/firc/return", ""),
    ("POST", "/api/m/firc/enable", ""),
    ("POST", "/api/m/firc/disable", ""),
    ("POST", "/api/m/firc/restart", ""),
    ("POST", "/api/m/firc/install", ""),
    ("POST", "/api/m/firc/upgrade", ""),
];

struct H {
    rig: Rig,
    root: PathBuf,
}

impl H {
    async fn new(name: &str) -> H {
        let rig = Rig::new(name, NAME).await;
        let root = rig.d.join("root");
        fs::create_dir_all(rig.d.join("run")).unwrap();
        H { rig, root }
    }

    async fn started(&self) -> Running {
        let root = self.root.clone();
        self.rig.started(move |get, stop| run_at(root, move |k| get(k), stop)).await
    }

    fn script(&self, rel: &str, body: &str) -> PathBuf {
        self.rig
            .d
            .script(&format!("root/{rel}"), &format!("set -eu\n{body}"))
    }

    async fn call_at(&self, method: &str, path: &str, version: Option<&str>, body: &str) -> (u16, Value) {
        let headers: Vec<(&str, &str)> = version.map(|v| vec![(HEADER_CORE_VERSION, v)]).unwrap_or_default();
        awgm_devkit::rig::send(self.rig.sock(), method, path, &headers, body).await.unwrap()
    }

    async fn call(&self, method: &str, version: Option<&str>, body: &str) -> (u16, Value) {
        self.call_at(method, api::STATUS_PATH, version, body).await
    }

    async fn status(&self) -> (u16, Value) {
        self.call("GET", Some(VERSION), "").await
    }

    fn count(&self, method: &str, path: &str) -> usize {
        self.rig.count(&format!("{method} {path}"))
    }

    fn publish_reasons(&self) -> Vec<String> {
        self.rig
            .events()
            .into_iter()
            .filter(|e| e["resource"] == RESOURCE_STATUS)
            .filter_map(|e| e["reason"].as_str().map(str::to_owned))
            .collect()
    }

    async fn wait_for_publish(&self, reason: &str) -> bool {
        crate::testutil::wait_until(&self.rig.fake, || self.publish_reasons().iter().any(|r| r == reason)).await
    }
}


fn ready_root(root: &Path) {
    write_control(root, "0.11.0-1");
    fs::create_dir_all(root.join("opt/bin")).unwrap();
    fs::create_dir_all(root.join("opt/etc/firc")).unwrap();
    fs::create_dir_all(root.join("opt/etc/init.d")).unwrap();
    fs::write(root.join("opt/etc/firc/firc.conf"), "").unwrap();
}

fn write_owner(data: &Path, owner: &str) {
    fs::write(data, format!("{{\"schema\":1,\"owner\":\"{owner}\"}}")).unwrap();
}

fn install_default_scripts(h: &H) -> (PathBuf, PathBuf, PathBuf) {
    let args = h.rig.d.join("args.log");
    let s99 = h.rig.d.join("s99.log");
    let proc = h.rig.d.join("proc.log");
    let fircd = format!(
        "printf '%s\\n' \"$$ $*\" >> '{}'\n\
         case \" $* \" in\n\
           *\" --release \"*) printf '%s\\n' \"release $$\" >> '{}'; exit 0 ;;\n\
         esac\n\
         printf '%s\\n' \"start $$\" >> '{}'\n\
         trap 'printf \"%s\\n\" \"term $$\" >> \"{}\"; exit 0' TERM\n\
         printf '1' >&3\n\
         exec 3>&-\n\
         while :; do sleep 0.05; done",
        args.display(),
        proc.display(),
        proc.display(),
        proc.display()
    );
    h.script("opt/bin/fircd", &fircd);
    let init = format!("printf '%s\\n' \"$*\" >> '{}'\nexit 0", s99.display());
    h.script("opt/etc/init.d/S99firc", &init);
    (args, s99, proc)
}

fn first_pid(args: &Path) -> u32 {
    fs::read_to_string(args)
        .unwrap()
        .lines()
        .next()
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .parse()
        .unwrap()
}

// B39. Каркас подключён: старт, отказы, остановка, коды выхода.
#[tokio::test]
async fn firc_is_wired() {
    wired(async || Rig::new("wired", NAME).await, run, api::STATUS_PATH).await;
}

// B39/B7. Чужим ядром пишущие ручки отклоняются до действий; данные не меняются.
#[tokio::test]
async fn firc_b39_refuses_a_foreign_core() {
    let h = H::new("foreign").await;
    foreign_core(&h.rig, h.started().await, api::STATUS_PATH, WRITES).await;
    assert!(!h.rig.data().exists());
}

// B39. Состояние пакета читается в момент запроса: готовый пакет, версия ниже
// той, что нужна запуску (B35), и бинарь без пакета; модуль остаётся готовым.
#[tokio::test]
async fn firc_b39_status_reports_package_states_without_stopping_module() {
    let h = H::new("b39pkg").await;
    let m = h.started().await;
    assert_eq!(h.rig.requests(), ["GET /events", "POST /ready"]);
    assert_eq!(
        h.status().await,
        (200, json!({"state": "absent", "minVersion": MINIMUM_VERSION, "owner": "user", "running": false, "op": {"busy": false}}))
    );
    write_control(&h.root, "0.11.0-1");
    let (st, v) = h.status().await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(
        v,
        json!({"state": "ready", "version": "0.11.0-1", "minVersion": MINIMUM_VERSION,
               "owner": "user", "running": false, "op": {"busy": false}})
    );
    // Раздел отчёта диагностики — то же самое.
    assert_eq!(h.call_at("GET", awgm_proto::DIAGNOSTICS_PATH, Some(VERSION), "").await, (200, v));
    write_control(&h.root, "0.9.2-1");
    let (st, v) = h.status().await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["state"], "unsupported");
    assert_eq!(v["version"], "0.9.2-1");
    assert!(v["reason"].as_str().unwrap().contains("0.9.2-1"), "{v}");
    fs::remove_dir_all(h.root.join("opt/lib/opkg/info")).unwrap();
    fs::create_dir_all(h.root.join("opt/sbin")).unwrap();
    fs::write(h.root.join("opt/sbin/fircd"), b"x").unwrap();
    let (st, v) = h.status().await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["state"], "unsupported");
    assert!(v.get("version").is_none(), "{v}");
    assert!(v["reason"].as_str().unwrap().contains("opt/sbin/fircd"), "{v}");
    assert!(!h.rig.data().exists());
    assert!(!m.task.is_finished(), "модуль должен оставаться готовым");
    assert_eq!(m.stop().await, exit::OK);
}

// B39. Ошибка чтения установки — 500 `internal`; модуль жив.
#[tokio::test]
async fn firc_b39_status_read_error_is_internal_and_module_stays_ready() {
    let h = H::new("b39err").await;
    fs::create_dir_all(h.root.join("opt/lib/opkg")).unwrap();
    fs::write(h.root.join("opt/lib/opkg/info"), b"not a directory").unwrap();
    let m = h.started().await;
    let (st, v) = h.status().await;
    assert_eq!(st, 500, "{v}");
    assert_eq!(v["code"], "internal");
    assert!(v["message"].as_str().unwrap().contains("opt/lib/opkg/info"), "{v}");
    assert!(!m.task.is_finished());
    assert_eq!(m.stop().await, exit::OK);
}

// B39/B13. Битый или более новый файл данных — 78, файл не тронут, сокета нет.
#[tokio::test]
async fn firc_b39_corrupt_or_newer_data_exits_78_untouched() {
    let cases = [
        (r#"{"schema":1"#, "строка 1"),
        (r#"{"schema":1,"note":"x"}"#, "note"),
        (r#"{"schema":2}"#, "schema 2"),
        ("{}", "нет поля schema"),
        (r#"{"schema":1,"pending":"bogus"}"#, "bogus"),
    ];
    refuses_bad_data(&Rig::new("b39data", NAME).await, run, &cases).await;
}

// B39. Манифест: имя, бинарь, схема, группа, ресурсы статуса и данных, два пункта меню, пустые остальные.
#[test]
fn firc_b39_manifest_is_valid_and_minimal() {
    let src = include_bytes!("../manifest.json");
    let m = Manifest::parse(&stamp(src, VERSION).unwrap()).unwrap();
    assert_eq!(m.name.as_str(), NAME);
    assert_eq!(m.version, VERSION);
    assert_eq!(m.bin, env!("CARGO_PKG_NAME"));
    assert_eq!(m.capabilities, Vec::<Capability>::new());
    assert_eq!(m.resources, [RESOURCE_STATUS, RESOURCE_DATA]);
    assert!(m.streams.is_empty());
    assert!(m.public.is_empty());
    assert_eq!(m.shares, ["firc.groups", "firc.policies"]);
    let menu: Vec<_> = m.menu.iter().map(|i| (i.id.to_string(), i.href.to_string(), i.order)).collect();
    assert_eq!(menu, [("engine".into(), "/engine/firc".into(), 10), ("proxy".into(), "/engine/firc/proxy".into(), 200)]);
    assert_eq!(m.ui.routes.iter().map(ToString::to_string).collect::<Vec<_>>(), ["/engine/firc"]);
    assert!(m.diagnostics && m.traffic);
    assert_eq!(m.schema, FIRC_SCHEMA);
    let x = m.exclusive.unwrap();
    assert_eq!(x.group, "routing");
    assert!(x.locks.is_empty());
    let b = m.backup.unwrap();
    assert_eq!((b.files.len(), b.dirs.len(), b.lock.as_deref()), (3, 2, Some("/tmp/firc/fircd.lock")));
}

/// Макросы печати мимо `log.rs`: имя с `!(` (в тексте теста имён с `!(` нет).
fn prints(code: &str) -> Vec<&'static str> {
    ["println", "eprintln", "print", "eprint", "dbg"].into_iter().filter(|m| code.contains(&format!("{m}!("))).collect()
}

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            rs_files(&path, out);
        } else if path.extension().is_some_and(|x| x == "rs") {
            out.push(path);
        }
    }
}

// Печать — только через `awgm_proto::log`; проверка рекурсивно обходит `src/manager/`.
#[test]
fn firc_b39_prints_only_via_log() {
    assert_eq!(prints(&format!("let x = 1; {}!(\"{{x}}\");", "dbg")), ["dbg"]);
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
    let mut files = Vec::new();
    rs_files(&src, &mut files);
    let mut seen_manager = 0;
    for p in files {
        if p.ends_with("log.rs") || p.ends_with("tests.rs") || p.components().any(|c| c.as_os_str() == "tests") {
            continue;
        }
        if p.components().any(|c| c.as_os_str() == "manager") {
            seen_manager += 1;
        }
        assert_eq!(prints(&fs::read_to_string(&p).unwrap()), Vec::<&str>::new(), "{}", p.display());
    }
    assert!(seen_manager >= 6, "проверка должна заходить в src/manager/: {seen_manager}");
}

// B39: события ядра не мешают статусу; неизвестные события игнорируются.
#[tokio::test]
async fn firc_b39_ignores_unrelated_events() {
    let h = H::new("b39ev").await;
    let m = h.started().await;
    let start = h.rig.fake.requests().len();
    h.rig.fake.emit(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated });
    h.rig.fake.emit(CoreEvent::Viewers { present: true });
    assert_eq!(h.status().await.0, 200);
    assert_eq!(h.rig.fake.requests().len(), start, "события и статус не ходят в ядро");
    assert_eq!(m.stop().await, exit::OK);
}

// B7/B9/B32/B37: старт модуля приводит систему к желаемому состоянию до
// `POST /ready`: проверяет право /exclusive, ставит метку и запускает fircd;
// SIGTERM останавливает принадлежащий процесс и выходит 0.
#[tokio::test]
async fn firc_d2_start_converges_before_ready_and_stops_child_on_sigterm() {
    let h = H::new("d2-converge").await;
    ready_root(&h.root);
    write_owner(&h.rig.data(), "awgm");
    let (args, _s99, proc) = install_default_scripts(&h);
    let holder = Arc::new(std::sync::Mutex::new(Some("firc".to_owned())));
    exclusive_rules(&h.rig.fake, holder, None);
    let started_before_ready = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let flag = Arc::clone(&started_before_ready);
    let args_hook = args.clone();
    h.rig.fake.on("POST", "/ready", move |_| {
        let text = fs::read_to_string(&args_hook).unwrap_or_default();
        if text.contains("--ready-fd 3") {
            flag.store(true, std::sync::atomic::Ordering::Release);
        }
    });
    let m = h.started().await;
    assert!(started_before_ready.load(std::sync::atomic::Ordering::Acquire), "fircd должен стартовать до ready");
    let requests = h.rig.fake.requests();
    let get_ex = requests.iter().position(|r| r.method == "GET" && r.path == "/exclusive").expect("GET /exclusive");
    let ready = requests.iter().position(|r| r.method == "POST" && r.path == "/ready").expect("POST /ready");
    assert!(get_ex < ready, "право проверено до ready");
    let (st, v) = h.status().await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["owner"], "awgm");
    assert_eq!(v["running"], true);
    assert!(h.root.join("opt/etc/firc/disabled").exists());
    let pid = first_pid(&args);
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    assert_eq!(m.stop().await, exit::OK);
    awgm_devkit::assert_reaped(pid);
    let raw: Value = serde_json::from_slice(&fs::read(h.rig.data()).unwrap()).unwrap();
    assert_eq!(raw["owner"], "awgm");
    assert!(fs::read_to_string(proc).unwrap().contains("start"));
}

// B11/B25: падение fircd — выход кодом 1 на один перезапуск ядром; правила FIRC
// при этом не снимаются, иначе трафик до перезапуска пошёл бы напрямую.
#[tokio::test]
async fn firc_b11_crash_exits_1_without_release() {
    let h = H::new("d2-crash").await;
    ready_root(&h.root);
    write_owner(&h.rig.data(), "awgm");
    let (args, _s99, _proc) = install_default_scripts(&h);
    let holder = Arc::new(std::sync::Mutex::new(Some("firc".to_owned())));
    exclusive_rules(&h.rig.fake, holder, None);
    let m = h.started().await;
    let pid = first_pid(&args);
    // SAFETY: pid — fircd этого теста, модуль его ещё не подобрал.
    assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, libc::SIGKILL) });
    assert_eq!(awgm_devkit::within("выход модуля", m.task).await.unwrap(), CRASH);
    let args = fs::read_to_string(&args).unwrap();
    assert_eq!(args.lines().count(), 1, "только запуск, без --release: {args}");
}

// B9/B39/B40: сбой запуска fircd на старте не мешает готовности Rust-модуля:
// ready уходит, статус показывает ошибку и running=false; отказ пишется в
// журнал один раз.
#[tokio::test]
async fn firc_d2_convergence_failure_keeps_module_ready_and_reports_error() {
    let h = H::new("d2-converge-fail").await;
    ready_root(&h.root);
    write_owner(&h.rig.data(), "awgm");
    h.script("opt/bin/fircd", "exit 7");
    let holder = Arc::new(std::sync::Mutex::new(Some("firc".to_owned())));
    exclusive_rules(&h.rig.fake, holder, None);
    let m = h.started().await;
    let (st, v) = h.status().await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["owner"], "awgm");
    assert_eq!(v["running"], false);
    assert!(v["lastError"].as_str().unwrap().contains("fircd не готов"), "{v}");
    assert!(h.root.join("opt/etc/firc/disabled").exists());
    assert_eq!(m.stop().await, exit::OK);
}

// D2/B32/B36: HTTP-ручки adopt/return, статус владельца и процесса,
// инвалидации firc.status; возврат подтверждает --release (не --purge) и
// запускает S99firc; метод на ручке — 405.
#[tokio::test]
async fn firc_d2_adopt_return_endpoints_status_and_invalidation() {
    let h = H::new("d2-adopt-return").await;
    ready_root(&h.root);
    let (args, s99, proc) = install_default_scripts(&h);
    let holder = Arc::new(std::sync::Mutex::new(None));
    exclusive_rules(&h.rig.fake, holder.clone(), None);
    let m = h.started().await;

    let (st, v) = h.call_at("POST", "/api/m/firc/adopt", Some(VERSION), "").await;
    assert_eq!((st, v), (204, Value::Null));
    let (st, status) = h.status().await;
    assert_eq!(st, 200, "{status}");
    assert_eq!(status["owner"], "awgm");
    assert_eq!(status["running"], true);
    let raw: Value = serde_json::from_slice(&fs::read(h.rig.data()).unwrap()).unwrap();
    assert_eq!(raw["owner"], "awgm");
    assert!(h.root.join("opt/etc/firc/disabled").exists());
    assert_eq!(holder.lock().unwrap().as_deref(), Some("firc"));
    assert!(fs::read_to_string(&s99).unwrap().lines().any(|l| l == "stop"));
    let pid = first_pid(&args);
    assert!(Path::new(&format!("/proc/{pid}")).exists());
    assert!(h.wait_for_publish("adopt").await);

    let (st, v) = h.call_at("GET", "/api/m/firc/adopt", Some(VERSION), "").await;
    assert_eq!((st, v["code"].as_str()), (405, Some("method_not_allowed")), "{v}");

    let (st, v) = h.call_at("POST", "/api/m/firc/return", Some(VERSION), "").await;
    assert_eq!((st, v), (204, Value::Null));
    let (st, status) = h.status().await;
    assert_eq!(st, 200, "{status}");
    assert_eq!(status["owner"], "user");
    assert_eq!(status["running"], false);
    let raw: Value = serde_json::from_slice(&fs::read(h.rig.data()).unwrap()).unwrap();
    assert_eq!(raw["owner"], "user");
    assert!(!h.root.join("opt/etc/firc/disabled").exists());
    assert_eq!(*holder.lock().unwrap(), None);
    awgm_devkit::assert_reaped(pid);
    let args_text = fs::read_to_string(&args).unwrap();
    let release = args_text.lines().nth(1).expect("второй вызов fircd — release");
    assert!(release.contains("--config") && release.contains("--release"), "{release}");
    assert!(!release.contains("--purge"), "{release}");
    let s99_text = fs::read_to_string(&s99).unwrap();
    assert!(s99_text.lines().any(|l| l == "restart"), "{s99_text}");
    assert!(fs::read_to_string(proc).unwrap().contains("term"));
    assert!(h.wait_for_publish("return").await);
    assert_eq!(m.stop().await, exit::OK);
}

// B9/B32/B33/B40: чистые отказы операций до изменений возвращают коды
// контракта, не трогают пакет/систему/данные.
#[tokio::test]
async fn firc_d2_operation_refusals_map_to_contract_errors() {
    let h = H::new("d2-refusals").await;
    let m = h.started().await;
    for (path, status, code) in [
        ("/api/m/firc/adopt", 409, "firc.not_ready"),
        ("/api/m/firc/return", 409, "firc.owner_user"),
        ("/api/m/firc/enable", 409, "firc.owner_user"),
        ("/api/m/firc/disable", 409, "firc.owner_user"),
        ("/api/m/firc/restart", 409, "firc.owner_user"),
    ] {
        let (st, v) = h.call_at("POST", path, Some(VERSION), "").await;
        assert_eq!((st, v["code"].as_str()), (status, Some(code)), "{path}: {v}");
        assert!(v["message"].is_string(), "{v}");
    }
    assert!(!h.rig.data().exists());
    assert_eq!(h.count("GET", "/exclusive"), 0, "отказы до проверок системы не ходят в /exclusive");
    let (st, v) = h.status().await;
    assert_eq!(st, 200, "{v}");
    assert_eq!(v["owner"], "user");
    assert_eq!(v["running"], false);
    assert_eq!(v["op"]["busy"], false);
    assert!(v["op"]["error"].as_str().unwrap().contains("FIRC не передан"), "{v}");
    assert!(v.get("lastError").is_none(), "чистый отказ не меняет lastError: {v}");
    // Панель перечитала начало — должна узнать и о конце, чем бы операция ни кончилась.
    assert!(h.wait_for_publish("restart").await);
    let ends = ["adopt", "return", "enable", "disable", "restart"].map(|end| ["op_started", end]);
    assert_eq!(h.publish_reasons(), ends.concat());
    assert_eq!(m.stop().await, exit::OK);
}

// B33/B32/B40: обрыв HTTP-клиента не отменяет начатую операцию adopt; вторая
// операция получает 409 firc.busy и ничего не меняет; после освобождения adopt
// доходит до конца, инвалидация уходит уже без busy.
#[tokio::test]
async fn firc_b33_http_disconnect_does_not_cancel_and_second_is_busy() {
    let h = H::new("d2-disconnect").await;
    ready_root(&h.root);
    let (args, s99, _proc) = install_default_scripts(&h);
    let armed = h.rig.d.fifo("armed");
    let release = h.rig.d.fifo("release");
    let mut release_writer = fs::OpenOptions::new().read(true).write(true).open(&release).unwrap();
    let slow_s99 = format!(
        "printf '%s\\n' \"$*\" >> '{}'\n\
         case \"$1\" in\n\
           stop) printf x > '{}'; read _ < '{}' ;;\n\
         esac\n\
         exit 0",
        s99.display(),
        armed.display(),
        release.display()
    );
    h.script("opt/etc/init.d/S99firc", &slow_s99);
    let holder = Arc::new(std::sync::Mutex::new(None));
    exclusive_rules(&h.rig.fake, holder.clone(), None);
    let m = h.started().await;

    let armed_path = armed.clone();
    let armed_reader = tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut byte = [0u8; 1];
        fs::File::open(&armed_path).unwrap().read_exact(&mut byte).unwrap();
    });
    let mut stream = tokio::net::UnixStream::connect(h.rig.sock()).await.unwrap();
    {
        use tokio::io::AsyncWriteExt;
        let request = format!(
            "POST /api/m/firc/adopt HTTP/1.1\r\nHost: localhost\r\n{HEADER_CORE_VERSION}: {VERSION}\r\nContent-Length: 0\r\n\r\n"
        );
        stream.write_all(request.as_bytes()).await.unwrap();
    }
    armed_reader.await.unwrap();
    drop(stream);
    let (st, v) = h.call_at("POST", "/api/m/firc/enable", Some(VERSION), "").await;
    assert_eq!((st, v["code"].as_str()), (409, Some("firc.busy")), "{v}");
    assert!(!fs::read_to_string(&s99).unwrap().contains("start"));
    assert!(!fs::read_to_string(&args).map(|t| t.contains("--ready-fd 3")).unwrap_or(false));

    let (tx, mut rx) = mpsc::unbounded_channel();
    h.rig.fake.on("POST", "/events", move |r| {
        if r.body["resource"] == RESOURCE_STATUS && r.body["reason"] == "adopt" {
            let _ = tx.send(());
        }
    });
    use std::io::Write;
    release_writer.write_all(b"x\n").unwrap();
    release_writer.flush().unwrap();
    rx.recv().await.expect("adopt должен завершиться после обрыва клиента");
    drop(release_writer);
    let (st, status) = h.status().await;
    assert_eq!(st, 200, "{status}");
    assert_eq!(status["owner"], "awgm");
    assert_eq!(status["running"], true);
    assert!(fs::read_to_string(&args).unwrap().contains("--ready-fd 3"));
    assert_eq!(holder.lock().unwrap().as_deref(), Some("firc"));
    let raw: Value = serde_json::from_slice(&fs::read(h.rig.data()).unwrap()).unwrap();
    assert_eq!(raw["owner"], "awgm");
    assert_eq!(m.stop().await, exit::OK);
}
