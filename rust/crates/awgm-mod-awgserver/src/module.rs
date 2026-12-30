//! Жизнь модуля (MODULES.md §4). Желаемое состояние — «на роутере нет нашего без записи» (B27):
//! серверу из записи модуль ничего не досылает и сам его не создаёт (B3).

use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use awgm_net::wgnl::WgRead;
use awgm_proto::core::Events;
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::{log, module, start};
use tokio::sync::{Notify, watch};

use crate::live::Live;
use crate::ops::St;
use crate::{api, data};

pub const NAME: &str = "awgserver";

/// Модуль от чтения окружения до выхода; результат — код выхода.
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>, wg: Arc<dyn WgRead>) -> u8 {
    let load = |env: &Env| awgm_store::load(env.data_file.clone(), data::SCHEMA, |w| log::warn(w));
    let turn = Arc::default();
    let last = Arc::clone(&turn);
    // Долгий поток сам не кончается и держал бы остановку: с ней отпускается отправитель.
    let (alive, down) = watch::channel(());
    let stop = async move {
        stop.await;
        drop(alive);
    };
    let code = module::run(NAME, get, stop, load, |core, store| {
        let st = St::new(core, store, turn, Live::new(wg), down);
        (api::router(st.clone()), life(st))
    })
    .await;
    // Начатые правки ушедших клиентов: замок отдаётся по очереди, последним — нам.
    drop(last.lock().await);
    code
}

async fn life(st: St) -> Result<Infallible, u8> {
    let mut events = start::connected(&st.core).await?;
    // Готовность — до чтения роутера: молчащий держал бы её дольше срока, а серверы работают и без модуля.
    start::ready(&st.core).await?;
    let due = Due { sweep: AtomicBool::new(true), event: Notify::new() };
    tokio::select! {
        ended = follow(&st, &mut events, &due) => ended,
        never = clean(&st, &due) => match never {},
    }
}

/// Уборка сирот (B27): нужна ли она и повод попробовать.
struct Due {
    sweep: AtomicBool,
    event: Notify,
}

async fn follow(st: &St, events: &mut Events, due: &Due) -> Result<Infallible, u8> {
    loop {
        let event = start::next(events).await?;
        let reason = match event {
            // Пропущенное за время обрыва не повторяется.
            CoreEvent::Connected { .. } => {
                due.sweep.store(true, Ordering::Relaxed);
                due.event.notify_one();
                "connected"
            }
            CoreEvent::IfaceChanged { id, .. } => {
                // Роутер ожил: непрочитанный список теперь может прочитаться.
                due.event.notify_one();
                if !st.store.get().owned.values().any(|o| o.link.ndms == id) {
                    continue;
                }
                "iface"
            }
            _ => continue,
        };
        st.changed(reason).await;
    }
}

/// Снимает сирот, как только прочитан список роутера; не прочитан — ждёт события, а не срока.
async fn clean(st: &St, due: &Due) -> Infallible {
    let mut unread = false;
    loop {
        if due.sweep.swap(false, Ordering::Relaxed) {
            if st.sweep().await {
                if std::mem::take(&mut unread) {
                    // Состояния были неизвестны.
                    st.changed("router").await;
                }
            } else {
                unread = true;
                due.sweep.store(true, Ordering::Relaxed);
            }
        }
        due.event.notified().await;
    }
}

#[cfg(test)]
mod tests;
