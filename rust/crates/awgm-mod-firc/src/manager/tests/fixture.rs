//! Общая оснастка тестов менеджера: фейк ядра, временный корень и скрипты запуска.

use super::super::*;
use awgm_devkit::TmpDir;
use awgm_proto::testkit::FakeCore;
use std::fs;
use std::path::Path;
use std::sync::Mutex as StdMutex;

pub(super) struct Fx {
    pub(super) d: TmpDir,
    pub(super) root: PathBuf,
    pub(super) run_dir: PathBuf,
    pub(super) data_file: PathBuf,
    pub(super) s99_log: PathBuf,
    pub(super) proc_log: PathBuf,
    pub(super) args_log: PathBuf,
    pub(super) fake: FakeCore,
    pub(super) core: Core,
    pub(super) store: StoreHandle<Data>,
    pub(super) timings: Timings,
    pub(super) manager: Manager,
    pub(super) crash: mpsc::UnboundedReceiver<ExitInfo>,
    pub(super) holder: Arc<StdMutex<Option<String>>>,
    pub(super) delete_fail: Arc<StdMutex<Option<u16>>>,
}

impl Drop for Fx {
    fn drop(&mut self) {
        self.manager.shutdown_without_release();
    }
}

pub(super) use crate::testutil::exclusive_rules;

impl Fx {
    pub(super) async fn new(name: &str) -> Fx {
        Fx::build(name, None).await
    }

    pub(super) async fn owner_awgm(name: &str) -> Fx {
        Fx::build(name, Some(Owner::Awgm)).await
    }

    pub(super) async fn build(name: &str, owner: Option<Owner>) -> Fx {
        Fx::build_custom(name, owner, |_| {}).await
    }

    pub(super) async fn build_custom(name: &str, owner: Option<Owner>, tune: impl FnOnce(&mut Timings)) -> Fx {
        let d = TmpDir::new(name);
        let root = d.join("root");
        let run = d.join("run");
        let data_file = d.join("data/firc.json");
        crate::testutil::layout(&d);
        fs::write(
            root.join("opt/lib/opkg/info/firc.control"),
            "Package: firc\nVersion: 0.10.0-1\n",
        )
        .unwrap();
        fs::write(root.join("opt/etc/firc/firc.conf"), "").unwrap();
        if let Some(owner) = owner {
            let raw = match owner {
                Owner::Awgm => br#"{"schema":1,"owner":"awgm"}"#.as_slice(),
                Owner::User => br#"{"schema":1,"owner":"user"}"#.as_slice(),
            };
            fs::write(&data_file, raw).unwrap();
        }
        let fake = FakeCore::start(&d.join("c.sock")).await;
        let holder = Arc::new(StdMutex::new(None));
        let delete_fail = Arc::new(StdMutex::new(None));
        exclusive_rules(&fake, Arc::clone(&holder), Some(Arc::clone(&delete_fail)));
        let core = Core::new(d.join("c.sock"), "firc".parse().unwrap());
        let store = awgm_store::load::<Data>(data_file.clone(), crate::FIRC_SCHEMA, |w| log::warn(w)).unwrap();
        let mut timings = Timings {
            ready_operation: Duration::from_millis(800),
            start_budget: Duration::from_millis(900),
            start_cleanup_reserve: Duration::from_millis(250),
            stop_start_grace: Duration::from_millis(100),
            stop_operation: Duration::from_millis(200),
            stop_shutdown: Duration::from_millis(400),
            shutdown_release_reserve: Duration::from_millis(100),
            shutdown_stop_grace: Duration::from_millis(100),
            release: Duration::from_millis(800),
            stop_standalone: Duration::from_millis(800),
            start_standalone: Duration::from_millis(800),
            kill_grace: Duration::from_millis(100),
        };
        tune(&mut timings);
        let (manager, crash) = Manager::with_timings(
            root.clone(),
            run.clone(),
            store.clone(),
            core.clone(),
            Arc::new(OpLock::default()),
            Handle::current(),
            timings.clone(),
        )
        .unwrap();
        let args_log = d.join("args.log");
        let s99_log = d.join("s99.log");
        let proc_log = d.join("proc.log");
        let fx = Fx {
            args_log,
            s99_log,
            proc_log,
            d,
            root,
            run_dir: run,
            data_file,
            fake,
            core,
            store,
            timings,
            manager,
            crash,
            holder,
            delete_fail,
        };
        fx.default_s99();
        fx.default_fircd();
        fx
    }

    pub(super) fn script(&self, relative: &str, body: &str) -> PathBuf {
        crate::test_script::script(&self.d, &format!("root/{relative}"), body)
    }

    pub(super) fn default_s99(&self) {
        let running = self.d.join("s99_running");
        let service = self.d.join("s99_service");
        let body = format!(
            "printf '%s\\n' \"$$ $*\" >> '{}'\n\
             mode=$(cat '{}/s99_mode' 2>/dev/null || true)\n\
             case \"$1\" in\n\
               stop)\n\
                 case \"$mode\" in\n\
                   stop-fail) echo 'stop failed http://secret/x' >&2; exit 255 ;;\n\
                   stop-hang) trap '' TERM; while :; do sleep 0.05; done ;;\n\
                 esac\n\
                 if [ -e '{}' ]; then rm -f '{}'; printf 'stopped\\n' >> '{}'; fi\n\
                 exit 0 ;;\n\
               start|restart)\n\
                 case \"$mode\" in\n\
                   start-fail) echo 'start failed http://secret/y' >&2; exit 255 ;;\n\
                   start-hang) sleep 1 ;;\n\
                 esac\n\
                 if [ \"$1\" = start ] && [ -e '{}' ]; then\n\
                   printf 'already running.\\n' >> '{}'\n\
                   exit 0\n\
                 fi\n\
                 rm -f '{}'\n\
                 : > '{}'\n\
                 printf 'started\\n' >> '{}'\n\
                 exit 0 ;;\n\
             esac",
            self.s99_log.display(),
            self.d.display(),
            running.display(),
            running.display(),
            service.display(),
            running.display(),
            service.display(),
            running.display(),
            running.display(),
            service.display()
        );
        self.script("opt/etc/init.d/S99firc", &body);
    }

    pub(super) fn fircd_body(&self, start_body: &str, release_body: &str) -> String {
        format!(
            "printf '%s\\n' \"$$ $*\" >> '{}'\n\
             case \" $* \" in\n\
               *\" --release \"*)\n\
                 printf '%s\\n' \"release $$\" >> '{}'\n\
                 {release_body}\n\
                 exit 0 ;;\n\
             esac\n\
             printf '%s\\n' \"start $$\" >> '{}'\n\
             {start_body}",
            self.args_log.display(),
            self.proc_log.display(),
            self.proc_log.display()
        )
    }

    pub(super) fn default_fircd(&self) {
        let start = format!(
            "printf '1' >&3\n\
             exec 3>&-\n\
             trap 'printf \"%s\\n\" \"term $$\" >> \"{}\"; exit 0' TERM\n\
             while :; do sleep 0.05; done",
            self.proc_log.display()
        );
        let release = format!(
            "if [ -f '{}/release_mode' ]; then\n\
               code=$(cat '{}/release_mode')\n\
               echo 'release failed http://secret/x' >&2\n\
               exit \"$code\"\n\
             fi",
            self.d.display(),
            self.d.display()
        );
        let body = self.fircd_body(&start, &release);
        self.script("opt/bin/fircd", &body);
    }

    pub(super) fn custom_fircd(&self, start_body: &str) {
        let release = format!(
            "if [ -f '{}/release_mode' ]; then\n\
               code=$(cat '{}/release_mode')\n\
               echo 'release failed http://secret/x' >&2\n\
               exit \"$code\"\n\
             fi",
            self.d.display(),
            self.d.display()
        );
        let body = self.fircd_body(start_body, &release);
        self.script("opt/bin/fircd", &body);
    }

    pub(super) fn set_holder(&self, name: Option<&str>) {
        *self.holder.lock().unwrap() = name.map(str::to_owned);
        self.fake
            .rule("GET", "/exclusive", 200, crate::testutil::exclusive_body(&self.holder.lock().unwrap()));
    }

    pub(super) fn control(&self, version: &str) {
        fs::write(
            self.root.join("opt/lib/opkg/info/firc.control"),
            format!("Package: firc\nVersion: {version}\n"),
        )
        .unwrap();
    }

    pub(super) fn remove_package(&self) {
        fs::remove_dir_all(self.root.join("opt/lib/opkg/info")).unwrap();
        for file in ["opt/bin/fircd", "opt/etc/init.d/S99firc"] {
            fs::remove_file(self.root.join(file)).unwrap();
        }
    }

    pub(super) fn s99_mode(&self, mode: &str) {
        fs::write(self.d.join("s99_mode"), mode).unwrap();
    }

    pub(super) fn release_mode(&self, code: u32) {
        fs::write(self.d.join("release_mode"), code.to_string()).unwrap();
    }

    pub(super) fn flag(&self) -> bool {
        system::disabled_present(&self.root)
    }

    pub(super) fn lines(&self, path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    pub(super) fn args(&self) -> Vec<String> {
        self.lines(&self.args_log)
    }

    pub(super) fn s99(&self) -> Vec<String> {
        self.lines(&self.s99_log)
    }

    pub(super) fn s99_service(&self) -> Vec<String> {
        self.lines(&self.d.join("s99_service"))
    }

    pub(super) fn proc(&self) -> Vec<String> {
        self.lines(&self.proc_log)
    }

    pub(super) fn start_pids(&self) -> Vec<u32> {
        self.proc()
            .iter()
            .filter_map(|l| l.strip_prefix("start "))
            .map(|p| p.parse().unwrap())
            .collect()
    }

    pub(super) fn last_pid(&self) -> u32 {
        *self.start_pids().last().expect("fircd запускался")
    }

    pub(super) fn publish_reasons(&self) -> Vec<String> {
        self.fake
            .requests()
            .into_iter()
            .filter(|r| r.method == "POST" && r.path == "/events")
            .filter(|r| r.body["resource"] == RESOURCE_STATUS)
            .filter_map(|r| r.body["reason"].as_str().map(str::to_owned))
            .collect()
    }

    pub(super) async fn wait_for_publish(&self, reason: &str) -> bool {
        crate::testutil::wait_until(&self.fake, || self.publish_reasons().iter().any(|r| r == reason)).await
    }

    pub(super) async fn block<T: Send + 'static>(&self, f: impl FnOnce(&Manager) -> T + Send + 'static) -> T {
        let m = self.manager.clone();
        tokio::task::spawn_blocking(move || f(&m)).await.unwrap()
    }

    pub(super) async fn crash_after<T: Send + 'static>(&self, point: &'static str, f: impl FnOnce(&Manager) -> T + Send + 'static) {
        self.manager.set_crash_after(Some(point));
        let m = self.manager.clone();
        let error = tokio::task::spawn_blocking(move || f(&m))
            .await
            .err()
            .expect("ожидалась смоделированная гибель");
        assert!(error.is_panic(), "ожидалась смоделированная гибель: {error:?}");
    }

    pub(super) async fn shutdown(&self) {
        let m = self.manager.clone();
        tokio::task::spawn_blocking(move || m.shutdown()).await.unwrap();
    }

    pub(super) fn assert_user_unowned(&self, ctx: &str) {
        assert_eq!(self.manager.owner(), Owner::User, "{ctx}");
        assert_eq!(self.pending(), None, "{ctx}");
        assert!(!self.flag(), "{ctx}");
        assert_eq!(*self.holder.lock().unwrap(), None, "{ctx}");
        assert!(!self.manager.snapshot().running(), "{ctx}");
    }

    pub(super) fn assert_s99_stop_restart(&self, ctx: &str) {
        let s99 = self.s99();
        assert!(
            s99.iter().any(|l| l.ends_with(" stop")),
            "{ctx}: нет S99firc stop: {s99:?}"
        );
        assert!(
            s99.iter().any(|l| l.ends_with(" restart")),
            "{ctx}: нет S99firc restart: {s99:?}"
        );
        assert_eq!(
            self.s99_service().last().map(String::as_str),
            Some("started"),
            "{ctx}"
        );
    }

    pub(super) fn assert_restart_count(&self, expected: usize, ctx: &str) {
        assert_eq!(
            self.s99()
                .iter()
                .filter(|l| l.ends_with(" restart"))
                .count(),
            expected,
            "{ctx}: {:?}",
            self.s99()
        );
    }

    pub(super) fn assert_no_s99_start(&self, ctx: &str) {
        assert!(
            !self
                .s99()
                .iter()
                .any(|l| l.ends_with(" start") || l.ends_with(" restart")),
            "{ctx}: {:?}",
            self.s99()
        );
        assert!(
            !self.s99_service().iter().any(|l| l == "started"),
            "{ctx}: {:?}",
            self.s99_service()
        );
    }

    pub(super) fn assert_no_s99_service(&self, ctx: &str) {
        assert!(
            self.s99_service().is_empty(),
            "{ctx}: {:?}",
            self.s99_service()
        );
    }

    pub(super) fn assert_adopt_crash_result(&self, point: &str) {
        assert_eq!(
            self.released(),
            matches!(point, "adopt:launch-marker" | "adopt:start"),
            "{point}: {:?}",
            self.args()
        );
    }

    pub(super) fn assert_user_marker_cleared(&self, ctx: &str) {
        assert_eq!(self.manager.owner(), Owner::User, "{ctx}");
        assert_eq!(self.pending(), None, "{ctx}");
        assert_eq!(self.pending_disabled(), None, "{ctx}");
        assert!(!self.flag(), "{ctx}");
        assert_eq!(*self.holder.lock().unwrap(), None, "{ctx}");
    }

    pub(super) fn assert_user_disabled_restored(&self, ctx: &str) {
        assert_eq!(self.manager.owner(), Owner::User, "{ctx}");
        assert_eq!(self.pending(), None, "{ctx}");
        assert_eq!(self.pending_disabled(), None, "{ctx}");
        assert!(self.flag(), "{ctx}: метка disabled восстановлена");
        assert_eq!(*self.holder.lock().unwrap(), None, "{ctx}");
    }

    pub(super) async fn converge_ok(&self, ctx: &str) {
        self.block(|m| m.converge_on_start())
            .await
            .unwrap_or_else(|e| panic!("{ctx}: {e}"));
    }

    pub(super) async fn assert_adopt_stop_timeout(&self) {
        let error = self.adopt().await.unwrap_err();
        assert_eq!(
            (error.status, error.code.as_str()),
            (502, "firc.standalone_failed"),
            "{error:?}"
        );
        assert!(error.message.contains("S99firc stop"), "{}", error.message);
    }

    pub(super) async fn assert_return_start_failure(&self) {
        self.s99_mode("start-fail");
        let error = self.return_to_user().await.unwrap_err();
        assert_eq!(
            (error.status, error.code.as_str()),
            (502, "firc.standalone_failed"),
            "{error:?}"
        );
        assert!(
            error.message.contains("start failed [url]"),
            "{}",
            error.message
        );
    }

    pub(super) async fn assert_service_not_retried(&mut self, ctx: &str, last_error: &str) {
        self.s99_mode("ok");
        self.block(|m| m.converge_on_start()).await.unwrap();
        self.assert_restart_count(1, ctx);
        self.assert_no_s99_service(ctx);
        assert_eq!(
            self.manager.snapshot().last_error.as_deref(),
            Some(last_error),
            "{ctx}"
        );
        self.restart_manager().await;
        self.block(|m| m.converge_on_start()).await.unwrap();
        self.assert_restart_count(1, ctx);
        self.assert_no_s99_service(ctx);
    }

    pub(super) fn start_shutdown_waiting(
        &self,
    ) -> (
        tokio::task::JoinHandle<()>,
        tokio::sync::oneshot::Receiver<()>,
    ) {
        let (tx, rx) = tokio::sync::oneshot::channel();
        self.manager.set_shutdown_waiting_hook(tx);
        let m = self.manager.clone();
        let shutdown = tokio::task::spawn_blocking(move || m.shutdown());
        (shutdown, rx)
    }

    pub(super) fn assert_user_recovered(&self, ctx: &str) {
        self.assert_user_unowned(ctx);
        assert!(
            self.s99().iter().any(|l| l.ends_with(" restart")),
            "{ctx}: {:?}",
            self.s99()
        );
        assert_eq!(self.s99_service().last().map(String::as_str), Some("started"), "{ctx}");
    }

    pub(super) async fn assert_failed_recovery_and_retry(&mut self, owner: Owner, pending: Pending) {
        assert_eq!(self.manager.owner(), owner);
        assert_eq!(self.pending(), Some(pending));
        assert!(self.flag());
        assert_eq!(*self.holder.lock().unwrap(), Some("firc".to_owned()));
        assert!(
            !self
                .s99()
                .iter()
                .any(|l| l.ends_with(" start") || l.ends_with(" restart")),
            "{:?}",
            self.s99()
        );
        assert!(!self.s99_service().iter().any(|l| l == "started"));
        fs::remove_file(self.d.join("release_mode")).unwrap();
        self.block(|m| m.converge_on_start())
            .await
            .unwrap_or_else(|e| panic!("повтор восстановления: {e}"));
        self.assert_user_recovered("retry");
    }

    pub(super) async fn crash_converge(&mut self, point: &'static str) {
        self.manager.set_crash_after(Some(point));
        let m = self.manager.clone();
        let error = tokio::task::spawn_blocking(move || m.converge_on_start())
            .await
            .err()
            .unwrap_or_else(|| panic!("{point}: ожидалась гибель"));
        assert!(error.is_panic(), "{point}");
    }

    pub(super) fn released(&self) -> bool {
        self.args().iter().any(|a| a.contains("--release"))
    }

    pub(super) async fn restart_manager(&mut self) {
        let old = self.manager.clone();
        tokio::task::spawn_blocking(move || old.shutdown_without_release())
            .await
            .unwrap();
        let (manager, crash) = Manager::with_timings(
            self.root.clone(),
            self.run_dir.clone(),
            self.store.clone(),
            self.core.clone(),
            Arc::new(OpLock::default()),
            Handle::current(),
            self.timings.clone(),
        )
        .unwrap();
        self.manager = manager;
        self.crash = crash;
    }

    pub(super) async fn adopt(&self) -> Result<(), Failure> {
        self.block(Manager::adopt).await
    }

    pub(super) async fn return_to_user(&self) -> Result<(), Failure> {
        self.block(Manager::return_to_user).await
    }

    pub(super) async fn enable(&self) -> Result<(), Failure> {
        self.block(Manager::enable).await
    }

    pub(super) async fn disable(&self) -> Result<(), Failure> {
        self.block(Manager::disable).await
    }

    pub(super) async fn restart(&self) -> Result<(), Failure> {
        self.block(Manager::restart).await
    }

    pub(super) async fn set_owner(&self, owner: Owner) {
        self.block(move |m| m.write_owner(owner)).await.unwrap();
    }

    pub(super) async fn prepare_pending(&self, owner: Owner, pending: Pending, disabled: bool) {
        self.set_owner(owner).await;
        self.block(move |m| match pending {
            Pending::Adopt => m.set_pending_adopt(disabled),
            Pending::AdoptStarted => m.set_pending_adopt_started(disabled),
            Pending::Return => m.set_pending_return(),
        })
        .await
        .unwrap();
    }

    pub(super) fn assert_clean_user(&self) {
        assert_eq!(self.manager.owner(), Owner::User);
        assert!(!self.data_file.exists());
        assert!(!self.flag());
        assert!(self.args().is_empty() && self.s99().is_empty());
    }

    pub(super) fn assert_user_stopped(&self, pid: Option<u32>) {
        assert_eq!(self.manager.owner(), Owner::User);
        assert!(!self.flag());
        assert_eq!(*self.holder.lock().unwrap(), None);
        assert!(!self.manager.snapshot().running());
        if let Some(pid) = pid {
            awgm_devkit::assert_reaped(pid);
        }
    }

    pub(super) fn assert_awgm_running(&self, old: u32) {
        assert_eq!(self.manager.owner(), Owner::Awgm);
        assert!(self.flag());
        assert_eq!(self.holder.lock().unwrap().as_deref(), Some("firc"));
        assert!(self.manager.snapshot().running());
        awgm_devkit::assert_reaped(old);
        assert_eq!(self.start_pids().len(), 2);
        assert!(!self.s99().iter().any(|l| l.ends_with(" start")));
    }

    pub(super) fn assert_release_arg(&self, index: usize) {
        let args = self.args();
        let expected = format!(
            "--config {} --output-floor warn --release",
            self.root.join("opt/etc/firc/firc.conf").display()
        );
        assert!(args[index].ends_with(&expected), "{args:?}");
        assert!(!args[index].contains("--purge"), "{args:?}");
    }

    pub(super) fn pending(&self) -> Option<Pending> {
        self.store.get().pending
    }

    pub(super) fn pending_disabled(&self) -> Option<bool> {
        self.store.get().pending_disabled
    }

    pub(super) async fn block_capture<T: Send + 'static>(
        &self,
        f: impl FnOnce(&Manager) -> T + Send + 'static,
    ) -> (T, Vec<String>) {
        let m = self.manager.clone();
        tokio::task::spawn_blocking(move || {
            let _ = log::take_lines();
            let result = f(&m);
            let lines = log::take_lines();
            (result, lines)
        })
        .await
        .unwrap()
    }
}

pub(super) fn signal(pid: u32, sig: libc::c_int) {
    // SAFETY: pid принадлежит дочернему процессу теста.
    assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, sig) });
}
