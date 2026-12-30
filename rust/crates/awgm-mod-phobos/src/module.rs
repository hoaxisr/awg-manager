//! Жизнь модуля (MODULES.md §4, BEHAVIOR.md B59): файл данных → сокет → `connected` → сверка движка →
//! `ready` → поводы скачать. Загрузка `ready` не держит.

use std::convert::Infallible;
use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use awgm_proto::core::{Core, CoreError, Events};
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::{log, module, start};
use awgm_store::StoreHandle;

use crate::data::{self, Data};
use crate::engine::Engine;
use crate::pins::{self, Pin};
use crate::api;

pub const NAME: &str = "phobos";

/// Что у теста своё: где движок, какой он и сколько ждать загрузку.
pub struct Cfg {
    pub dir: PathBuf,
    pub pin: Pin,
    pub bound: Duration,
}

impl Cfg {
    pub fn router() -> Cfg {
        // 20 минут, как у загрузок ядра (B10).
        Cfg { dir: pins::DIR.into(), pin: pins::OWN, bound: Duration::from_secs(20 * 60) }
    }
}

/// Модуль от чтения окружения до выхода; результат — код выхода.
pub async fn run(cfg: Cfg, get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let load = |env: &Env| {
        let store: Result<StoreHandle<Data>, _> = awgm_store::load(env.data_file.clone(), data::SCHEMA, |w| log::warn(w));
        store.map(|store| (store, env.fetch.clone()))
    };
    module::run(NAME, get, stop, load, |core, (store, fetch)| {
        let engine = Engine::new(core.clone(), store.clone(), cfg.pin, cfg.dir, cfg.bound, fetch);
        (api::router(engine.clone()), life(core, store, engine))
    })
    .await
}

async fn life(core: Core, store: StoreHandle<Data>, engine: Engine) -> Result<Infallible, u8> {
    let mut events = start::connected(&core).await?;
    engine.check().await;
    start::ready(&core).await?;
    if !store.get().tunnels.is_empty() {
        engine.want();
    }
    tokio::select! {
        ended = follow(&core, &store, &engine, &mut events) => ended,
        never = engine.work() => match never {},
    }
}

async fn follow(core: &Core, store: &StoreHandle<Data>, engine: &Engine, events: &mut Events) -> Result<Infallible, u8> {
    loop {
        match start::next(events).await? {
            CoreEvent::TunnelChanged { id } if store.get().tunnels.contains_key(&id) => match core.tunnel(&id).await {
                Ok(t) if t.enabled => engine.want(),
                Ok(_) | Err(CoreError::Api { status: 404, .. }) => {}
                Err(e) => log::warn(format_args!("туннель {id} не прочитан: {e}")),
            },
            CoreEvent::ClockSet {} => engine.clock_set(),
            _ => {}
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
