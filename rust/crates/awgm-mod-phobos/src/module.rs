//! Жизнь модуля (MODULES.md §4, BEHAVIOR.md B59): файл данных → сокет → `connected` → сверка движка →
//! процессы туннелей → `ready` → события. Загрузка движка `ready` не держит.

use std::convert::Infallible;
use std::future::Future;
use std::path::PathBuf;
use std::time::Duration;

use awgm_proto::core::{Core, Events};
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::invalidate::invalidate;
use awgm_proto::module::{self, Module};
use awgm_proto::{exit, log, start};
use awgm_store::StoreHandle;
use tokio::sync::mpsc::UnboundedReceiver;

use crate::api;
use crate::data::{self, Data};
use crate::engine::{Engine, RESOURCE};
use crate::pins::{self, Pin};
use crate::runner::{Runner, Said};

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
    let load = |env: &Env| awgm_store::load::<Data>(env.data_file.clone(), data::SCHEMA, |w| log::warn(w));
    let (module, store) = match Module::open(NAME, get, load) {
        Ok(opened) => opened,
        Err(code) => return code,
    };
    let core = module.core.clone();
    let (runner, said) = Runner::new(core.clone(), store.clone(), module.env.run_dir.clone());
    let engine = Engine::new(core.clone(), store.clone(), runner.clone(), cfg, module.env.fetch.clone());
    let server = module.serve(api::router(engine.clone()));
    let code = module::until(stop, life(core, store, engine, said)).await;
    // Жизнь брошена: запускать больше некому, процессы останавливаются разом (B61).
    let closed = server.close();
    runner.stop().await;
    closed.await;
    code
}

async fn life(core: Core, store: StoreHandle<Data>, engine: Engine, said: UnboundedReceiver<Said>) -> Result<Infallible, u8> {
    let mut events = start::connected(&core).await?;
    engine.check().await;
    reconcile(&engine).await?;
    start::ready(&core).await?;
    if !store.get().tunnels.is_empty() {
        engine.want();
    }
    tokio::select! {
        ended = follow(&core, &engine, &mut events, said) => ended,
        never = engine.work() => match never {},
    }
}

/// Ядро не отдало список — не с чем сводить: выход, как при его пропаже.
async fn reconcile(engine: &Engine) -> Result<bool, u8> {
    engine.runner.all().await.map_err(|e| start::fail(exit::CORE_GONE, format_args!("список туннелей не прочитан: {e}")))
}

/// Одна очередь на события ядра, слова процессов и действия человека: проходы не обгоняют друг друга.
async fn follow(core: &Core, engine: &Engine, events: &mut Events, mut said: UnboundedReceiver<Said>) -> Result<Infallible, u8> {
    let runner = &engine.runner;
    loop {
        let changed = tokio::select! {
            event = start::next(events) => match event? {
                CoreEvent::Connected { .. } => reconcile(engine).await?,
                CoreEvent::TunnelChanged { id } => {
                    let now = runner.changed(&id).await;
                    if now.enabled {
                        engine.want();
                    }
                    now.changed
                }
                CoreEvent::TunnelDeleted { id } => runner.forget(&id).await,
                CoreEvent::ClockSet {} => {
                    engine.clock_set();
                    false
                }
                _ => false,
            },
            Some(said) = said.recv() => runner.hear(said).await,
        };
        if changed {
            invalidate(core, RESOURCE, "tunnel").await;
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
