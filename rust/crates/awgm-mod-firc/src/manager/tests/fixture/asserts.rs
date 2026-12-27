//! Проверки исхода сценария.

use super::*;
use std::fs;

impl Fx {
    pub(in crate::manager::tests) fn assert_user_unowned(&self, ctx: &str) {
        assert_eq!(self.manager.owner(), Owner::User, "{ctx}");
        assert_eq!(self.pending(), None, "{ctx}");
        assert!(!self.flag(), "{ctx}");
        assert_eq!(*self.holder.lock().unwrap(), None, "{ctx}");
        assert!(!self.manager.snapshot().running(), "{ctx}");
    }

    pub(in crate::manager::tests) fn assert_s99_stop_restart(&self, ctx: &str) {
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

    pub(in crate::manager::tests) fn assert_restart_count(&self, expected: usize, ctx: &str) {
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

    pub(in crate::manager::tests) fn assert_no_s99_start(&self, ctx: &str) {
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

    pub(in crate::manager::tests) fn assert_no_s99_service(&self, ctx: &str) {
        assert!(
            self.s99_service().is_empty(),
            "{ctx}: {:?}",
            self.s99_service()
        );
    }

    pub(in crate::manager::tests) fn assert_adopt_crash_result(&self, point: &str) {
        assert_eq!(
            self.released(),
            matches!(point, "adopt:launch-marker" | "adopt:start"),
            "{point}: {:?}",
            self.args()
        );
    }

    pub(in crate::manager::tests) fn assert_user_marker_cleared(&self, ctx: &str) {
        assert_eq!(self.manager.owner(), Owner::User, "{ctx}");
        assert_eq!(self.pending(), None, "{ctx}");
        assert_eq!(self.pending_disabled(), None, "{ctx}");
        assert!(!self.flag(), "{ctx}");
        assert_eq!(*self.holder.lock().unwrap(), None, "{ctx}");
    }

    pub(in crate::manager::tests) fn assert_user_disabled_restored(&self, ctx: &str) {
        assert_eq!(self.manager.owner(), Owner::User, "{ctx}");
        assert_eq!(self.pending(), None, "{ctx}");
        assert_eq!(self.pending_disabled(), None, "{ctx}");
        assert!(self.flag(), "{ctx}: метка disabled восстановлена");
        assert_eq!(*self.holder.lock().unwrap(), None, "{ctx}");
    }

    pub(in crate::manager::tests) async fn assert_adopt_stop_timeout(&self) {
        let error = self.adopt().await.unwrap_err();
        assert_eq!(
            (error.status, error.code.as_str()),
            (502, "firc.standalone_failed"),
            "{error:?}"
        );
        assert!(error.message.contains("S99firc stop"), "{}", error.message);
    }

    pub(in crate::manager::tests) async fn assert_return_start_failure(&self) {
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

    pub(in crate::manager::tests) async fn assert_service_not_retried(&mut self, ctx: &str, last_error: &str) {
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

    pub(in crate::manager::tests) fn assert_user_recovered(&self, ctx: &str) {
        self.assert_user_unowned(ctx);
        assert!(
            self.s99().iter().any(|l| l.ends_with(" restart")),
            "{ctx}: {:?}",
            self.s99()
        );
        assert_eq!(self.s99_service().last().map(String::as_str), Some("started"), "{ctx}");
    }

    pub(in crate::manager::tests) async fn assert_failed_recovery_and_retry(&mut self, owner: Owner, pending: Pending) {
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

    pub(in crate::manager::tests) fn assert_clean_user(&self) {
        assert_eq!(self.manager.owner(), Owner::User);
        assert!(!self.data_file.exists());
        assert!(!self.flag());
        assert!(self.args().is_empty() && self.s99().is_empty());
    }

    pub(in crate::manager::tests) fn assert_user_stopped(&self, pid: Option<u32>) {
        assert_eq!(self.manager.owner(), Owner::User);
        assert!(!self.flag());
        assert_eq!(*self.holder.lock().unwrap(), None);
        assert!(!self.manager.snapshot().running());
        if let Some(pid) = pid {
            awgm_devkit::assert_reaped(pid);
        }
    }

    pub(in crate::manager::tests) fn assert_awgm_running(&self, old: u32) {
        assert_eq!(self.manager.owner(), Owner::Awgm);
        assert!(self.flag());
        assert_eq!(self.holder.lock().unwrap().as_deref(), Some("firc"));
        assert!(self.manager.snapshot().running());
        awgm_devkit::assert_reaped(old);
        assert_eq!(self.start_pids().len(), 2);
        assert!(!self.s99().iter().any(|l| l.ends_with(" start")));
    }

    pub(in crate::manager::tests) fn assert_release_arg(&self, index: usize) {
        let args = self.args();
        let expected = format!(
            "--config {} --output-floor warn --release",
            self.root.join("opt/etc/firc/firc.conf").display()
        );
        assert!(args[index].ends_with(&expected), "{args:?}");
        assert!(!args[index].contains("--purge"), "{args:?}");
    }
}
