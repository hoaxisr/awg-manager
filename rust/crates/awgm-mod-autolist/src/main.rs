//! Модуль «Автосписок» (BEHAVIOR.md): находит сайты, которые дома не открываются напрямую, и ведёт список доменов,
//! который Shoes отправляет через туннель или прокси.

mod api;
mod capture;
mod card;
mod check;
mod data;
mod desk;
mod domain;
mod life;
mod shoes;

use std::future::Future;

use awgm_proto::env::Env;
use awgm_proto::{exit, log, module, start};

const NAME: &str = "autolist";

fn main() {
    start::main(async { exit::OK }, run)
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let load = |env: &Env| {
        let store = awgm_store::load::<data::Data>(env.data_file.clone(), data::SCHEMA, |w| log::warn(w))?;
        Ok::<_, awgm_store::StoreError>((store, env.fetch.clone()))
    };
    let parts = |core, (store, fetch)| {
        let st = life::App::new(core, store, fetch);
        (api::router(st.clone()), life::run(st))
    };
    module::run(NAME, get, stop, load, parts).await
}

#[cfg(test)]
mod tests;
