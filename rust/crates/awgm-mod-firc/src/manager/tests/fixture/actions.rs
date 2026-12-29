//! Операции менеджера из тестов: вызовы, гибель, перезапуск.

use super::*;

impl Fx {
    pub(in crate::manager::tests) async fn block<T: Send + 'static>(&self, f: impl FnOnce(&Manager) -> T + Send + 'static) -> T {
        let m = self.manager.clone();
        tokio::task::spawn_blocking(move || f(&m)).await.unwrap()
    }

    pub(in crate::manager::tests) async fn crash_after<T: Send + 'static>(&self, point: &'static str, f: impl FnOnce(&Manager) -> T + Send + 'static) {
        self.manager.set_crash_after(Some(point));
        let m = self.manager.clone();
        let error = tokio::task::spawn_blocking(move || f(&m))
            .await
            .err()
            .expect("ожидалась смоделированная гибель");
        assert!(error.is_panic(), "ожидалась смоделированная гибель: {error:?}");
    }

    pub(in crate::manager::tests) async fn shutdown(&self) {
        let m = self.manager.clone();
        tokio::task::spawn_blocking(move || m.shutdown()).await.unwrap();
    }

    pub(in crate::manager::tests) async fn converge_ok(&self, ctx: &str) {
        self.block(|m| m.converge_on_start())
            .await
            .unwrap_or_else(|e| panic!("{ctx}: {e}"));
    }

    pub(in crate::manager::tests) fn start_shutdown_waiting(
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

    pub(in crate::manager::tests) async fn crash_converge(&mut self, point: &'static str) {
        self.manager.set_crash_after(Some(point));
        let m = self.manager.clone();
        let error = tokio::task::spawn_blocking(move || m.converge_on_start())
            .await
            .err()
            .unwrap_or_else(|| panic!("{point}: ожидалась гибель"));
        assert!(error.is_panic(), "{point}");
    }

    pub(in crate::manager::tests) async fn restart_manager(&mut self) {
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

    pub(in crate::manager::tests) async fn adopt(&self) -> Result<(), Failure> {
        self.block(Manager::adopt).await
    }

    pub(in crate::manager::tests) async fn return_to_user(&self) -> Result<(), Failure> {
        self.block(Manager::return_to_user).await
    }

    pub(in crate::manager::tests) async fn enable(&self) -> Result<(), Failure> {
        self.block(Manager::enable).await
    }

    pub(in crate::manager::tests) async fn disable(&self) -> Result<(), Failure> {
        self.block(Manager::disable).await
    }

    pub(in crate::manager::tests) async fn restart(&self) -> Result<(), Failure> {
        self.block(Manager::restart).await
    }

    pub(in crate::manager::tests) async fn set_owner(&self, owner: Owner) {
        self.block(move |m| m.write_owner(owner)).await.unwrap();
    }

    pub(in crate::manager::tests) async fn prepare_pending(&self, owner: Owner, pending: Pending, disabled: bool) {
        self.set_owner(owner).await;
        self.block(move |m| match pending {
            Pending::Adopt => m.set_pending_adopt(disabled),
            Pending::AdoptStarted => m.set_pending_adopt_started(disabled),
            Pending::Return => m.set_pending_return(),
            Pending::Install => m.set_pending_install(disabled),
        })
        .await
        .unwrap();
    }

    pub(in crate::manager::tests) async fn block_capture<T: Send + 'static>(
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
