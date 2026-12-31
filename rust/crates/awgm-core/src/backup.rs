//! Резервная копия настроек (docs/rust/behavior/backup.md): архив, проверка и восстановление. Одна операция на всё
//! ядро — в слоте установщика; итог последнего восстановления живёт в памяти до следующего или перезапуска.

mod archive;
mod modules;
mod reason;

use std::collections::BTreeSet;
use std::sync::{Arc, Mutex};

use awgm_proto::error::ErrorBody as Reason;
use serde::Serialize;

use crate::auth::access::detached;
use crate::bus::{Event, Resource};
use crate::http::App;
use crate::log;
use crate::module::install::{Refused as Slot, Reserved};
use crate::ndms::write::escape;
use crate::sys::clock::unix_now;
use crate::sys::sync::lock;
use crate::tunnel::record::TunnelId;
use crate::tunnel::supervisor::{Named, Plan};
use archive::Archive;
pub use archive::ARCHIVE_MAX;
pub use modules::Largest;
use reason::ReasonCode;

/// Часть ядра: туннели и настройки.
const CORE: &str = "core";

#[derive(Clone, Default)]
pub struct Backup(Arc<Mutex<View>>);

/// `GET /api/backup`.
#[derive(Clone, Default, Serialize)]
pub struct View {
    operation: Option<Operation>,
    last: Option<Last>,
}

#[derive(Clone, Serialize)]
struct Operation {
    kind: &'static str,
    parts: Vec<Part>,
}

#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
struct Last {
    finished_at: u64,
    exported_at: u64,
    parts: Vec<Part>,
}

/// Часть копии: `core` или имя компонента.
#[derive(Clone, Serialize)]
struct Part {
    id: String,
    state: PartState,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<Reason>,
}

#[derive(Clone, Copy, PartialEq, Serialize)]
#[serde(rename_all = "snake_case")]
enum PartState {
    Pending,
    Running,
    Restored,
    Skipped,
    Failed,
}

/// Что сделает восстановление (B12).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Preview {
    exported_at: u64,
    core_version: String,
    tunnels: usize,
    deletes: Vec<Named>,
    restarts: Vec<Named>,
    /// Компонентов ядро ещё не восстанавливает.
    modules: [(); 0],
}

pub enum Refused {
    Slot(Slot),
    /// Архив не годен; текст готов.
    Invalid(String),
    /// Удалить пришлось бы не то, с чем согласился человек; нынешний список.
    Deletes(Vec<Named>),
    /// Самый большой файл данных, если компоненты есть.
    TooLarge(Option<Largest>),
}

pub struct Exported {
    pub at: u64,
    pub bytes: Vec<u8>,
}

impl Backup {
    pub fn view(&self) -> View {
        lock(&self.0).clone()
    }

    /// Тело — в своей задаче: обрыв клиента сборку не бросает на полпути.
    pub async fn export(&self, a: App) -> Result<Exported, Refused> {
        let run = Run::begin(&a, "export", "backup", Vec::new())?;
        detached(async move {
            let _run = run;
            let at = unix_now();
            let mut archive = Archive::new(at, a.tunnels.world().store.get().backup());
            let mods = modules::installed(&a.modules);
            let build = move || {
                let top = modules::collect(&mut archive, mods).map_err(|l| Refused::TooLarge(Some(l)))?;
                // Ключи карт — строки, отказать сериализации нечем.
                let bytes = serde_json::to_vec(&archive).expect("архив сериализуется");
                if bytes.len() > ARCHIVE_MAX { Err(Refused::TooLarge(top)) } else { Ok(Exported { at, bytes }) }
            };
            tokio::task::spawn_blocking(build).await.expect("сборка архива не паникует")
        })
        .await
    }

    /// Проверка без изменений; слота не занимает.
    pub fn check(&self, a: &App, bytes: &[u8]) -> Result<Preview, Refused> {
        let (archive, Plan { deletes, restarts }) = open(a, bytes)?;
        Ok(Preview { exported_at: archive.exported_at, tunnels: archive.core.tunnels.len(), core_version: archive.core_version, deletes, restarts, modules: [] })
    }

    /// Проверка и занятие слота — здесь, работа — в задаче; её итог — в `view`.
    pub fn restore(&self, a: App, bytes: &[u8], deletes: BTreeSet<TunnelId>) -> Result<(), Refused> {
        let (archive, plan) = open(&a, bytes)?;
        if plan.doomed() != deletes {
            return Err(Refused::Deletes(plan.deletes));
        }
        let core = Part { id: CORE.to_owned(), state: PartState::Pending, reason: None };
        let run = Run::begin(&a, "restore", "restore", vec![core])?;
        tokio::spawn(restore(run, archive, deletes));
        Ok(())
    }
}

/// Прочитать архив и примерить его к нынешним настройкам. Здесь же решается, какие туннели из него берутся: все,
/// и созданные компонентом, которого на роутере нет (решение В3).
fn open(a: &App, bytes: &[u8]) -> Result<(Archive, Plan), Refused> {
    let archive = archive::parse(bytes).map_err(Refused::Invalid)?;
    let plan = a.tunnels.restore_plan(&archive.core).map_err(|e| Refused::Invalid(e.to_string()))?;
    Ok((archive, plan))
}

async fn restore(run: Run, archive: Archive, deletes: BTreeSet<TunnelId>) {
    let Archive { exported_at, core, .. } = archive;
    log::info("восстановление из копии начато");
    let a = &run.a;
    if run.slot.as_ref().is_some_and(Reserved::stopping) {
        run.part(CORE, PartState::Skipped, Some(Reason::new(ReasonCode::Stopping, "ядро останавливается")));
    } else {
        run.part(CORE, PartState::Running, None);
        match a.tunnels.restore(core, deletes).await {
            Ok(()) => run.part(CORE, PartState::Restored, None),
            Err(why) => {
                log::error(format_args!("восстановление из копии: туннели и настройки: {}", escape(&why)));
                run.part(CORE, PartState::Failed, Some(Reason::new(ReasonCode::TunnelsFailed, why)));
            }
        }
        // И при отказе: часть туннелей уже могла уйти.
        a.access.reload_ttl();
        for r in [Resource::Tunnels, Resource::Settings] {
            a.bus.publish(Event::Invalidated { resource: r.into(), reason: "restored".to_owned() });
        }
    }
    run.finish(exported_at);
}

/// Идущая операция. `Drop` освобождает слот и при панике задачи.
struct Run {
    a: App,
    /// `None` — только в `Drop`.
    slot: Option<Reserved>,
}

impl Run {
    /// `kind` — вид операции в `view`, `slot` — в каталоге компонентов.
    fn begin(a: &App, kind: &'static str, slot: &'static str, parts: Vec<Part>) -> Result<Run, Refused> {
        let slot = a.installer.reserve(slot).map_err(Refused::Slot)?;
        lock(&a.backup.0).operation = Some(Operation { kind, parts });
        let run = Run { a: a.clone(), slot: Some(slot) };
        run.told("started");
        Ok(run)
    }

    fn part(&self, id: &str, state: PartState, reason: Option<Reason>) {
        if let Some(p) = lock(&self.a.backup.0).operation.as_mut().and_then(|o| o.parts.iter_mut().find(|p| p.id == id)) {
            (p.state, p.reason) = (state, reason);
        }
        self.told("step");
    }

    /// Итог — раньше конца операции: панель не увидит промежутка без обоих.
    fn finish(self, exported_at: u64) {
        let mut v = lock(&self.a.backup.0);
        let parts = v.operation.take().map(|o| o.parts).unwrap_or_default();
        let named = |p: &Part| format!("{} — {}", p.id, p.reason.as_ref().map_or("восстановлено", |r| &r.code));
        log::info(format_args!("восстановление из копии закончено: {}", parts.iter().map(named).collect::<Vec<_>>().join(", ")));
        v.last = Some(Last { finished_at: unix_now(), exported_at, parts });
    }

    fn told(&self, reason: &str) {
        self.a.bus.publish(Event::Invalidated { resource: Resource::Backup.into(), reason: reason.to_owned() });
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        lock(&self.a.backup.0).operation = None;
        // Слот — раньше события: кто его увидел, может начать своё.
        self.slot = None;
        self.told("finished");
    }
}
