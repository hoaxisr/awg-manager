//! Модуль FIRC (BEHAVIOR.md): старт по MODULES.md §4, владение процессом
//! `fircd`, операции жизненного цикла, статус интеграции, события ядра и
//! штатная остановка.

mod api;
mod gate;
#[cfg(test)]
mod testutil;
#[cfg(test)]
mod tests;

use std::convert::Infallible;
use std::future::Future;
use std::path::PathBuf;
use std::sync::Arc;

use awgm_mod_firc::proxy::{Proxy, SOCKET_PATH};
use awgm_mod_firc::{Data, ExitInfo, FIRC_SCHEMA, Manager, OpLock};
use awgm_proto::core::Core;
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use awgm_proto::log;
use awgm_proto::module;
use awgm_proto::start;
use tokio::sync::mpsc;

const NAME: &str = "firc";
/// Корень системы на роутере; тесты подставляют временный каталог.
const PACKAGE_ROOT: &str = "/";
/// Иной ненулевой код после `ready`: ядро делает один немедленный перезапуск (B11).
const CRASH: u8 = 1;

fn main() {
    start::main(awgm_mod_firc::uninstall(|k| std::env::var(k).ok()), run);
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4).
/// Сокет слушается с самого начала: до `ready` ядро к модулю запросов не проксирует (§4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    run_at(PathBuf::from(PACKAGE_ROOT), get, stop).await
}

async fn run_at(root: PathBuf, get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let load = |env: &Env| awgm_store::load::<Data>(env.data_file.clone(), FIRC_SCHEMA, |w| log::warn(w));
    // B39: окружение → данные → сокет; при отказе 78 и файл сокета не создаётся.
    let (module, store) = match module::Module::open(NAME, get, load) {
        Ok(opened) => opened,
        Err(code) => return code,
    };
    let core = module.core.clone();
    let lock = Arc::new(OpLock::default());
    let (manager, crash) = match Manager::new(
        root.clone(),
        module.env.run_dir.clone(),
        store,
        core.clone(),
        Arc::clone(&lock),
        tokio::runtime::Handle::current(),
    ) {
        Ok(value) => value,
        Err(error) => return start::fail(exit::CONFIG, error),
    };
    let proxy = Arc::new(Proxy::new(root.join(SOCKET_PATH)));
    let app = api::router(api::St {
        root,
        manager: manager.clone(),
        lock,
        proxy: Arc::clone(&proxy),
        core: core.clone(),
    });
    let server = module.serve(app);
    let code = module::until(stop, lifecycle(&core, &manager, &proxy, crash)).await;
    // B7/B6: новых соединений нет, запросы в полёте дорабатывают; отмена
    // операций даёт им завершиться, а shutdown останавливает принадлежащий
    // fircd. Файл сокета оставляет ядро.
    log::info("модуль FIRC останавливается");
    // B20: открытый поток — тоже запрос в полёте, сам он не кончится.
    proxy.set_viewers(false);
    let closing = server.close();
    let mgr = manager.clone();
    let stopping = tokio::task::spawn_blocking(move || mgr.shutdown());
    let _ = tokio::join!(closing, stopping);
    code
}

async fn lifecycle(
    core: &Core,
    manager: &Manager,
    proxy: &Proxy,
    mut crash: mpsc::UnboundedReceiver<ExitInfo>,
) -> Result<Infallible, u8> {
    let mut events = start::connected(core).await?;
    let mgr = manager.clone();
    match tokio::task::spawn_blocking(move || mgr.converge_on_start()).await {
        // Ошибка приведения уже записана в lastError и журнал один раз (B40).
        Ok(Ok(())) | Ok(Err(_)) => {}
        Err(error) => log::error(format_args!("приведение FIRC: {error}")),
    }
    start::ready(core).await?;
    loop {
        tokio::select! {
            biased;
            Some(info) = crash.recv() => {
                log::error(format_args!("fircd упал ({info})"));
                return Err(CRASH);
            }
            event = start::next(&mut events) => {
                if let CoreEvent::Viewers { present } = event? {
                    proxy.set_viewers(present);
                }
            }
        }
    }
}
