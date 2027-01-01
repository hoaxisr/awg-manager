//! Компонент «Политики доступа» (BEHAVIOR.md): страница политик роутера. Пишет политики ядро (право `policies`);
//! своего на роутере и в файлах у модуля нет.

mod api;
mod devices;
mod view;

use std::convert::Infallible;
use std::future::Future;

use awgm_proto::core::Core;
use awgm_proto::events::{CoreEvent, HookName};
use awgm_proto::invalidate::invalidate;
use awgm_proto::{exit, module, start};

const NAME: &str = "policies";
/// Ответ `GET /state` изменился.
const STATE: &str = "policies.state";

fn main() {
    // Хук удаления: снимать нечего, политики — настройка человека.
    start::main(async { exit::OK }, run)
}

/// Модуль от чтения окружения до выхода; результат — код выхода.
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    module::run(NAME, get, stop, |_| Ok::<_, Infallible>(()), |core, ()| (api::router(core.clone()), life(core))).await
}

/// О правке в веб-интерфейсе роутера события нет.
async fn life(core: Core) -> Result<Infallible, u8> {
    let mut events = start::connected(&core).await?;
    start::ready(&core).await?;
    loop {
        let reason = match start::next(&mut events).await? {
            // Пропущенное за время обрыва не повторяется.
            CoreEvent::Connected { .. } => "connected",
            // Приходит и вслед за удержанием туннеля без связи, и вслед за его возвратом.
            CoreEvent::TunnelChanged { .. } => "tunnel",
            CoreEvent::IfaceChanged { hook: HookName::IfCreated | HookName::IfDestroyed, .. } => "iface",
            CoreEvent::ModuleChanged { .. } => "module",
            _ => continue,
        };
        invalidate(&core, STATE, reason).await;
    }
}

#[cfg(test)]
mod tests;
