//! Одна операция на модуль (BEHAVIOR.md B6, B7, B9): слот ядра, ход и итог в памяти.

use std::sync::{Arc, Mutex, MutexGuard};

use awgm_proto::backup::BackupKind;
use awgm_proto::clock::unix_now;
use awgm_proto::core::Core;
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::fail::Fail;
use awgm_proto::invalidate::invalidate;
use awgm_proto::log;
use awgm_proto::name::ModuleName;

use crate::STATE;
use crate::view::{Kind, Last, Operation, Part, PartState, View};

#[derive(Clone)]
pub struct Keeper(Arc<Inner>);

struct Inner {
    core: Core,
    /// Версия ядра: у компонента своя.
    core_version: String,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// Слот занят или о нём просят: второй запрос до ядра не доходит, иначе его отказ отдал бы слот первого.
    busy: bool,
    /// Просьба отдать слот не удалась: он, может быть, ещё наш.
    owed: bool,
    view: View,
}

/// Идущая операция: слот у нас. Не кончить её [`Run::end`] можно только вместе с процессом — тогда слот отдаёт ядро.
pub struct Run {
    keeper: Keeper,
    /// Установленные компоненты.
    pub modules: Vec<ModuleName>,
}

impl Keeper {
    pub fn new(core: Core, core_version: String) -> Keeper {
        Keeper(Arc::new(Inner { core, core_version, state: Mutex::default() }))
    }

    pub fn core(&self) -> &Core {
        &self.0.core
    }

    pub fn view(&self) -> View {
        self.lock().view.clone()
    }

    fn lock(&self) -> MutexGuard<'_, State> {
        self.0.state.lock().expect("под замком не паникуют")
    }

    /// Занять слот. Звать в своей задаче (`whole`): брошенное посреди ожидания оставило бы его занятым.
    pub async fn begin(&self, kind: Kind, parts: Vec<Part>) -> Result<Run, Fail> {
        if std::mem::replace(&mut self.lock().busy, true) {
            return Err(Fail::common(Code::Conflict, "идёт другая операция"));
        }
        let owed = self.lock().owed;
        if owed {
            self.release().await;
        }
        let asked = match kind {
            Kind::Export => BackupKind::Backup,
            Kind::Restore => BackupKind::Restore,
        };
        match self.core().backup_hold(asked).await {
            Ok(modules) => {
                self.lock().view.operation = Some(Operation { kind, parts });
                self.told("started").await;
                Ok(Run { keeper: self.clone(), modules })
            }
            Err(e) => {
                // Ответ мог не дойти, а слот — остаться нашим с прошлого раза; чужого ядро не отдаст.
                self.release().await;
                self.lock().busy = false;
                Err(e.into())
            }
        }
    }

    async fn release(&self) {
        let done = self.core().backup_release().await;
        self.lock().owed = done.is_err();
        if let Err(e) = done {
            log::warn(format_args!("слот операций не отдан: {e}"));
        }
    }

    async fn told(&self, reason: &str) {
        invalidate(self.core(), STATE, reason).await;
    }
}

impl Run {
    pub fn core(&self) -> &Core {
        self.keeper.core()
    }

    pub fn core_version(&self) -> &str {
        &self.keeper.0.core_version
    }

    pub async fn part(&self, id: &str, state: PartState, reason: Option<ErrorBody>) {
        if let Some(p) = self.keeper.lock().view.operation.as_mut().and_then(|o| o.parts.iter_mut().find(|p| p.id == id)) {
            (p.state, p.reason) = (state, reason);
        }
        self.keeper.told("step").await;
    }

    /// Итог одной строкой. Словами ядра причину называет его журнал.
    pub fn summary(&self) -> String {
        let s = self.keeper.lock();
        let parts = s.view.operation.iter().flat_map(|o| &o.parts);
        let said = |p: &Part| match &p.reason {
            Some(why) => format!("{} — {} ({})", p.id, p.state.said(), why.code),
            None => format!("{} — {}", p.id, p.state.said()),
        };
        parts.map(said).collect::<Vec<_>>().join(", ")
    }

    /// Отдать слот; `restored` — время восстановленной копии, у создания копии итога нет. Слот — раньше события: кто его
    /// увидел, может начать своё. Итог и конец операции — разом: страница не увидит промежутка без обоих.
    pub async fn end(self, restored: Option<u64>) {
        self.keeper.release().await;
        {
            let mut s = self.keeper.lock();
            s.busy = false;
            let parts = s.view.operation.take().map(|o| o.parts).unwrap_or_default();
            if let Some(exported_at) = restored {
                s.view.last = Some(Last { finished_at: unix_now(), exported_at, parts });
            }
        }
        self.keeper.told("finished").await;
    }
}
