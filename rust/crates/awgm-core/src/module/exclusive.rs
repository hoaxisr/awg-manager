//! Право на группу взаимоисключения (MODULES.md §2, «Взаимоисключение»): движок группы включает
//! только модуль, у которого оно есть. Держатель — в `core.json`, это и есть выбор движка:
//! остановка и падение модуля, перезапуск ядра и роутера права не снимают. Пока право у модуля,
//! ядро держит `flock` на чужих файлах-замках из его манифеста: служба вне AWGM рядом не
//! запустится, а уже работающая — причина отказа.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::fs::{File, OpenOptions};
use std::os::fd::AsRawFd;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use awgm_proto::exclusive::ExclusiveState;
use awgm_proto::manifest::{Exclusive as Decl, LockFile};
use awgm_proto::name::ModuleName;
use awgm_proto::whole::{Lost, whole};
use tokio::sync::Mutex;

use super::Registry;
use crate::bus::{Bus, Event, Resource};
use crate::data::CoreData;
use crate::log;
use crate::store::StoreHandle;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// В манифесте нет `exclusive`.
    Undeclared,
    /// Право у другого модуля.
    Held(ModuleName),
    /// Чужой замок занят: `title` из манифеста.
    Busy(String),
    Internal(String),
}

impl From<Lost> for Refusal {
    fn from(lost: Lost) -> Refusal {
        Refusal::Internal(lost.to_string())
    }
}

#[derive(Clone)]
pub struct Exclusive(Arc<Inner>);

struct Inner {
    store: StoreHandle<CoreData>,
    bus: Bus,
    /// `--sys-root`.
    root: PathBuf,
    reg: Registry,
    /// По группе; под замком — и запись `core.json`: права выдаются по одному.
    st: Mutex<HashMap<String, Locks>>,
}

/// Замки держателя группы.
enum Locks {
    /// С путём файла: у новой версии модуля набор может быть другим.
    Taken(Vec<(PathBuf, Flock)>),
    /// Не взят ни один: чужой замок занят или не открылся.
    Failed(Refusal),
}

impl Exclusive {
    pub fn new(store: StoreHandle<CoreData>, bus: Bus, root: PathBuf, reg: Registry) -> Exclusive {
        Exclusive(Arc::new(Inner { store, bus, root, reg, st: Mutex::default() }))
    }

    /// Замки держателей — до запуска модулей: служба, стартующая с роутером, не успеет раньше.
    /// Манифест держателя не прочитан: его замков ядро не знает; право остаётся у него.
    pub async fn start(&self) {
        let mut st = self.0.st.lock().await;
        for (group, name) in &self.0.store.get().exclusive {
            let r = match self.0.reg.manifest(name.as_str()) {
                None => Err("манифест не прочитан, замки не взяты".to_owned()),
                Some(m) => match m.exclusive.as_ref().filter(|d| d.group == *group) {
                    Some(d) => self.0.confirm(d, &mut st).map_err(|e| e.text()),
                    None => Ok(()),
                },
            };
            if let Err(e) = r {
                log::warn(format_args!("модуль {name}: группа {group}: {e}"));
            }
        }
    }

    /// Состояние группы для модуля. У держателя — ещё и замки: не взяты — отказ.
    pub async fn get(&self, name: &ModuleName) -> Result<ExclusiveState, Refusal> {
        let d = self.0.decl(name)?;
        let mut st = self.0.st.lock().await;
        let holder = self.0.holder(&d.group);
        if holder.as_ref() == Some(name) {
            self.0.confirm(&d, &mut st)?;
        }
        Ok(ExclusiveState { group: d.group, holder, lock: None, error: None })
    }

    /// Взять право; своё — успех.
    pub async fn take(&self, name: &ModuleName) -> Result<(), Refusal> {
        self.detached(name, |i, name| async move { i.take(name).await }).await
    }

    /// Вернуть право; не своё — успех.
    pub async fn free(&self, name: &ModuleName) -> Result<(), Refusal> {
        if self.0.reg.manifest(name.as_str()).is_some_and(|m| m.exclusive.is_none()) {
            return Err(Refusal::Undeclared);
        }
        self.forget(name).await
    }

    /// Стереть право модуля во всех группах и отпустить их замки (R018); манифест не нужен.
    pub async fn forget(&self, name: &ModuleName) -> Result<(), Refusal> {
        self.detached(name, |i, name| async move { i.forget(name).await }).await
    }

    /// У модуля есть право и на другую группу, кроме `group`.
    pub fn holds_other(&self, name: &ModuleName, group: Option<&str>) -> bool {
        self.0.store.get().exclusive.iter().any(|(g, h)| h == name && Some(g.as_str()) != group)
    }

    fn holders(&self) -> BTreeSet<ModuleName> {
        self.0.store.get().exclusive.values().cloned().collect()
    }

    /// `forget` каждому держателю (`cleanup`: модулей больше нет). Возврат — отказы.
    pub async fn forget_all(&self) -> Vec<(ModuleName, Refusal)> {
        let mut out = Vec::new();
        for name in self.holders() {
            if let Err(e) = self.forget(&name).await {
                out.push((name, e));
            }
        }
        out
    }

    /// `forget` каждому держателю, которого нет в реестре: файлов модуля нет, вернуть право
    /// некому. Только под замком spool: до него `core.json` может вести другое ядро. Возврат —
    /// чьё право снято.
    pub async fn forget_absent(&self) -> Vec<ModuleName> {
        let mut out = Vec::new();
        for name in self.holders().into_iter().filter(|n| self.0.reg.slot(n.as_str()).is_none()) {
            match self.forget(&name).await {
                Ok(()) => {
                    log::warn(format_args!("модуль {name} не установлен: его право на группу снято"));
                    out.push(name);
                }
                Err(e) => log::warn(format_args!("модуль {name} не установлен, право на группу не снято: {}", e.text())),
            }
        }
        out
    }

    /// В своей задаче: обрыв соединения не разрывает замки и запись держателя.
    async fn detached<F>(&self, name: &ModuleName, f: impl FnOnce(Arc<Inner>, ModuleName) -> F) -> Result<(), Refusal>
    where
        F: Future<Output = Result<(), Refusal>> + Send + 'static,
    {
        whole(f(self.0.clone(), name.clone())).await
    }

    /// Для списка модулей; `None` — модуль группы не объявлял.
    pub async fn view(&self, name: &ModuleName) -> Option<ExclusiveState> {
        let d = self.0.decl(name).ok()?;
        let st = self.0.st.lock().await;
        let (lock, error) = match st.get(&d.group) {
            Some(Locks::Failed(Refusal::Busy(t))) => (Some(t.clone()), None),
            Some(Locks::Failed(e)) => (None, Some(e.text())),
            _ => (None, None),
        };
        Some(ExclusiveState { holder: self.0.holder(&d.group), group: d.group, lock, error })
    }
}

impl Refusal {
    pub fn text(&self) -> String {
        match self {
            Refusal::Undeclared => "в манифесте модуля нет exclusive".to_owned(),
            Refusal::Held(m) => format!("включён модуль {m}"),
            Refusal::Busy(t) => format!("{t} работает отдельно от AWG Manager"),
            Refusal::Internal(e) => e.clone(),
        }
    }
}

impl Inner {
    fn decl(&self, name: &ModuleName) -> Result<Decl, Refusal> {
        self.reg.manifest(name.as_str()).and_then(|m| m.exclusive.clone()).ok_or(Refusal::Undeclared)
    }

    /// Держатель — запись `core.json`; манифеста нет (файлы повреждены) — право всё равно его
    /// (П5). Исключение — модуль, чей манифест читается и этой группы не называет: её движка у
    /// него больше нет.
    fn holder(&self, group: &str) -> Option<ModuleName> {
        let h = self.store.get().exclusive.get(group).cloned()?;
        let left = self.reg.manifest(h.as_str()).is_some_and(|m| m.exclusive.as_ref().is_none_or(|d| d.group != group));
        (!left).then_some(h)
    }

    fn changed(&self) {
        self.bus.publish(Event::Invalidated { resource: Resource::Modules.into(), reason: "exclusive".to_owned() });
    }

    /// Замки держателя — ровно те, что в `d`: взятые остаются, недостающие берутся, лишние
    /// отпускаются. Держатель сверен под тем же `st`: иначе запоздавший запрос взял бы замки
    /// после `free`.
    fn confirm(&self, d: &Decl, st: &mut HashMap<String, Locks>) -> Result<(), Refusal> {
        let (was, had) = match st.remove(&d.group) {
            Some(Locks::Taken(had)) => (None, had),
            Some(Locks::Failed(e)) => (Some(e), Vec::new()),
            None => (None, Vec::new()),
        };
        let r = lock_all(&self.root, &d.locks, had);
        let now = r.as_ref().err().cloned();
        st.insert(d.group.clone(), match r {
            Ok(files) => Locks::Taken(files),
            Err(e) => Locks::Failed(e),
        });
        if was != now {
            self.changed();
        }
        now.map_or(Ok(()), Err)
    }

    async fn take(&self, name: ModuleName) -> Result<(), Refusal> {
        let d = self.decl(&name)?;
        let mut st = self.st.lock().await;
        match self.holder(&d.group) {
            Some(h) if h == name => return self.confirm(&d, &mut st),
            Some(h) => return Err(Refusal::Held(h)),
            None => {}
        }
        let files = lock_all(&self.root, &d.locks, Vec::new())?;
        let group = d.group.clone();
        self.write(move |x| drop(x.insert(group, name))).await?;
        st.insert(d.group, Locks::Taken(files));
        self.changed();
        Ok(())
    }

    async fn forget(&self, name: ModuleName) -> Result<(), Refusal> {
        let mut st = self.st.lock().await;
        let held: Vec<String> = self.store.get().exclusive.iter().filter(|(_, h)| **h == name).map(|(g, _)| g.clone()).collect();
        if held.is_empty() {
            return Ok(());
        }
        // Сначала запись: не вышла — право и замки прежние.
        self.write(move |x| x.retain(|_, h| *h != name)).await?;
        st.retain(|g, _| !held.contains(g));
        self.changed();
        Ok(())
    }

    async fn write(&self, f: impl FnOnce(&mut BTreeMap<String, ModuleName>) + Send + 'static) -> Result<(), Refusal> {
        let r = self.store.update(move |c| {
            f(&mut c.exclusive);
            Ok::<(), std::convert::Infallible>(())
        });
        r.await.map(drop).map_err(|e| Refusal::Internal(format!("core.json: {e}")))
    }
}

/// `flock` на открытом файле. Снимается явно: копия дескриптора в чужом `fork` до `exec`
/// продержала бы его после закрытия.
pub(crate) struct Flock(File);

impl Drop for Flock {
    fn drop(&mut self) {
        // SAFETY: дескриптор открыт (`self.0`), указателей нет.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Все замки или ни одного. Уже взятые — в `had`: открытый заново файл отказал бы на своём же
/// `flock`. Оставшиеся в `had` отпускаются после того, как взяты недостающие.
fn lock_all(root: &Path, locks: &[LockFile], mut had: Vec<(PathBuf, Flock)>) -> Result<Vec<(PathBuf, Flock)>, Refusal> {
    let one = |l: &LockFile| {
        let p = crate::under(root, &l.path);
        match had.iter().position(|(q, _)| *q == p) {
            Some(i) => Ok(had.swap_remove(i)),
            None => lock(&p, &l.title).map(|f| (p, f)),
        }
    };
    locks.iter().map(one).collect()
}

/// Служба ещё не запускалась — каталог и файл создаём мы: замок нужен и до её старта.
pub(crate) fn lock(path: &Path, title: &str) -> Result<Flock, Refusal> {
    let err = |e: std::io::Error| Refusal::Internal(format!("{}: {e}", path.display()));
    loop {
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir).map_err(err)?;
        }
        let f = OpenOptions::new().read(true).write(true).create(true).truncate(false).mode(0o600).custom_flags(libc::O_NOFOLLOW).open(path);
        let f = f.map_err(err)?;
        // SAFETY: дескриптор открыт (`f`), указателей нет.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            let e = std::io::Error::last_os_error();
            return Err(if e.kind() == std::io::ErrorKind::WouldBlock { Refusal::Busy(title.to_owned()) } else { err(e) });
        }
        let l = Flock(f);
        // Прежний держатель мог удалить файл между открытием и замком (`fircd --purge`): замок на
        // удалённом файле никого не остановит.
        let ino = l.0.metadata().map_err(err)?.ino();
        if std::fs::symlink_metadata(path).is_ok_and(|m| m.ino() == ino) {
            return Ok(l);
        }
    }
}

#[cfg(test)]
pub(crate) mod tests;
