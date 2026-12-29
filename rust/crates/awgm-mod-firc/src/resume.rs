//! Приведение системы на старте. Прежний процесс модуля мог не пережить свой `opkg install`: пока тот
//! идёт, `fircd` не запускается, а операции получают `firc.busy` (B31, B33).

use std::sync::Arc;

use awgm_mod_firc::{Manager, OpLock, PackageOps};
use awgm_proto::log;

/// Готовность модуля чужого `opkg` не ждёт: за его концом следит задача, держащая замок операции.
/// Звать до `ready`: операций из панели ещё нет.
pub async fn converge(manager: &Manager, packages: &Arc<PackageOps>, lock: &Arc<OpLock>) {
    // Отказ узнать или ждать — не повод запускать: `converge_on_start` проверит `opkg` ещё раз сам.
    let Ok(Some(ended)) = packages.install_end() else { return start(manager).await };
    let mut op = lock.begin_owned(manager.interrupted_action()).expect("до ready операций нет");
    log::warn("opkg прежнего запуска модуля ещё ставит пакет FIRC: fircd — после него");
    let (manager, packages) = (manager.clone(), Arc::clone(packages));
    tokio::spawn(async move {
        let _ = ended.await;
        // Его ipk больше никому не нужен.
        let _ = packages.install_end();
        start(&manager).await;
        if let Some(error) = manager.snapshot().last_error {
            op.fail(error);
        }
    });
}

async fn start(manager: &Manager) {
    let mgr = manager.clone();
    match tokio::task::spawn_blocking(move || mgr.converge_on_start()).await {
        // Ошибка приведения уже записана в lastError и журнал один раз (B40).
        Ok(Ok(())) | Ok(Err(_)) => {}
        Err(error) => log::error(format_args!("приведение FIRC: {error}")),
    }
}
