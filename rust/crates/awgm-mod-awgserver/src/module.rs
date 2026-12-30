//! Жизнь модуля (MODULES.md §4). Желаемое состояние на старте — «на роутере нет нашего без записи» (B27):
//! серверу из записи модуль ничего не досылает и сам его не создаёт (B3).

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;

use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::invalidate::invalidate;
use awgm_proto::{log, module, start};

use crate::ops::{RESOURCE, St, sweep};
use crate::{api, data};

pub const NAME: &str = "awgserver";

/// Модуль от чтения окружения до выхода; результат — код выхода.
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let load = |env: &Env| awgm_store::load(env.data_file.clone(), data::SCHEMA, |w| log::warn(w));
    let turn = Arc::default();
    let last = Arc::clone(&turn);
    let code = module::run(NAME, get, stop, load, |core, store| {
        let st = St::new(core, store, turn);
        (api::router(st.clone()), life(st))
    })
    .await;
    // Начатые правки ушедших клиентов: замок отдаётся по очереди, последним — нам.
    drop(last.lock().await);
    code
}

async fn life(st: St) -> Result<Infallible, u8> {
    let mut events = start::connected(&st.core).await?;
    sweep(&st.core, &st.store.get()).await;
    start::ready(&st.core).await?;
    loop {
        let reason = match start::next(&mut events).await? {
            // Пропущенное за время обрыва не повторяется.
            CoreEvent::Connected { .. } => "connected",
            CoreEvent::IfaceChanged { id, .. } if st.store.get().owned.values().any(|o| o.link.ndms == id) => "iface",
            _ => continue,
        };
        invalidate(&st.core, RESOURCE, reason).await;
    }
}

#[cfg(test)]
mod tests;
