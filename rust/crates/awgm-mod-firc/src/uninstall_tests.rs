//! Тесты хука удаления FIRC (B13/B27/B32/B36/B40/B41).

use super::*;
use crate::data::{Owner, Pending};
use crate::testutil::exclusive_rules;
use awgm_devkit::TmpDir;
use awgm_proto::env as ev;
use awgm_proto::testkit::FakeCore;
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::os::unix::fs::PermissionsExt;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

struct Fx {
    d: TmpDir,
    root: PathBuf,
    args: PathBuf,
    s99: PathBuf,
    fake: FakeCore,
    holder: Arc<Mutex<Option<String>>>,
    env: HashMap<&'static str, String>,
}

impl Fx {
    async fn new(name: &str, owner: Owner, pending: Option<Pending>) -> Fx {
        let d = TmpDir::new(name);
        let root = d.join("root");
        let run = d.join("run");
        crate::testutil::layout(&d);
        crate::testutil::write_control(&root, "0.11.0-1");
        fs::write(root.join("opt/etc/firc/firc.conf"), "config").unwrap();
        fs::write(root.join("opt/etc/firc/groups.yaml"), "groups").unwrap();
        fs::write(root.join("opt/etc/firc/tunnels.yaml"), "tunnels").unwrap();
        let data = d.join("data/firc.json");
        let mut value = json!({"schema": 1, "owner": owner});
        if let Some(pending) = pending {
            value["pending"] = json!(pending);
        }
        fs::write(&data, value.to_string()).unwrap();
        let fake = FakeCore::start(&d.join("c.sock")).await;
        let holder = Arc::new(Mutex::new(None));
        exclusive_rules(&fake, Arc::clone(&holder), None);
        let args = d.join("args.log");
        let s99 = d.join("s99.log");
        let fircd = format!(
            "printf '%s\\n' \"$*\" >> '{}'\n\
             case \" $* \" in *\" --release \"*) exit 0 ;; esac\nexit 0",
            args.display()
        );
        d.script("root/opt/bin/fircd", &format!("set -eu\n{fircd}"));
        let env = HashMap::from([
            (ev::CORE_SOCK, d.join("c.sock").to_string_lossy().into_owned()),
            (ev::MODULE_SOCK, d.join("m.sock").to_string_lossy().into_owned()),
            (ev::MODULE_DIR, d.join("mod").to_string_lossy().into_owned()),
            (ev::DATA_FILE, data.to_string_lossy().into_owned()),
            (ev::RUN_DIR, run.to_string_lossy().into_owned()),
            (ev::CORE_VERSION, awgm_proto::VERSION.to_owned()),
        ]);
        Fx { d, root, args, s99, fake, holder, env }
    }

    fn get(&self) -> impl Fn(&str) -> Option<String> + '_ {
        |k| self.env.get(k).cloned()
    }

    fn s99_script(&self, body: &str) {
        self.d.script("root/opt/etc/init.d/S99firc", &format!("set -eu\n{body}"));
    }

    fn default_s99(&self, log: bool) {
        let body = if log {
            format!("printf '%s\\n' \"$*\" >> '{}'", self.s99.display())
        } else {
            "exit 0".to_owned()
        };
        self.s99_script(&body);
    }

    fn set_holder(&self, name: Option<&str>) {
        *self.holder.lock().unwrap() = name.map(str::to_owned);
        self.fake.rule(
            "GET",
            "/exclusive",
            200,
            crate::testutil::exclusive_body(&self.holder.lock().unwrap()),
        );
    }

    fn remove_package(&self) {
        fs::remove_file(self.root.join("opt/lib/opkg/info/firc.control")).unwrap();
        fs::remove_file(self.root.join("opt/bin/fircd")).unwrap();
    }

    async fn run_user_ok(&self, ctx: &str) {
        assert_eq!(self.run().await, exit::OK, "{ctx}");
        assert_eq!(*self.holder.lock().unwrap(), None, "{ctx}");
        assert_eq!(self.raw(), json!({"schema": 1, "owner": "user"}), "{ctx}");
    }

    fn data(&self) -> PathBuf {
        self.d.join("data/firc.json")
    }

    fn raw(&self) -> Value {
        serde_json::from_slice(&fs::read(self.data()).unwrap()).unwrap()
    }

    fn flag(&self) -> bool {
        crate::system::disabled_present(&self.root)
    }

    async fn run(&self) -> u8 {
        uninstall_at(&self.root, self.get()).await
    }
}

#[tokio::test]
async fn b27_b36_uninstall_user_owner_does_nothing() {
    let fx = Fx::new("un-user", Owner::User, None).await;
    fx.default_s99(true);
    let before = fs::read(fx.data()).unwrap();
    assert_eq!(fx.run().await, exit::OK);
    assert_eq!(fs::read(fx.data()).unwrap(), before);
    assert!(!fx.s99.exists());
    assert!(!fx.args.exists());
}

#[tokio::test]
async fn b36_uninstall_returns_standalone_and_preserves_package_config_tunnels() {
    let fx = Fx::new("un-awgm", Owner::Awgm, None).await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.default_s99(true);
    assert_eq!(fx.run().await, exit::OK);
    assert!(!fx.flag());
    assert_eq!(fx.raw(), json!({"schema": 1, "owner": "user"}));
    assert!(fs::read_to_string(&fx.s99).unwrap().lines().any(|l| l == "restart"));
    assert_eq!(fs::read_to_string(fx.root.join("opt/etc/firc/firc.conf")).unwrap(), "config");
    assert!(fx.root.join("opt/lib/opkg/info/firc.control").exists());
    assert!(!fx.args.exists(), "право не у FIRC — --release не нужен");
}

#[tokio::test]
async fn b36_uninstall_release_failure_before_owner_is_fatal_and_keeps_marker() {
    let fx = Fx::new("un-release-fail", Owner::Awgm, None).await;
    fx.set_holder(Some("firc"));
    crate::system::set_disabled(&fx.root).unwrap();
    fx.d.script(
        "root/opt/bin/fircd",
        "set -eu\necho 'release failed http://secret/x' >&2\nexit 1",
    );
    fx.default_s99(true);
    awgm_proto::log::take_lines();
    assert_eq!(fx.run().await, 1);
    assert_eq!(fx.raw(), json!({"schema": 1, "owner": "awgm", "pending": "return"}));
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    assert!(fx.flag());
    let s99 = fs::read_to_string(&fx.s99).unwrap_or_default();
    assert!(s99.lines().any(|l| l == "stop"), "прерванный/стоящий standalone останавливается перед --release: {s99}");
    assert!(!s99.lines().any(|l| l == "restart" || l == "start"), "ошибка до передачи владения не маскируется запуском S99: {s99}");
    let logs = awgm_proto::log::take_lines().join("\n");
    assert!(logs.contains("release failed [url]"), "{logs}");
    assert!(!logs.contains("secret.example"), "{logs}");
}

#[tokio::test]
async fn b25_b36_uninstall_releases_right_after_release_then_starts_standalone() {
    let fx = Fx::new("un-right", Owner::Awgm, None).await;
    fx.set_holder(Some("firc"));
    crate::system::set_disabled(&fx.root).unwrap();
    fx.default_s99(true);
    fx.run_user_ok("un-right").await;
    let args = fs::read_to_string(&fx.args).unwrap();
    assert!(args.contains("--release"), "{args}");
    assert!(!args.contains("--purge"), "{args}");
    assert!(fs::read_to_string(&fx.s99).unwrap().lines().any(|l| l == "restart"));
}

#[tokio::test]
async fn b36_uninstall_start_failure_after_owner_is_warning_zero() {
    let fx = Fx::new("un-start-fail", Owner::Awgm, None).await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.s99_script("echo 'start failed http://secret/x' >&2\nexit 255");
    awgm_proto::log::take_lines();
    assert_eq!(fx.run().await, exit::OK);
    assert_eq!(fx.raw(), json!({"schema": 1, "owner": "user"}));
    assert!(!fx.flag());
    let logs = awgm_proto::log::take_lines().join("\n");
    assert!(logs.starts_with("W "), "{logs}");
    assert!(logs.contains("FIRC возвращён пользователю"), "{logs}");
    assert!(logs.contains("start failed [url]"), "{logs}");
    assert!(!logs.contains("secret.example"), "{logs}");
    // Повторный хук при owner=user без маркера уже ничего не запускает.
    let s99 = fs::read_to_string(&fx.s99).unwrap_or_default();
    assert_eq!(fx.run().await, exit::OK);
    assert_eq!(fs::read_to_string(&fx.s99).unwrap_or_default(), s99);
}

#[tokio::test]
async fn b36_uninstall_start_blocked_by_other_engine_warns_lock_and_exits_zero() {
    let fx = Fx::new("un-other-engine", Owner::Awgm, None).await;
    fx.set_holder(Some("shoes"));
    crate::system::set_disabled(&fx.root).unwrap();
    fx.s99_script("echo 'another fircd holds' >&2\nexit 255");
    awgm_proto::log::take_lines();
    assert_eq!(fx.run().await, exit::OK);
    assert_eq!(*fx.holder.lock().unwrap(), Some("shoes".to_owned()), "чужое право не трогается");
    assert_eq!(fx.raw(), json!({"schema": 1, "owner": "user"}));
    let logs = awgm_proto::log::take_lines().join("\n");
    assert!(logs.starts_with("W "), "{logs}");
    assert!(logs.contains("не запустится, пока включён другой движок shoes"), "{logs}");
}

#[tokio::test]
async fn b36_uninstall_absent_package_skips_standalone_start() {
    let fx = Fx::new("un-absent", Owner::Awgm, None).await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.remove_package();
    fx.default_s99(true);
    fx.run_user_ok("un-absent").await;
    assert!(!fx.s99.exists());
    assert!(!fx.flag());
}

#[tokio::test]
async fn b13_uninstall_corrupt_data_exits_78_untouched() {
    let fx = Fx::new("un-corrupt", Owner::User, None).await;
    fs::write(fx.data(), "чужое").unwrap();
    awgm_proto::log::take_lines();
    assert_eq!(fx.run().await, exit::CONFIG);
    assert_eq!(fs::read(fx.data()).unwrap(), "чужое".as_bytes());
    assert!(!fx.s99.exists());
    assert!(awgm_proto::log::take_lines().iter().any(|l| l.starts_with("E ")));
}

#[tokio::test]
async fn b36_uninstall_pending_adopt_rolls_back_flag_and_right() {
    for (pending, release_expected) in [(Pending::Adopt, false), (Pending::AdoptStarted, true)] {
        let fx = Fx::new("un-adopt", Owner::User, Some(pending)).await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.set_holder(Some("firc"));
        fx.default_s99(true);
        assert_eq!(fx.run().await, exit::OK);
        assert!(!fx.flag());
        assert_eq!(*fx.holder.lock().unwrap(), None);
        assert_eq!(fx.raw(), json!({"schema": 1, "owner": "user"}));
        assert!(fs::read_to_string(&fx.s99).unwrap().lines().any(|l| l == "restart"));
        assert_eq!(fx.args.exists(), release_expected, "{pending:?}");
    }
}

#[tokio::test]
async fn b36_uninstall_pending_return_finishes_start_and_clears_marker() {
    let fx = Fx::new("un-return-finish", Owner::User, Some(Pending::Return)).await;
    fx.default_s99(true);
    assert_eq!(fx.run().await, exit::OK);
    assert_eq!(fx.raw(), json!({"schema": 1, "owner": "user"}));
    assert!(fs::read_to_string(&fx.s99).unwrap().lines().any(|l| l == "restart"));
}

#[tokio::test]
async fn b41_uninstall_partial_flag_removal_keeps_marker_and_fails() {
    let fx = Fx::new("un-partial-flag", Owner::Awgm, None).await;
    crate::system::set_disabled(&fx.root).unwrap();
    let dir = fx.root.join("opt/etc/firc");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o300)).unwrap();
    awgm_proto::log::take_lines();
    let code = fx.run().await;
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(code, 1);
    assert_eq!(fx.raw()["owner"], "awgm");
    assert_eq!(fx.raw()["pending"], "return");
    assert!(!fx.s99.exists());
    let logs = awgm_proto::log::take_lines().join("\n");
    assert!(logs.contains("снять метку"), "{logs}");
    assert!(logs.len() >= 3, "маркер не потерян: {logs}");
}

#[tokio::test]
async fn b36_uninstall_budget_is_under_hook_bound_and_timeout_warns_zero() {
    assert!(UNINSTALL_BUDGET < Duration::from_secs(60));
    let fx = Fx::new("un-budget", Owner::Awgm, None).await;
    crate::system::set_disabled(&fx.root).unwrap();
    let pid_file = fx.d.join("s99.pid");
    fx.s99_script(&format!(
        "printf '%s' $$ > '{}'\nexec /bin/sleep 90",
        pid_file.display()
    ));
    awgm_proto::log::take_lines();
    // Срок идёт с самого вызова: за него проходит `--release` и `S99firc start` пишет свой pid.
    let code = awgm_devkit::soon(uninstall_at_with_budget(&fx.root, fx.get(), Duration::from_secs(5))).await;
    let pid: libc::pid_t = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    // SAFETY: pid — процесс S99firc этой сессии, тест его снимает.
    assert_eq!(0, unsafe { libc::kill(pid, libc::SIGKILL) });
    assert_eq!(code, exit::OK);
    assert_eq!(fx.raw(), json!({"schema": 1, "owner": "user"}));
    let logs = awgm_proto::log::take_lines().join("\n");
    assert!(logs.starts_with("W "), "{logs}");
    assert!(logs.contains("продолжает запуск"), "{logs}");
}

// B13/B41: отсутствие переменной окружения — 78, файл не тронут.
#[tokio::test]
async fn b13_uninstall_missing_env_exits_78() {
    let fx = Fx::new("un-env", Owner::User, None).await;
    awgm_proto::log::take_lines();
    let get = |k: &str| {
        if k == ev::CORE_SOCK {
            None
        } else {
            fx.env.get(k).cloned()
        }
    };
    assert_eq!(uninstall_at(&fx.root, get).await, exit::CONFIG);
    assert!(fs::read_to_string(fx.data()).unwrap().contains("\"owner\":\"user\""));
}

// B40/B41: uninstall восстанавливает исходную метку disabled из маркера и не
// запускает FIRC, выключенный до передачи.
#[tokio::test]
async fn b40_uninstall_pending_adopt_restores_initial_disabled_without_start() {
    for (pending, released) in [(Pending::Adopt, false), (Pending::AdoptStarted, true)] {
        let fx = Fx::new("un-adopt-disabled", Owner::User, Some(pending)).await;
        crate::system::set_disabled(&fx.root).unwrap();
        let mut value = fx.raw();
        value["pending_disabled"] = json!(true);
        fs::write(fx.data(), value.to_string()).unwrap();
        fx.set_holder(Some("firc"));
        fx.default_s99(true);
        assert_eq!(fx.run().await, exit::OK);
        assert!(fx.flag(), "исходная метка disabled восстановлена: {pending:?}");
        assert_eq!(fx.raw(), json!({"schema": 1, "owner": "user"}));
        assert_eq!(*fx.holder.lock().unwrap(), None);
        assert_eq!(fx.args.exists(), released, "{pending:?}");
        let s99 = fs::read_to_string(&fx.s99).unwrap_or_default();
        assert!(
            !s99.lines().any(|l| l == "start" || l == "restart"),
            "{pending:?}: {s99}"
        );
    }
}

// B40/B41: подтверждённо отсутствующий пакет пропускает --release и запуск
// службы, но освобождает право при удалении модуля.
#[tokio::test]
async fn b40_uninstall_absent_package_frees_right_without_release_or_start() {
    let fx = Fx::new("un-absent-right", Owner::Awgm, None).await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.set_holder(Some("firc"));
    fx.remove_package();
    fx.default_s99(true);
    fx.run_user_ok("un-absent-right").await;
    assert!(!fx.args.exists(), "пакет подтверждённо отсутствует — --release пропущен");
    assert!(!fx.s99.exists(), "запуск службы пропущен");
}

// B40/B41: общий дедлайн хука ограничивает и --release; снять ограничение —
// тест зависнет на открытом FIFO и упадёт в `soon`.
#[tokio::test]
async fn b40_uninstall_release_timeout_respects_hook_budget() {
    let fx = Fx::new("un-release-deadline", Owner::Awgm, None).await;
    fx.set_holder(Some("firc"));
    crate::system::set_disabled(&fx.root).unwrap();
    fx.default_s99(true);
    let (started_path, started_file) = fx.d.pipe("release-started");
    let block = fx.d.fifo("release-block");
    let writer = OpenOptions::new().read(true).write(true).open(&block).unwrap();
    fx.d.script(
        "root/opt/bin/fircd",
        &format!(
            "set -eu\ncase \" $* \" in\n  *\" --release \"*) printf 'started\\n' > '{}'; read _ < '{}'; exit 0 ;;\nesac\nexit 0",
            started_path.display(),
            block.display()
        ),
    );
    awgm_proto::log::take_lines();
    // Срок идёт с самого вызова: за него `--release` обязан успеть написать «started».
    let code = awgm_devkit::soon(uninstall_at_with_budget(&fx.root, fx.get(), Duration::from_secs(4))).await;
    drop(writer);
    assert_eq!(code, 1);
    assert_eq!(fx.raw(), json!({"schema": 1, "owner": "awgm", "pending": "return"}));
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    assert_eq!(awgm_devkit::pipe_line(started_file).await, "started");
    let logs = awgm_proto::log::take_lines().join("\n");
    assert!(logs.starts_with("E "), "{logs}");
    assert!(logs.contains("fircd --release"), "{logs}");
}

#[path = "uninstall_replaced_tests.rs"]
mod replaced;

// B31, B41: установку, прерванную вместе с модулем, хук доводит до конца: встал пакет — он возвращён
// пользователю, при замене движка — остаётся у AWGM выключенным; не встал — метки и записи нет.
#[tokio::test]
async fn b41_uninstall_settles_interrupted_install() {
    let fx = Fx::new("un-install", Owner::User, Some(Pending::Install)).await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.default_s99(true);
    fx.run_user_ok("пакет встал").await;
    assert!(!fx.flag());
    assert_eq!(fs::read_to_string(&fx.s99).unwrap(), "restart\n");

    let fx = Fx::new("un-install-none", Owner::User, Some(Pending::Install)).await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.default_s99(true);
    fx.remove_package();
    fx.run_user_ok("пакета нет").await;
    assert!(!fx.flag() && !fx.s99.exists());

    for (package, owner) in [(true, "awgm"), (false, "user")] {
        let mut fx = Fx::new("un-install-by", Owner::User, Some(Pending::Install)).await;
        fx.env.insert(REPLACED_BY, "shoes".into());
        crate::system::set_disabled(&fx.root).unwrap();
        fx.default_s99(true);
        if !package {
            fx.remove_package();
        }
        assert_eq!(fx.run().await, exit::OK);
        assert_eq!((fx.raw(), fx.flag()), (json!({"schema": 1, "owner": owner}), package));
        assert!(!fx.s99.exists());
    }
}

// B31, B41: `opkg` ещё ставит пакет — хук отказывает, ничего не меняя; закончил — удаляется.
#[tokio::test]
async fn b41_uninstall_refuses_while_opkg_runs() {
    let fx = Fx::new("un-opkg", Owner::Awgm, None).await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.default_s99(true);
    let opkg = crate::test_opkg::left_running(&fx.d);
    assert_eq!(fx.run().await, FAILED);
    assert_eq!((fx.raw(), fx.flag()), (json!({"schema": 1, "owner": "awgm"}), true));
    assert!(!fx.s99.exists() && fx.fake.requests().is_empty());
    crate::test_opkg::end(opkg);
    fx.run_user_ok("opkg закончил").await;
}
