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
        tokio::spawn(f(self.0.clone(), name.clone())).await.unwrap_or_else(|e| Err(Refusal::Internal(e.to_string())))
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
struct Flock(File);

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
fn lock(path: &Path, title: &str) -> Result<Flock, Refusal> {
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
pub(crate) mod tests {
    use super::*;
    use crate::bus::SubKind;
    use crate::module::{Broken, Found, Installed, Source};
    use crate::data::CORE_SCHEMA;
    use crate::testutil::TmpDir;
    use serde_json::json;

    pub(crate) const LOCK: &str = "/tmp/firc/fircd.lock";

    /// Модуль группы `routing`; `locks` — с замком `LOCK` службы «FIRC».
    pub(crate) fn member(name: &str, locks: bool) -> Installed {
        let mut m = crate::grant::manifest(&[]);
        m.name = name.parse().unwrap();
        let locks = if locks { vec![LockFile { path: LOCK.into(), title: "FIRC".into() }] } else { vec![] };
        m.exclusive = Some(Decl { group: "routing".into(), locks });
        Installed { manifest: Arc::new(m), dir: PathBuf::new(), source: Source::Disk, bare: false }
    }

    /// Служба вне AWGM: берёт замок, как `fircd`; `None` — занят. `Flock` — ради явного снятия:
    /// копия дескриптора в `fork` параллельного теста продержала бы замок.
    pub(crate) fn service(root: &Path) -> Option<impl Drop + use<>> {
        service_at(root, LOCK)
    }

    pub(crate) fn service_at(root: &Path, path: &str) -> Option<impl Drop + use<>> {
        let p = crate::under(root, path);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        let f = OpenOptions::new().write(true).create(true).truncate(false).open(p).unwrap();
        // SAFETY: дескриптор открыт (`f`), указателей нет.
        (unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0).then(|| Flock(f))
    }

    fn name(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    /// Новое ядро на том же каталоге данных.
    fn core(d: &Path, mods: &[Installed]) -> (Exclusive, Bus) {
        core_on(d, Registry::of(mods.to_vec()))
    }

    fn core_on(d: &Path, reg: Registry) -> (Exclusive, Bus) {
        let store = crate::store::load::<CoreData>(d.join("core.json"), CORE_SCHEMA, |m| log::warn(m)).unwrap();
        let bus = Bus::new("t".into());
        (Exclusive::new(store, bus.clone(), d.to_owned(), reg), bus)
    }

    fn both() -> [Installed; 2] {
        [member("firc", false), member("shoes", true)]
    }

    fn state(holder: Option<&str>, lock: Option<&str>) -> ExclusiveState {
        ExclusiveState { group: "routing".into(), holder: holder.map(name), lock: lock.map(str::to_owned), error: None }
    }

    type Asked = tokio::task::JoinHandle<Result<(), Refusal>>;

    /// `f` в своей задаче дошла до записи `core.json` и стоит: запись ждёт, пока жив отправитель.
    async fn writing(x: &Exclusive, f: impl Future<Output = Result<(), Refusal>> + Send + 'static) -> (Asked, std::sync::mpsc::Sender<()>) {
        let (gate, rx) = std::sync::mpsc::channel::<()>();
        let store = x.0.store.clone();
        tokio::spawn(async move {
            let _ = store
                .update(move |_| {
                    let _ = rx.recv();
                    Ok::<(), ()>(())
                })
                .await;
        });
        tokio::task::yield_now().await;
        let t = tokio::spawn(f);
        while x.0.st.try_lock().is_ok() {
            tokio::task::yield_now().await;
        }
        (t, gate)
    }

    // Запрос держателя, пока его же `free` пишет: право возвращено — замков нет. Мутация:
    // держатель прочитан до `st` → замок без держателя, `fircd` не запустится, красный.
    #[tokio::test]
    async fn exclusive_get_during_free_leaves_no_lock() {
        let d = TmpDir::new("excl");
        let (x, _) = core(&d, &both());
        let shoes = name("shoes");
        x.take(&shoes).await.unwrap();
        let (y, n) = (x.clone(), shoes.clone());
        let (t, gate) = writing(&x, async move { y.free(&n).await }).await;
        let (got, ()) = tokio::join!(x.get(&shoes), async { drop(gate) });
        assert_eq!(got, Ok(state(None, None)));
        t.await.unwrap().unwrap();
        assert!(service(&d).is_some());
        // То же со взятием: право и замок — вместе.
        x.take(&shoes).await.unwrap();
        let (y, n) = (x.clone(), shoes.clone());
        let (t, gate) = writing(&x, async move { y.free(&n).await }).await;
        let (got, ()) = tokio::join!(x.take(&shoes), async { drop(gate) });
        got.unwrap();
        t.await.unwrap().unwrap();
        assert_eq!(x.view(&shoes).await, Some(state(Some("shoes"), None)));
        assert!(service(&d).is_none());
    }

    // Две заявки сразу — право у одного. Мутация: отпустить `st` на время записи → оба `Ok`,
    // красный.
    #[tokio::test]
    async fn exclusive_two_takes_one_wins() {
        let d = TmpDir::new("excl");
        let (x, _) = core(&d, &[member("aa", false), member("bb", false)]);
        let (aa, bb) = (name("aa"), name("bb"));
        let (a, b) = tokio::join!(x.take(&aa), x.take(&bb));
        assert_eq!((a, b), (Ok(()), Err(Refusal::Held(aa))));
    }

    // Соединение оборвалось, пока идёт запись: право и замок всё равно вместе. Мутация:
    // `detached` без своей задачи → держатель записан, замок отпущен — красный.
    #[tokio::test]
    async fn exclusive_take_survives_disconnect() {
        let d = TmpDir::new("excl");
        let (x, _) = core(&d, &both());
        let shoes = name("shoes");
        let (y, n) = (x.clone(), shoes.clone());
        let (t, gate) = writing(&x, async move { y.take(&n).await }).await;
        t.abort();
        assert!(t.await.unwrap_err().is_cancelled());
        drop(gate);
        assert_eq!(x.view(&shoes).await, Some(state(Some("shoes"), None)));
        assert!(service(&d).is_none());
    }

    // Панель узнаёт о каждой смене держателя и только о ней. Мутации: без `changed` в `take`
    // или `free`; `changed` на каждый `confirm` или повторный отказ → другое число событий, красный.
    #[tokio::test]
    async fn exclusive_events_per_change() {
        let d = TmpDir::new("excl");
        let (x, bus) = core(&d, &both());
        let mut tap = bus.tap();
        let _panel = bus.subscribe(SubKind::Panel);
        let mut events = || {
            let mut n = 0;
            while let Ok(e) = tap.try_recv() {
                n += usize::from(matches!(&*e, Event::Invalidated { resource, .. } if *resource == Resource::Modules.into()));
            }
            n
        };
        let shoes = name("shoes");
        x.take(&shoes).await.unwrap();
        assert_eq!(events(), 1);
        x.take(&shoes).await.unwrap();
        x.get(&shoes).await.unwrap();
        x.free(&name("firc")).await.unwrap();
        assert_eq!(events(), 0);
        x.free(&shoes).await.unwrap();
        assert_eq!(events(), 1);
        // Служба занимает замок держателя: одно событие, пока причина та же.
        x.take(&shoes).await.unwrap();
        x.0.st.lock().await.clear();
        let _s = service(&d).unwrap();
        events();
        x.get(&shoes).await.unwrap_err();
        x.get(&shoes).await.unwrap_err();
        assert_eq!(events(), 1);
    }

    // Замок не открывается: права на движок нет, причина — в списке; исправили — следующий
    // запрос берёт замок. Мутация: `Failed` → `Taken` при ошибке, кроме `Busy` → `Ok`, красный.
    #[tokio::test]
    async fn exclusive_lock_error_is_shown() {
        let d = TmpDir::new("excl");
        core(&d, &both()).0.take(&name("shoes")).await.unwrap();
        std::fs::remove_dir_all(d.join("tmp")).unwrap();
        std::fs::write(d.join("tmp"), "").unwrap();
        let (x, _) = core(&d, &both());
        x.start().await;
        let shoes = name("shoes");
        assert!(matches!(x.get(&shoes).await, Err(Refusal::Internal(_))));
        let v = x.view(&shoes).await.unwrap();
        assert!(v.error.unwrap().contains("fircd.lock") && v.lock.is_none());
        std::fs::remove_file(d.join("tmp")).unwrap();
        x.get(&shoes).await.unwrap();
        assert_eq!(x.view(&shoes).await, Some(state(Some("shoes"), None)));
        assert!(service(&d).is_none());
    }

    // Мутации: брать только первый замок → `Ok`; не отпустить первый при отказе второго →
    // служба не стартует — красный.
    #[tokio::test]
    async fn exclusive_takes_every_lock() {
        let d = TmpDir::new("excl");
        let mut m = member("shoes", true);
        let mut man = (*m.manifest).clone();
        man.exclusive.as_mut().unwrap().locks.push(LockFile { path: "/tmp/two.lock".into(), title: "TWO".into() });
        m.manifest = Arc::new(man);
        let (x, _) = core(&d, &[m]);
        std::fs::create_dir(d.join("tmp")).unwrap();
        let two = lock(&d.join("tmp/two.lock"), "").unwrap();
        assert_eq!(x.take(&name("shoes")).await, Err(Refusal::Busy("TWO".into())));
        assert!(service(&d).is_some());
        drop(two);
        x.take(&name("shoes")).await.unwrap();
        assert!(lock(&d.join("tmp/two.lock"), "").is_err());
    }

    // Модуль сменил группу в манифесте: прежнюю он не держит. Мутация: `holder` без сверки
    // группы → `Held`, красный.
    #[tokio::test]
    async fn exclusive_holder_left_group() {
        let d = TmpDir::new("excl");
        core(&d, &both()).0.take(&name("shoes")).await.unwrap();
        let mut m = member("shoes", true);
        let mut man = (*m.manifest).clone();
        man.exclusive.as_mut().unwrap().group = "other".into();
        m.manifest = Arc::new(man);
        core(&d, &[m, member("firc", false)]).0.take(&name("firc")).await.unwrap();
    }

    // Каталог в `/tmp`: по чужой символической ссылке root файл не создаёт. Мутация: без
    // `O_NOFOLLOW` → цель создана, красный.
    #[test]
    fn exclusive_lock_does_not_follow_symlink() {
        let d = TmpDir::new("excl");
        std::os::unix::fs::symlink(d.join("target"), d.join("x.lock")).unwrap();
        assert!(matches!(lock(&d.join("x.lock"), "X"), Err(Refusal::Internal(_))));
        assert!(!d.join("target").exists());
    }

    // Мутации: не проверять держателя → второй получает право; `free` чужого снимает право;
    // `free` не отпускает замок → служба не стартует; держатель только в памяти → после
    // перезапуска право свободно — красный.
    #[tokio::test]
    async fn exclusive_one_holder_survives_restart() {
        let d = TmpDir::new("excl");
        let (firc, shoes) = (name("firc"), name("shoes"));
        let (x, _) = core(&d, &both());
        assert_eq!(x.get(&firc).await, Ok(state(None, None)));
        x.take(&shoes).await.unwrap();
        x.take(&shoes).await.unwrap();
        assert_eq!(x.take(&firc).await, Err(Refusal::Held(shoes.clone())));
        x.free(&firc).await.unwrap();
        assert!(service(&d).is_none());
        drop(x);
        let (x, _) = core(&d, &both());
        x.start().await;
        assert!(service(&d).is_none(), "замок не взят на старте");
        assert_eq!(x.get(&firc).await, Ok(state(Some("shoes"), None)));
        x.free(&shoes).await.unwrap();
        assert!(service(&d).is_some());
        x.take(&firc).await.unwrap();
        assert!(service(&d).is_some(), "firc чужих замков не объявлял");
        assert_eq!(x.take(&shoes).await, Err(Refusal::Held(firc)));
    }

    // Мутации: не проверять замок при выдаче → `Ok`; записать держателя до замков → право у
    // `shoes` при отказе — красный.
    #[tokio::test]
    async fn exclusive_running_service_refuses() {
        let d = TmpDir::new("excl");
        let (x, _) = core(&d, &both());
        let s = service(&d).unwrap();
        assert_eq!(x.take(&name("shoes")).await, Err(Refusal::Busy("FIRC".into())));
        assert_eq!(x.view(&name("shoes")).await, Some(state(None, None)));
        // Группа свободна: модуль без чужих замков право берёт.
        x.take(&name("firc")).await.unwrap();
        x.free(&name("firc")).await.unwrap();
        drop(s);
        x.take(&name("shoes")).await.unwrap();
    }

    // Служба успела раньше ядра: право остаётся, движок включать нельзя, причина видна в списке;
    // служба вышла — следующий запрос берёт замок. Мутации: `get` держателя без замков → `Ok`;
    // без `changed` → события нет, тест висит; повтор не пробует снова → отказ — красный.
    #[tokio::test]
    async fn exclusive_service_first_at_start() {
        let d = TmpDir::new("excl");
        core(&d, &both()).0.take(&name("shoes")).await.unwrap();
        let s = service(&d).unwrap();
        let (x, bus) = core(&d, &both());
        let mut tap = bus.tap();
        let _panel = bus.subscribe(SubKind::Panel);
        x.start().await;
        let shoes = name("shoes");
        assert_eq!(x.get(&shoes).await, Err(Refusal::Busy("FIRC".into())));
        assert_eq!(x.view(&shoes).await, Some(state(Some("shoes"), Some("FIRC"))));
        assert_eq!(x.take(&name("firc")).await, Err(Refusal::Held(shoes.clone())));
        let mut changed = async || {
            loop {
                if let Event::Invalidated { resource, .. } = &*tap.recv().await.unwrap() {
                    return resource.clone();
                }
            }
        };
        assert_eq!(changed().await, Resource::Modules.into());
        drop(s);
        assert_eq!(x.take(&shoes).await, Ok(()));
        assert_eq!(x.view(&shoes).await, Some(state(Some("shoes"), None)));
        assert_eq!(changed().await, Resource::Modules.into());
        assert!(service(&d).is_none());
    }

    // П5: удалённый модуль держит право, пока его не снимет `forget_absent`; модуль без
    // `exclusive` — отказ. Мутация: `forget_absent` не стирает запись → `Held` — красный.
    #[tokio::test]
    async fn exclusive_removed_module_frees_group() {
        let d = TmpDir::new("excl");
        core(&d, &both()).0.take(&name("shoes")).await.unwrap();
        let (x, _) = core(&d, &[member("firc", false)]);
        assert_eq!(x.take(&name("firc")).await, Err(Refusal::Held(name("shoes"))));
        assert_eq!(x.forget_absent().await, [name("shoes")]);
        assert_eq!(x.get(&name("firc")).await, Ok(state(None, None)));
        x.take(&name("firc")).await.unwrap();
        assert_eq!(x.take(&name("shoes")).await, Err(Refusal::Undeclared));
        assert_eq!(x.view(&name("shoes")).await, None);
    }

    fn broken(n: &str) -> Found {
        Found::Broken(Broken { name: name(n), version: None, reason: "r".into() })
    }

    /// `core.json` до старта: группа → держатель.
    fn seed(d: &Path, x: serde_json::Value) -> Vec<u8> {
        std::fs::write(d.join("core.json"), json!({"schema": CORE_SCHEMA, "exclusive": x}).to_string()).unwrap();
        std::fs::read(d.join("core.json")).unwrap()
    }

    fn on_disk(d: &Path) -> serde_json::Value {
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(d.join("core.json")).unwrap()).unwrap()["exclusive"].clone()
    }

    // Review Focus 5, R018. Мутации: прежний `holder` со сверкой манифеста → `take(bb)` проходит;
    // `free` требует манифест → право не снять; `start` молчит → нет `W` — красный.
    #[tokio::test]
    async fn exclusive_broken_holder_keeps_right() {
        let d = TmpDir::new("excl");
        let before = seed(&d, json!({"routing": "aa"}));
        let (x, _) = core_on(&d, Registry::new(vec![broken("aa"), Found::Ok(member("bb", true))]).unwrap());
        log::take_lines();
        x.start().await;
        let w = log::take_lines();
        assert!(matches!(&w[..], [l] if l == "W модуль aa: группа routing: манифест не прочитан, замки не взяты"), "{w:?}");
        assert!(service(&d).is_some(), "замки держателя без манифеста неизвестны");
        assert_eq!(x.take(&name("bb")).await, Err(Refusal::Held(name("aa"))));
        assert_eq!(x.get(&name("bb")).await, Ok(state(Some("aa"), None)));
        assert_eq!(std::fs::read(d.join("core.json")).unwrap(), before);
        x.free(&name("aa")).await.unwrap();
        assert_eq!(on_disk(&d), serde_json::Value::Null);
        x.take(&name("bb")).await.unwrap();
        assert_eq!(on_disk(&d), json!({"routing": "bb"}));
    }

    // Мутация: не смотреть в реестр → снято и право `cc`; держатель без манифеста — «нет в
    // реестре» → то же; без записи в журнал — красный.
    #[tokio::test]
    async fn exclusive_forget_absent_only_missing() {
        let d = TmpDir::new("excl");
        seed(&d, json!({"routing": "aa", "vpn": "cc", "dns": "aa"}));
        let (x, _) = core_on(&d, Registry::new(vec![broken("cc")]).unwrap());
        log::take_lines();
        assert_eq!(x.forget_absent().await, [name("aa")]);
        assert_eq!(on_disk(&d), json!({"vpn": "cc"}));
        let w = log::take_lines();
        assert!(matches!(&w[..], [l] if l.starts_with("W ") && l.contains("aa")), "{w:?}");
        assert_eq!(x.forget_absent().await, []);
    }

    // R018. Мутации: не отпустить замок → служба не стартует; `forget` стирает и чужое право →
    // байты другие — красный.
    #[tokio::test]
    async fn exclusive_forget_erases_right_and_unlocks() {
        let d = TmpDir::new("excl");
        let (x, _) = core(&d, &both());
        let shoes = name("shoes");
        x.take(&shoes).await.unwrap();
        assert!(service(&d).is_none());
        x.forget(&shoes).await.unwrap();
        assert_eq!(on_disk(&d), serde_json::Value::Null);
        assert!(service(&d).is_some());
        x.take(&name("firc")).await.unwrap();
        let bytes = std::fs::read(d.join("core.json")).unwrap();
        x.forget(&shoes).await.unwrap();
        assert_eq!(std::fs::read(d.join("core.json")).unwrap(), bytes);
    }

    // Запись не вышла — права нет и замок отпущен; `free` с тем же отказом право сохраняет.
    // Мутации: `free` снимает замок до записи; `take` держит замок после отказа — красный.
    #[tokio::test]
    async fn exclusive_failed_write_changes_nothing() {
        let d = TmpDir::new("excl");
        let data = d.join("data");
        std::fs::create_dir(&data).unwrap();
        let store = crate::store::load::<CoreData>(data.join("core.json"), CORE_SCHEMA, |m| log::warn(m)).unwrap();
        let x = Exclusive::new(store, Bus::new("t".into()), d.to_path_buf(), Registry::of(both().to_vec()));
        let shoes = name("shoes");
        std::fs::rename(&data, d.join("away")).unwrap();
        assert!(matches!(x.take(&shoes).await, Err(Refusal::Internal(_))));
        assert_eq!(x.view(&shoes).await, Some(state(None, None)));
        assert!(service(&d).is_some());
        std::fs::rename(d.join("away"), &data).unwrap();
        x.take(&shoes).await.unwrap();
        std::fs::rename(&data, d.join("away")).unwrap();
        assert!(matches!(x.free(&shoes).await, Err(Refusal::Internal(_))));
        assert_eq!(x.view(&shoes).await, Some(state(Some("shoes"), None)));
        assert!(service(&d).is_none());
    }

    // Процесс, унаследовавший дескриптор до `exec`, замка не держит: `free` снимает его явно.
    // Мутация: `Flock` без `LOCK_UN` → служба не стартует, красный.
    #[test]
    fn exclusive_unlock_ignores_descriptor_copies() {
        let d = TmpDir::new("excl");
        let l = lock(&d.join("x/y.lock"), "X").unwrap();
        let copy = l.0.try_clone().unwrap();
        drop(l);
        assert!(lock(&d.join("x/y.lock"), "X").is_ok());
        drop(copy);
    }

    // Держатель удаляет файл перед выходом (`fircd --purge`): взятый замок — всегда на файле,
    // который лежит по пути. Мутация: без сверки inode → замок на удалённом файле, красный.
    #[test]
    fn exclusive_lock_is_on_the_visible_file() {
        let d = TmpDir::new("excl");
        let p = d.join("x.lock");
        let rounds = || {
            for _ in 0..3000 {
                let Ok(l) = lock(&p, "X") else { continue };
                let seen = std::fs::symlink_metadata(&p).map(|m| m.ino()).ok();
                assert_eq!(seen, Some(l.0.metadata().unwrap().ino()));
                std::fs::remove_file(&p).unwrap();
            }
        };
        std::thread::scope(|s| (0..4).for_each(|_| drop(s.spawn(rounds))));
    }

    #[test]
    fn exclusive_absent_field_not_written() {
        assert_eq!(serde_json::to_value(CoreData::default()).unwrap(), json!({"schema": CORE_SCHEMA, "tunnels": serde_json::to_value(CoreData::default().tunnels).unwrap()}));
    }
}
