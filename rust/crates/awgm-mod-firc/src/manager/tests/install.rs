//! Гибель модуля посреди установки и обновления пакета (B31, B40).

use super::super::*;
use super::fixture::*;
use crate::oplock::Action;
use crate::test_opkg::{calls, end, fake_opkg, hook, installs, left_running, offer};
use awgm_devkit::assert_reaped;
use std::fs;

const NEW: &str = "0.10.1-1";

impl Fx {
    /// В фиде — [`NEW`]; пакета нет, `fircd` появляется с ним.
    fn without_package(&self) {
        fake_opkg(&self.d);
        offer(&self.d, NEW);
        fs::remove_file(self.root.join("opt/lib/opkg/info/firc.control")).unwrap();
        fs::rename(self.root.join("opt/bin/fircd"), self.d.join("fircd")).unwrap();
        hook(&self.d, "install", &format!("{}; cp \"$D/fircd\" \"$D/root/opt/bin/fircd\"", installs(NEW)));
    }

    /// Гибель в точке `point` операции, перезапуск модуля и приведение на старте.
    async fn dies_in(&mut self, point: &'static str, action: Action) -> Result<(), Failure> {
        let fetch = self.d.join("awgm-fetch");
        self.crash_after(point, move |m| {
            let op = Arc::new(OpLock::default()).begin_owned(action).unwrap();
            let ops = m.package_ops(Some(fetch));
            if action == Action::Install { m.install_package(&ops, &op) } else { m.upgrade_package(&ops, &op) }
        })
        .await;
        self.restart_manager().await;
        assert_eq!(self.manager.interrupted_action(), action, "{point}");
        self.block(|m| m.converge_on_start()).await
    }
}

// B31, B40: до `opkg` — владелец и метка прежние, отказ назван; после него пакет стоит — он у AWGM, но
// выключен, и следующий запуск это не меняет.
#[tokio::test]
async fn b40_install_crash_after_each_step_is_settled() {
    for (i, (point, flag)) in [("install:pending", false), ("install:flag", false), ("install:flag", true)].into_iter().enumerate() {
        let mut fx = Fx::new(&format!("install-crash-{i}")).await;
        fx.without_package();
        if flag {
            system::set_disabled(&fx.root).unwrap();
        }
        let e = fx.dies_in(point, Action::Install).await.unwrap_err();
        assert_eq!((e.status, e.code.as_str()), (502, "firc.package_failed"), "{point}: {e}");
        assert_eq!(fx.manager.snapshot().last_error, Some(e.message), "{point}");
        assert_eq!((fx.manager.owner(), fx.pending(), fx.pending_disabled()), (Owner::User, None, None), "{point}");
        assert_eq!(fx.flag(), flag, "{point}");
    }

    let mut fx = Fx::new("install-crash-done").await;
    fx.without_package();
    fx.dies_in("install:opkg", Action::Install).await.unwrap();
    assert_eq!((fx.manager.owner(), fx.pending(), fx.pending_disabled()), (Owner::Awgm, None, None));
    assert!(fx.flag() && fx.start_pids().is_empty());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    fx.assert_no_s99_start("install:opkg");
    fx.enable().await.unwrap();
    assert!(fx.manager.snapshot().running());
}

// B31, B40: гибель посреди обновления — тот, кто владел, владеет и дальше, `fircd` запущен снова.
#[tokio::test]
async fn b40_upgrade_crash_restarts_fircd() {
    for point in ["upgrade:stop", "upgrade:opkg"] {
        let mut fx = Fx::new("upgrade-crash").await;
        fake_opkg(&fx.d);
        offer(&fx.d, NEW);
        fx.adopt().await.unwrap();
        let old = fx.last_pid();
        fx.dies_in(point, Action::Upgrade).await.unwrap_or_else(|e| panic!("{point}: {e}"));
        fx.assert_awgm_running(old);
        assert_reaped(old);
    }
}

// B31: дождаться `opkg` прежнего модуля не вышло, а он ещё ставит пакет — любая операция и старт отказывают,
// ничего не тронув: ни `fircd`, ни отдельная служба не запускаются, `--release` не зовётся.
#[tokio::test]
async fn b31_nothing_starts_while_opkg_of_previous_module_runs() {
    for owner in [Owner::Awgm, Owner::User] {
        let fx = Fx::build("opkg-alive", Some(owner)).await;
        fx.set_holder(Some("firc").filter(|_| owner == Owner::Awgm));
        fake_opkg(&fx.d);
        let opkg = left_running(&fx.d);
        let fetch = fx.d.join("awgm-fetch");
        let results = fx
            .block(move |m| {
                let op = Arc::new(OpLock::default()).begin_owned(Action::Install).unwrap();
                let ops = m.package_ops(Some(fetch));
                [
                    ("enable", m.enable()),
                    ("restart", m.restart()),
                    ("disable", m.disable()),
                    ("adopt", m.adopt()),
                    ("return", m.return_to_user()),
                    ("install", m.install_package(&ops, &op)),
                    ("upgrade", m.upgrade_package(&ops, &op)),
                    ("старт", m.converge_on_start()),
                ]
            })
            .await;
        for (what, result) in results {
            let e = result.expect_err(what);
            assert_eq!((e.status, e.code.as_str()), (409, "firc.busy"), "{what}: {e}");
        }
        assert!(fx.args().is_empty() && fx.s99().is_empty() && calls(&fx.d).is_empty());
        assert_eq!((fx.manager.owner(), fx.pending(), fx.flag()), (owner, None, false));
        assert!(fx.manager.snapshot().last_error.unwrap().contains("opkg ещё ставит"));
        end(opkg);
        if owner == Owner::Awgm { fx.enable().await } else { fx.adopt().await }.unwrap();
        assert!(fx.manager.snapshot().running());
    }
}

// B31: не узнать, идёт ли `opkg`, — тоже отказ: `fircd` вслепую не запускается.
#[tokio::test]
async fn b31_unreadable_opkg_lock_refuses() {
    let fx = Fx::new("opkg-unknown").await;
    let dir = fx.root.join("tmp/awgm-firc");
    fs::create_dir_all(dir.parent().unwrap()).unwrap();
    fs::write(&dir, "").unwrap();
    assert_eq!(fx.adopt().await.unwrap_err().status, 500);
    assert!(fx.args().is_empty());
    fs::remove_file(&dir).unwrap();
    fx.adopt().await.unwrap();
}
