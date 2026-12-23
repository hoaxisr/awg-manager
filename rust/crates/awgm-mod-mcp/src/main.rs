//! Модуль `mcp` (BEHAVIOR.md): старт и остановка по MODULES.md §4. API настроек и ключей — в
//! `api.rs`; транспорта MCP ещё нет.

mod api;
mod log;

use std::future::Future;
use std::sync::Arc;

use awgm_mod_mcp::data::{self, Data};
use awgm_mod_mcp::keys::LastUsed;
use awgm_proto::core::Core;
use awgm_proto::env::Env;
use awgm_proto::exit;
use awgm_proto::start::{self, bind, fail, hold, serve};

const NAME: &str = "mcp";

fn main() {
    // B42: вне своих каталогов модуль ничего не меняет — снимать нечего.
    if std::env::args().nth(1).as_deref() == Some("uninstall") {
        return;
    }
    start::main(|stop| run(|k| std::env::var(k).ok(), stop, Arc::default()))
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4).
/// Сокет слушается с самого начала: до `ready` ядро к модулю запросов не проксирует (§4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>, used: Arc<LastUsed>) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let store = match awgm_store::load::<Data>(env.data_file.clone(), data::SCHEMA, |w| log::warn(w)) {
        Ok(s) => s,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let listener = match bind(&env.module_sock) {
        Ok(l) => l,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let core = Core::from_env(&env, NAME.parse().expect("имя модуля годно"));
    let app = api::router(api::St { store, core: core.clone(), used });
    let server = serve(listener, app);
    let code = tokio::select! {
        () = stop => exit::OK,
        c = hold(&core) => c,
    };
    // B45: новых соединений нет, запросы в полёте дорабатывают. Файл сокета снимает ядро.
    server.close().await;
    code
}

#[cfg(test)]
mod tests;
