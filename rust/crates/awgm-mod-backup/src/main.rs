//! Компонент «Резервное копирование» (BEHAVIOR.md): файл копии, порядок и итог восстановления. Части копии берёт и
//! восстанавливает ядро (право `backup`); своего на роутере и в файлах у модуля нет.

mod api;
mod view;

use std::convert::Infallible;
use std::future::Future;

use awgm_proto::{exit, module, start};

const NAME: &str = "backup";

fn main() {
    // Хук удаления: снимать нечего.
    start::main(async { exit::OK }, run)
}

/// Модуль от чтения окружения до выхода; результат — код выхода.
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    module::run(NAME, get, stop, |_| Ok::<_, Infallible>(()), |core, ()| (api::router(), start::hold(core))).await
}
