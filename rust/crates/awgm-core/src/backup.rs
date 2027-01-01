//! Резервная копия настроек (docs/rust/behavior/backup.md): архив, проверка и восстановление. Одна операция на всё
//! ядро — в слоте установщика; итог последнего восстановления живёт в памяти до следующего или перезапуска.

mod archive;
mod files;
mod modules;
mod reason;
mod slot;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};

use awgm_proto::backup::ARCHIVE_MAX;
use awgm_proto::error::ErrorBody as Reason;
use awgm_proto::manifest::L10n;
use awgm_proto::name::ModuleName;
use awgm_store::StoreHandle;
use serde::Serialize;

use crate::auth::access::detached;
use crate::bus::{Event, Resource};
use crate::data::{CoreBackup, CoreData};
use crate::http::App;
use crate::log;
use crate::module::Registry;
use crate::module::install::{Refused as Slot, Reserved};
use crate::module::unrestored::Unrestored;
use crate::ndms::write::escape;
use crate::sys::clock::unix_now;
use crate::sys::sync::lock;
use crate::tunnel::record::TunnelId;
use crate::tunnel::supervisor::{Named, Plan};
use archive::{Archive, ModulePart};
pub use modules::Largest;
use reason::ReasonCode;

/// Часть ядра: туннели и настройки.
const CORE: &str = "core";

#[derive(Clone)]
pub struct Backup(Arc<Inner>);

struct Inner {
    view: Mutex<View>,
    /// Корень путей из манифестов (`--sys-root`).
    root: PathBuf,
    unrestored: Unrestored,
    slot: slot::Slot,
}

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
    /// Компонента; `core` называет панель.
    #[serde(skip_serializing_if = "Option::is_none")]
    title: Option<L10n>,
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
    modules: Vec<Verdict>,
}

/// Компонент в копии: `restore` или `skip` с причиной.
#[derive(Serialize)]
struct Verdict {
    name: ModuleName,
    title: L10n,
    verdict: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<Reason>,
}

pub enum Refused {
    Slot(Slot),
    /// Архив не годен; текст готов.
    Invalid(String),
    /// Удалить пришлось бы не то, с чем согласился человек; нынешний список.
    Deletes(Vec<Named>),
    /// Самый большой файл данных, если компоненты есть.
    TooLarge(Option<Largest>),
    /// Компонент с внешними файлами не остановился; почему.
    Module(ModuleName, String),
}

impl Refused {
    fn closed() -> Refused {
        Refused::Slot(Slot::Closed)
    }
}

pub struct Exported {
    pub at: u64,
    pub bytes: Vec<u8>,
}

impl Backup {
    /// Под замком spool и до запуска модулей: убрать временные файлы прерванной записи и прочитать отметки о
    /// ней. `read` — каталог модулей прочитан.
    pub async fn start(store: StoreHandle<CoreData>, reg: Registry, root: PathBuf, read: bool) -> Backup {
        let (all, at) = (reg.manifests(), root.clone());
        if let Err(e) = tokio::task::spawn_blocking(move || all.iter().filter_map(|m| m.backup.as_ref()).for_each(|d| files::sweep(&at, d))).await {
            log::error(format_args!("уборка после восстановления: {e}"));
        }
        Backup::new(root, Unrestored::load(store, reg, read).await)
    }

    pub fn new(root: PathBuf, unrestored: Unrestored) -> Backup {
        Backup(Arc::new(Inner { view: Mutex::default(), root, unrestored, slot: Default::default() }))
    }

    pub fn unrestored(&self) -> &Unrestored {
        &self.0.unrestored
    }

    /// Слот операций, занятый компонентом.
    pub fn slot(&self) -> &slot::Slot {
        &self.0.slot
    }

    fn root(&self) -> &Path {
        &self.0.root
    }

    pub fn view(&self) -> View {
        self.lock().clone()
    }

    fn lock(&self) -> MutexGuard<'_, View> {
        lock(&self.0.view)
    }

    /// Тело — в своей задаче: обрыв клиента сборку не бросает на полпути.
    pub async fn export(&self, a: App) -> Result<Exported, Refused> {
        let run = Run::begin(&a, "export", "backup", Vec::new())?;
        detached(async move {
            let _run = run;
            let at = unix_now();
            let mut archive = Archive::new(at, a.tunnels.world().store.get().backup());
            let mods = modules::installed(&a.modules);
            let top = modules::collect(&a, &mut archive, mods).await?;
            // Ключи карт — строки, отказать сериализации нечем.
            let bytes = tokio::task::spawn_blocking(move || serde_json::to_vec(&archive)).await.expect("сборка архива не паникует").expect("архив сериализуется");
            if bytes.len() > ARCHIVE_MAX { Err(Refused::TooLarge(top)) } else { Ok(Exported { at, bytes }) }
        })
        .await
    }

    /// Проверка без изменений; слота не занимает.
    pub fn check(&self, a: &App, bytes: &[u8]) -> Result<Preview, Refused> {
        let (archive, Plan { deletes, restarts }) = open(a, bytes)?;
        let now = modules::installed(&a.modules);
        let of = |(name, part): (ModuleName, ModulePart)| {
            let reason = modules::verdict(&now, &name, &part).err();
            Verdict { name, title: part.title, verdict: if reason.is_some() { "skip" } else { "restore" }, reason }
        };
        let modules = archive.modules.into_iter().map(of).collect();
        Ok(Preview { exported_at: archive.exported_at, tunnels: archive.core.tunnels.len(), core_version: archive.core_version, deletes, restarts, modules })
    }

    /// Проверка и занятие слота — здесь, работа — в задаче; её итог — в `view`.
    pub fn restore(&self, a: App, bytes: &[u8], deletes: BTreeSet<TunnelId>) -> Result<(), Refused> {
        let (archive, plan) = open(&a, bytes)?;
        if plan.doomed() != deletes {
            return Err(Refused::Deletes(plan.deletes));
        }
        let part = |id: &str, title| Part { id: id.to_owned(), title, state: PartState::Pending, reason: None };
        let mut parts = vec![part(CORE, None)];
        parts.extend(archive.modules.iter().map(|(n, p)| part(n.as_str(), Some(p.title.clone()))));
        let run = Run::begin(&a, "restore", "restore", parts)?;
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

fn stopping() -> Reason {
    Reason::new(ReasonCode::Stopping, "ядро останавливается")
}

/// Туннели — первыми и без них — ничего: файлы компонентов ссылаются на туннели копии (B13).
async fn restore(run: Run, archive: Archive, deletes: BTreeSet<TunnelId>) {
    let Archive { exported_at, core, modules, .. } = archive;
    let holders = core.exclusive.clone();
    log::info("восстановление из копии начато");
    let done = run.stands(CORE) && restore_core(&run, core, deletes).await;
    for (name, part) in modules {
        let id = name.as_str();
        if !run.stands(id) {
            continue;
        }
        if !done {
            run.part(id, PartState::Skipped, Some(Reason::new(ReasonCode::TunnelsFailed, "туннели из копии не восстановлены")));
            continue;
        }
        run.part(id, PartState::Running, None);
        let (state, reason) = modules::restore(&run.a, &name, part, &holders).await;
        if let (PartState::Failed, Some(why)) = (state, &reason) {
            log::error(format_args!("восстановление из копии: модуль {name}: {}", escape(&why.message)));
        }
        run.part(id, state, reason);
    }
    run.finish(exported_at);
}

async fn restore_core(run: &Run, core: CoreBackup, deletes: BTreeSet<TunnelId>) -> bool {
    let a = &run.a;
    run.part(CORE, PartState::Running, None);
    let r = a.tunnels.restore(core, deletes).await;
    let done = r.is_ok();
    match r {
        Ok(()) => run.part(CORE, PartState::Restored, None),
        Err(why) => {
            log::error(format_args!("восстановление из копии: туннели и настройки: {}", escape(&why)));
            run.part(CORE, PartState::Failed, Some(Reason::new(ReasonCode::TunnelsFailed, why)));
        }
    }
    // И при отказе: часть туннелей уже могла уйти.
    a.access.reload_ttl();
    for r in [Resource::Tunnels, Resource::Settings, Resource::ModuleTunnels] {
        a.bus.publish(Event::Invalidated { resource: r.into(), reason: "restored".to_owned() });
    }
    done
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
        a.backup.lock().operation = Some(Operation { kind, parts });
        let run = Run { a: a.clone(), slot: Some(slot) };
        run.told("started");
        Ok(run)
    }

    fn part(&self, id: &str, state: PartState, reason: Option<Reason>) {
        if let Some(p) = self.a.backup.lock().operation.as_mut().and_then(|o| o.parts.iter_mut().find(|p| p.id == id)) {
            (p.state, p.reason) = (state, reason);
        }
        self.told("step");
    }

    /// Ядро не останавливается: часть можно начинать. Иначе она пропущена.
    fn stands(&self, id: &str) -> bool {
        let stop = self.slot.as_ref().is_some_and(Reserved::stopping);
        if stop {
            self.part(id, PartState::Skipped, Some(stopping()));
        }
        !stop
    }

    /// Итог — раньше конца операции: панель не увидит промежутка без обоих.
    fn finish(self, exported_at: u64) {
        let mut v = self.a.backup.lock();
        let parts = v.operation.take().map(|o| o.parts).unwrap_or_default();
        let named = |p: &Part| format!("{} — {}", p.id, p.reason.as_ref().map_or("восстановлено", |r| &r.message));
        log::info(format_args!("восстановление из копии закончено: {}", parts.iter().map(named).collect::<Vec<_>>().join(", ")));
        v.last = Some(Last { finished_at: unix_now(), exported_at, parts });
    }

    fn told(&self, reason: &str) {
        self.a.bus.publish(Event::Invalidated { resource: Resource::Backup.into(), reason: reason.to_owned() });
    }
}

impl Drop for Run {
    fn drop(&mut self) {
        self.a.backup.lock().operation = None;
        // Слот — раньше события: кто его увидел, может начать своё.
        self.slot = None;
        self.told("finished");
    }
}
