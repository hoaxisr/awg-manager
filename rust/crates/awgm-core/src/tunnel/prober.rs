//! Идущая проверка: проба в полёте и срок следующей (pingcheck B5). Ведут её задача туннеля ядра и проверка туннелей
//! модулей.

use std::sync::Arc;
use std::time::Duration;

use tokio::sync::mpsc;
use tokio::task::AbortHandle;
use tokio::time::Instant;

use super::probe::{Outcome, Probe, ProbeSpec};

/// Поколение пробы и её итог.
pub(super) type Probed = (u64, Outcome);

/// Снята — летящая проба брошена, её срока никто не ждёт.
pub(super) struct Prober {
    pub generation: u64,
    /// Проба в полёте — до разбора её итога.
    flying: Option<AbortHandle>,
    /// Начало следующей пробы.
    next: Instant,
}

impl Prober {
    /// Первая проба — сразу.
    pub fn new(generation: u64) -> Prober {
        Prober { generation, flying: None, next: Instant::now() }
    }

    /// Срок следующей; `None` — проба в полёте.
    pub fn due(&self) -> Option<Instant> {
        self.flying.is_none().then_some(self.next)
    }

    /// Итог пробы разбирается.
    pub fn landed(&mut self) {
        self.flying = None;
    }

    /// Следующая — через `every` секунд от этого мига.
    pub fn after(&mut self, every: u32) {
        self.next = Instant::now() + Duration::from_secs(every.into());
    }

    /// Внеочередная — сейчас; идущей хватит (pingcheck B20).
    pub fn hasten(&mut self) {
        if self.flying.is_none() {
            self.next = Instant::now();
        }
    }

    /// Проба сейчас, следующая — через `every` секунд от её начала. Итог уйдёт в `tx`, каким его сделает `of`.
    pub fn launch<T: Send + 'static>(&mut self, probe: &Arc<dyn Probe>, spec: ProbeSpec, every: u32, tx: &mpsc::Sender<T>, of: impl FnOnce(Probed) -> T + Send + 'static) {
        self.after(every);
        let (probe, tx, generation) = (probe.clone(), tx.clone(), self.generation);
        let run = async move {
            let o = probe.run(spec).await;
            // Приёмника нет — нет и того, кто проверяет.
            let _ = tx.send(of((generation, o))).await;
        };
        self.flying = Some(tokio::spawn(run).abort_handle());
    }
}

impl Drop for Prober {
    fn drop(&mut self) {
        if let Some(p) = &self.flying {
            p.abort();
        }
    }
}

/// Ждёт срока; `None` — не кончается.
pub(super) async fn at(due: Option<Instant>) {
    match due {
        Some(at) => tokio::time::sleep_until(at).await,
        None => std::future::pending().await,
    }
}
