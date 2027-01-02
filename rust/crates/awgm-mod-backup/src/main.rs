//! Компонент «Резервное копирование» (BEHAVIOR.md): файл копии, порядок и итог восстановления. Части копии берёт и
//! восстанавливает ядро (право `backup`); своего на роутере и в файлах у модуля нет.

mod api;
mod envelope;
mod export;
mod keeper;
mod place;
mod restore;
mod view;

use std::convert::Infallible;
use std::future::Future;

use awgm_proto::env::Env;
use awgm_proto::{exit, module, start};

use crate::keeper::Keeper;

const NAME: &str = "backup";
/// Ответ `GET /state` изменился.
const STATE: &str = "backup.state";

fn main() {
    // Хук удаления: снимать нечего.
    start::main(async { exit::OK }, run)
}

/// Модуль от чтения окружения до выхода; результат — код выхода.
async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let version = |env: &Env| Ok::<_, Infallible>(env.core_version.clone());
    module::run(NAME, get, stop, version, |core, version| (api::router(Keeper::new(core.clone(), version)), start::hold(core))).await
}

#[cfg(test)]
mod tests;
