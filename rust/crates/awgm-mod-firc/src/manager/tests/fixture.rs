//! Общая оснастка тестов менеджера: фейк ядра, временный корень и скрипты запуска.

mod actions;
mod asserts;
mod fake_core;
mod fircd;

use super::super::*;
use awgm_devkit::TmpDir;
use awgm_proto::testkit::FakeCore;
use std::fs;
use std::path::Path;
use std::sync::Mutex as StdMutex;

pub(super) use crate::testutil::exclusive_rules;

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

impl Fx {
    pub(in crate::manager::tests) async fn new(name: &str) -> Fx {
        Fx::build(name, None).await
    }

    pub(in crate::manager::tests) async fn owner_awgm(name: &str) -> Fx {
        Fx::build(name, Some(Owner::Awgm)).await
    }

    pub(in crate::manager::tests) async fn build(name: &str, owner: Option<Owner>) -> Fx {
        Fx::build_custom(name, owner, |_| {}).await
    }

    pub(in crate::manager::tests) async fn build_custom(name: &str, owner: Option<Owner>, tune: impl FnOnce(&mut Timings)) -> Fx {
        let d = TmpDir::new(name);
        let root = d.join("root");
        let run = d.join("run");
        let data_file = d.join("data/firc.json");
        crate::testutil::layout(&d);
        crate::testutil::write_control(&root, "0.11.0-1");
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
        // Сроки, которые выйти не должны: на успешном пути запас ничего не стоит.
        // Тест, которому нужен выход срока, задаёт его сам.
        let mut timings = Timings {
            ready_operation: Duration::from_secs(60),
            start_budget: Duration::from_secs(90),
            start_cleanup_reserve: Duration::from_secs(30),
            stop_start_grace: Duration::from_secs(30),
            stop_operation: Duration::from_secs(60),
            stop_shutdown: Duration::from_secs(90),
            shutdown_release_reserve: Duration::from_secs(30),
            shutdown_stop_grace: Duration::from_secs(30),
            release: Duration::from_secs(60),
            stop_standalone: Duration::from_secs(60),
            start_standalone: Duration::from_secs(60),
            kill_grace: Duration::from_secs(10),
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

    pub(in crate::manager::tests) fn script(&self, relative: &str, body: &str) -> PathBuf {
        crate::test_script::script(&self.d, &format!("root/{relative}"), body)
    }

    pub(in crate::manager::tests) fn flag(&self) -> bool {
        system::disabled_present(&self.root)
    }

    pub(in crate::manager::tests) fn lines(&self, path: &Path) -> Vec<String> {
        fs::read_to_string(path)
            .unwrap_or_default()
            .lines()
            .map(str::to_owned)
            .collect()
    }

    pub(in crate::manager::tests) fn args(&self) -> Vec<String> {
        self.lines(&self.args_log)
    }

    pub(in crate::manager::tests) fn s99(&self) -> Vec<String> {
        self.lines(&self.s99_log)
    }

    pub(in crate::manager::tests) fn s99_service(&self) -> Vec<String> {
        self.lines(&self.d.join("s99_service"))
    }

    pub(in crate::manager::tests) fn proc(&self) -> Vec<String> {
        self.lines(&self.proc_log)
    }

    pub(in crate::manager::tests) fn start_pids(&self) -> Vec<u32> {
        self.proc()
            .iter()
            .filter_map(|l| l.strip_prefix("start "))
            .map(|p| p.parse().unwrap())
            .collect()
    }

    pub(in crate::manager::tests) fn last_pid(&self) -> u32 {
        *self.start_pids().last().expect("fircd запускался")
    }

    pub(in crate::manager::tests) fn released(&self) -> bool {
        self.args().iter().any(|a| a.contains("--release"))
    }

    pub(in crate::manager::tests) fn pending(&self) -> Option<Pending> {
        self.store.get().pending
    }

    pub(in crate::manager::tests) fn pending_disabled(&self) -> Option<bool> {
        self.store.get().pending_disabled
    }
}

pub(super) fn signal(pid: u32, sig: libc::c_int) {
    // SAFETY: pid принадлежит дочернему процессу теста.
    assert_eq!(0, unsafe { libc::kill(pid as libc::pid_t, sig) });
}
