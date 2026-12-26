//! Модуль `mcp` (BEHAVIOR.md): старт и остановка по MODULES.md §4. API настроек и ключей — в
//! `api.rs`; транспорта MCP ещё нет.

mod api;

use std::future::Future;
use std::sync::Arc;

use awgm_mod_mcp::data::{self, Data};
use awgm_mod_mcp::keys::LastUsed;
use awgm_proto::env::Env;
use awgm_proto::exit;
use awgm_proto::log;
use awgm_proto::module::Module;
use awgm_proto::start::{self, hold};

const NAME: &str = "mcp";

fn main() {
    // B42: вне своих каталогов модуль ничего не меняет — снимать нечего.
    start::main(async { exit::OK }, |stop| run(|k| std::env::var(k).ok(), stop, Arc::default()))
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4).
/// Сокет слушается с самого начала: до `ready` ядро к модулю запросов не проксирует (§4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>, used: Arc<LastUsed>) -> u8 {
    let load = |env: &Env| awgm_store::load::<Data>(env.data_file.clone(), data::SCHEMA, |w| log::warn(w));
    let (module, store) = match Module::open(NAME, get, load) {
        Ok(opened) => opened,
        Err(code) => return code,
    };
    let core = module.core.clone();
    let app = api::router(api::St { store, core: core.clone(), used });
    // B45: по `stop` новых соединений нет, запросы в полёте дорабатывают.
    module.run(app, stop, hold(&core)).await
}

#[cfg(test)]
mod tests;
