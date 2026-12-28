//! Хук удаления модуля `awgm-mod-firc uninstall` (`MODULES.md` §4, B27, B32,
//! B36, B41). Возвращает FIRC пользователю и довершает незавершённую смену
//! владельца; пакет, конфигурация и туннели остаются на месте. Ставят другой движок —
//! FIRC остаётся выключенным (`AWGM_REPLACED_BY`).

use std::path::Path;
use std::sync::Arc;
use std::time::{Duration, Instant};

use awgm_proto::core::Core;
use awgm_proto::env::{Env, REPLACED_BY};
use awgm_proto::exit;
use awgm_proto::log;

use crate::data::{Data, FIRC_SCHEMA, Owner};
use crate::manager::{Manager, RecoveryFailure};
use crate::oplock::OpLock;

const FAILED: u8 = 1;
/// Общий бюджет хука удаления: ядро снимает хук по HOOK_BOUND = 60 с; 50 с
/// оставляют запас на чтение данных, запись владельца и завершение процесса.
pub(crate) const UNINSTALL_BUDGET: Duration = Duration::from_secs(50);

/// Хук удаления с корнем `/` (production).
pub async fn uninstall(get: impl Fn(&str) -> Option<String>) -> u8 {
    uninstall_at(Path::new("/"), get).await
}

/// Тот же хук с параметризованным корнем для герметичных тестов.
pub async fn uninstall_at(root: &Path, get: impl Fn(&str) -> Option<String>) -> u8 {
    uninstall_at_with_budget(root, get, UNINSTALL_BUDGET).await
}

async fn uninstall_at_with_budget(
    root: &Path,
    get: impl Fn(&str) -> Option<String>,
    budget: Duration,
) -> u8 {
    let by = get(REPLACED_BY);
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(error) => {
            log::error(error);
            return exit::CONFIG;
        }
    };
    let store = match awgm_store::load::<Data>(env.data_file.clone(), FIRC_SCHEMA, |w| log::warn(w)) {
        Ok(store) => store,
        Err(error) => {
            log::error(error);
            return exit::CONFIG;
        }
    };
    {
        let data = store.get();
        if data.owner == Owner::User && data.pending.is_none() {
            // FIRC уже у пользователя и незавершённой смены нет: модулю нечего
            // возвращать и незачем запускать/останавливать его службу (B32).
            return exit::OK;
        }
    }
    let core = Core::from_env(&env, "firc".parse().expect("имя модуля годно"));
    let lock = Arc::new(OpLock::default());
    let (manager, _crash) = match Manager::new(
        root.to_path_buf(),
        env.run_dir.clone(),
        store,
        core,
        lock,
        tokio::runtime::Handle::current(),
    ) {
        Ok(value) => value,
        Err(error) => {
            log::error(format_args!("менеджер FIRC для хука удаления: {error}"));
            return FAILED;
        }
    };
    // Служба, запущенная посреди `opkg install`, встала бы на полураспакованный пакет.
    match manager.package_ops(None).installing() {
        Ok(false) => {}
        Ok(true) => {
            log::error("opkg ещё ставит пакет FIRC: повторите удаление, когда он закончит");
            return FAILED;
        }
        Err(error) => {
            log::error(error);
            return FAILED;
        }
    }
    let deadline = Instant::now() + budget;
    let done = match &by {
        Some(by) => format!("FIRC остановлен: вместо него ставится {by}"),
        None => "FIRC возвращён пользователю".to_owned(),
    };
    let outcome = tokio::task::spawn_blocking(move || match by {
        Some(_) => manager.uninstall_replaced(deadline),
        None => manager.uninstall_owner(deadline),
    })
    .await;
    match outcome {
        Ok(Ok(())) => {
            log::info(done);
            exit::OK
        }
        Ok(Err(RecoveryFailure { failure, ownership_returned: true })) => {
            log::warn(failure.message);
            exit::OK
        }
        Ok(Err(RecoveryFailure { failure, ownership_returned: false })) => {
            log::error(failure.message);
            FAILED
        }
        Err(error) => {
            log::error(format_args!("хук удаления FIRC: {error}"));
            FAILED
        }
    }
}

#[cfg(test)]
#[path = "uninstall_tests.rs"]
mod tests;
