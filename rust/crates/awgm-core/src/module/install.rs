//! Установщик модулей (installer.md B5, B17, B22): одна операция на всё ядро. Отказ до начала —
//! сразу в ответе; сама операция — в задаче, обрыв HTTP-клиента её не трогает, а её отказ лежит
//! в `View` под именем модуля.

use std::collections::BTreeMap;
use std::io;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use awgm_proto::catalog::Catalog;
use awgm_proto::error::Code;
use awgm_proto::name::ModuleName;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::sync::mpsc;
use tokio::task::{JoinHandle, spawn_blocking};

use super::exclusive::Exclusive;
#[cfg(feature = "dev")]
use super::Source;
use super::{ActionError, HookError, Modules, disk, lock};
use crate::bus::{Bus, Event};
use crate::coresock::guest_error;
use crate::http::action_error;
use crate::log;
use crate::ndms::facade::Ndms;
use crate::ndms::write::escape;

pub struct Cfg {
    /// Каталог модулей.
    pub modules: PathBuf,
    /// Каталог хуков NDM.
    pub ndm: PathBuf,
    /// Файлы настроек модулей.
    pub data: PathBuf,
    pub catalog: Arc<Catalog>,
}

pub struct Ctx {
    pub cfg: Cfg,
    pub modules: Modules,
    pub exclusive: Exclusive,
    pub ndms: Ndms,
    pub bus: Bus,
}

/// Что делать с настройками удаляемого модуля (B23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Settings {
    Keep,
    Delete,
}

/// Отказ до начала: ничего не изменилось.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    NotFound,
    /// Идёт другая операция (B5).
    Busy,
    /// Модуль нужен этим (Q6).
    Dependents(Vec<ModuleName>),
    /// Модуль из `--module`: файлы не наши.
    #[cfg(feature = "dev")]
    Flag,
    /// Ядро останавливается.
    Closed,
}

/// Отказ операции: то, что видит панель.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OpError {
    pub code: Code,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl OpError {
    fn new(code: Code, message: String) -> OpError {
        OpError { code, message, details: None }
    }
}

/// Идущая операция и отказы прежних.
#[derive(Debug, Clone, Default)]
pub struct View {
    /// Модуль и вид операции: `uninstall`.
    pub operation: Option<(ModuleName, &'static str)>,
    /// Последний отказ каждого модуля; стирается началом операции над ним же (B17).
    pub errors: BTreeMap<ModuleName, OpError>,
}

/// Блокирующий файловый шаг — вне потока рантайма.
async fn files(f: impl FnOnce() -> io::Result<()> + Send + 'static) -> Result<(), OpError> {
    spawn_blocking(f).await.unwrap_or_else(|e| Err(e.into())).map_err(|e| OpError::new(Code::Internal, e.to_string()))
}

/// Удаление модуля (B22) — общее для ручки и `cleanup`. Отказ до удаления `current` оставляет
/// модуль установленным и свободным: его запускают или удаляют снова. `force` пропускает хук, а
/// отказ снятия по меткам сводит к `W` (В6); прочие отказы останавливают и его.
pub async fn remove(ctx: &Ctx, name: &ModuleName, settings: Settings, force: bool) -> Result<(), OpError> {
    let home = ctx.cfg.modules.join(name.as_str());
    // Раньше остановки: такой модуль не удалить, и право его стирать незачем.
    let h = home.clone();
    files(move || disk::check_current(&h)).await?;
    let claim = ctx.modules.claim(name.as_str()).await.map_err(|e| action_error(name.as_str(), e))?;
    if !force {
        claim.hook().await.map_err(|e| match e {
            HookError::Failed(why) => OpError::new(Code::HookFailed, why),
            HookError::Closed => action_error(name.as_str(), ActionError::Closed).into(),
        })?;
    }
    let unless_forced = |r: Result<(), OpError>| match r {
        Err(e) if force => {
            log::warn(format_args!("модуль {name}: удаление продолжено: {}", escape(&e.message)));
            Ok(())
        }
        r => r,
    };
    unless_forced(ctx.ndms.remove_labeled(name).await.map(drop).map_err(|e| guest_error(e).into()))?;
    let (ndm, n) = (ctx.cfg.ndm.clone(), name.clone());
    unless_forced(files(move || disk::remove_hook_files(&ndm, &n).map(drop)).await)?;
    // До каталога: модуль, установленный заново, не должен получить прежнее право (R018).
    ctx.exclusive.forget(name).await.map_err(|e| OpError::new(Code::Internal, e.text()))?;
    if settings == Settings::Delete {
        let f = ctx.cfg.data.join(format!("{name}.json"));
        files(move || disk::remove_data(&f)).await?;
    }
    let h = home.clone();
    files(move || disk::remove_current(&h)).await?;
    match claim.retire().await {
        // Ядро останавливается: модуля на диске уже нет, а запустить его некому.
        Ok(()) | Err(ActionError::Closed) => {}
        // Процесс может быть жив: его файлы не трогаем, остаток уберёт старт ядра (B16).
        Err(e) => return Err(action_error(name.as_str(), e).into()),
    }
    files(move || {
        disk::remove(&home);
        Ok(())
    })
    .await?;
    log::info(format_args!("модуль {name} удалён"));
    Ok(())
}

struct Op {
    name: ModuleName,
    settings: Settings,
    force: bool,
}

/// Очередь задачи и снимок `View`.
#[derive(Clone)]
pub struct Installer(Arc<Inner>);

struct Inner {
    modules: Modules,
    bus: Bus,
    catalog: Arc<Catalog>,
    view: Arc<Mutex<View>>,
    /// `None` — `shutdown` вызван. Берётся раньше `view`.
    hand: Mutex<Option<Hand>>,
}

struct Hand {
    tx: mpsc::UnboundedSender<Op>,
    task: JoinHandle<()>,
}

fn changed(reason: &str) -> Event {
    Event::Invalidated { resource: "modules".to_owned(), reason: reason.to_owned() }
}

pub fn spawn(ctx: Ctx) -> Installer {
    let view = Arc::<Mutex<View>>::default();
    let (tx, rx) = mpsc::unbounded_channel();
    let (modules, bus, catalog) = (ctx.modules.clone(), ctx.bus.clone(), ctx.cfg.catalog.clone());
    let task = tokio::spawn(run(ctx, view.clone(), rx));
    Installer(Arc::new(Inner { modules, bus, catalog, view, hand: Mutex::new(Some(Hand { tx, task })) }))
}

/// Очередь закрыта (`shutdown`) — задача кончается после начатой операции.
async fn run(ctx: Ctx, view: Arc<Mutex<View>>, mut rx: mpsc::UnboundedReceiver<Op>) {
    while let Some(op) = rx.recv().await {
        let res = remove(&ctx, &op.name, op.settings, op.force).await;
        {
            let mut v = lock(&view);
            v.operation = None;
            if let Err(e) = res {
                // Отказ хука в журнал уже написал владелец модуля.
                if e.code != Code::HookFailed {
                    log::error(format_args!("модуль {}: удаление: {}", op.name, escape(&e.message)));
                }
                v.errors.insert(op.name, e);
            }
        }
        ctx.bus.publish(changed("finished"));
    }
}

impl Installer {
    /// Проверки — в ответе, операция — в задаче. Имя ищется только в реестре: диск не читается.
    pub async fn uninstall(&self, name: &str, settings: Settings, force: bool) -> Result<(), Refused> {
        let x = &self.0;
        let list = x.modules.list();
        let m = list.iter().find(|m| m.name.as_str() == name).ok_or(Refused::NotFound)?;
        #[cfg(feature = "dev")]
        if m.source == Source::Flag {
            return Err(Refused::Flag);
        }
        {
            let hand = lock(&x.hand);
            let Some(h) = &*hand else { return Err(Refused::Closed) };
            let mut v = lock(&x.view);
            if v.operation.is_some() {
                return Err(Refused::Busy);
            }
            let needs = |o: &super::ModuleInfo| o.manifest.as_ref().is_some_and(|o| o.requires.modules.contains(&m.name));
            let dependents: Vec<ModuleName> = list.iter().filter(|o| needs(o)).map(|o| o.name.clone()).collect();
            if !dependents.is_empty() {
                return Err(Refused::Dependents(dependents));
            }
            v.errors.remove(&m.name);
            v.operation = Some((m.name.clone(), "uninstall"));
            // Приёмник жив, пока отправитель в `hand`.
            let _ = h.tx.send(Op { name: m.name.clone(), settings, force });
        }
        x.bus.publish(changed("uninstall"));
        Ok(())
    }

    pub fn view(&self) -> View {
        lock(&self.0.view).clone()
    }

    pub fn catalog(&self) -> &Catalog {
        &self.0.catalog
    }

    /// Новых операций нет с момента вызова; будущее ждёт конца начатой. Её хук прерывает
    /// остановка модулей, поэтому `Modules::shutdown` вызывают, не дожидаясь этого будущего.
    pub fn shutdown(self) -> impl Future<Output = ()> {
        let hand = lock(&self.0.hand).take();
        async move {
            if let Some(Hand { tx, task }) = hand {
                drop(tx);
                let _ = task.await;
            }
        }
    }

    /// Без задачи: каталог для чтения, операции — `Closed`.
    #[cfg(test)]
    pub(crate) fn idle(catalog: Catalog) -> Installer {
        let (modules, bus) = (Modules::fixed(Vec::new()), Bus::new("idle".into()));
        Installer(Arc::new(Inner { modules, bus, catalog: Arc::new(catalog), view: Arc::default(), hand: Mutex::new(None) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::http::{self, App};
    use crate::module::sup::STOP_BOUND;
    use crate::module::sup::tests::{alive, edit, hold, mkfifo, module, with_hook};
    use crate::module::{Found, Installed, Paths, Registry};
    use crate::ndms::forms;
    use crate::ndms::hooks::{HOOKS_CAP, Hook};
    use crate::testutil::{FakeNdms, Reply, TmpDir};
    use crate::tunnel::supervisor;
    use crate::tunnel::world::{World, test_world};
    use awgm_proto::events::{CoreEvent, ModuleState};
    use awgm_proto::manifest::{Exclusive as Decl, Manifest};
    use axum::body::Body;
    use axum::http::Request;
    use http_body_util::BodyExt;
    use serde_json::json;
    use std::fs::File;
    use std::path::Path;
    use tokio::time::Instant;
    use tower::ServiceExt;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");
    const HOOK_FILE: &str = "ndm/netfilter.d/50-awgm-aa-x.sh";
    /// Живёт, пока не попросят выйти.
    const RUN: &str = "echo up > \"$AWGM_MODULE_DIR/up\"; exec sleep 1000";
    const NO_HOOK: &str = "echo хук >> \"$D/log\"";

    /// Ядро с модулями каталога в `<d>/mods` и всем, что удаление трогает: интерфейс `[awgm:aa/s1]`,
    /// файл хука `aa`, `data/{aa,bb}.json`, `data/amneziawg.ko`. Скрипты видят `$D` — каталог теста,
    /// с FIFO `at` (скрипт → тест), `gate` (тест → скрипт) и журналом `log`.
    struct Ix {
        f: FakeNdms,
        d: TmpDir,
        w: World,
        m: Modules,
        ex: Exclusive,
        inst: Installer,
        app: axum::Router,
        tap: mpsc::UnboundedReceiver<Arc<Event>>,
        /// FIFO открыты на чтение и запись до конца теста (см. `sup::tests::Mx`).
        _fifos: Vec<File>,
        _hooks: mpsc::Sender<Hook>,
    }

    fn name(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    /// Модуль группы `routing` в раскладке установленного: `<d>/mods/<имя>/{current → 1.0, 1.0/}`.
    fn put(d: &Path, n: &str, body: &str, f: impl FnOnce(&mut Manifest)) -> Installed {
        let i = module(&d.join("stage"), n, &format!("D='{}'\n{body}", d.display()));
        let home = d.join("mods").join(n);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::rename(&i.dir, home.join("1.0")).unwrap();
        std::os::unix::fs::symlink("1.0", home.join("current")).unwrap();
        let i = edit(i, |m| {
            m.exclusive = Some(Decl { group: "routing".into(), locks: vec![] });
            f(m);
        });
        Installed { dir: home.join("current"), ..i }
    }

    fn catalog() -> Catalog {
        let other = if disk::ARCH == "mipsel" { "mips" } else { "mipsel" };
        let ar = json!({"url": "https://h/a", "size": 7, "unpackedSize": 9, "sha256": "0".repeat(64)});
        let entry = |n: &str, arch: &str, req: Value| {
            json!({"name": n, "title": {"ru": format!("М {n}"), "en": n}, "description": {"ru": "о", "en": "d"}, "requires": req, "archives": {arch: ar}})
        };
        let c = json!({"version": crate::VERSION, "modules": [entry("aa", disk::ARCH, json!([])), entry("bb", disk::ARCH, json!(["aa"])), entry("cc", other, json!([]))]});
        Catalog::parse(c.to_string().as_bytes()).unwrap()
    }

    async fn ix(mods: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
        let d = TmpDir::new("inst");
        let mods = mods(&d);
        let mut fifos = Vec::new();
        let mut open = |p: PathBuf| fifos.push(File::options().read(true).write(true).open(p).unwrap());
        for f in ["at", "gate"] {
            mkfifo(&d.join(f));
            open(d.join(f));
        }
        for i in &mods {
            if let Found::Ok(i) = i {
                open(i.dir.join("up"));
            }
        }
        for (f, text) in [(HOOK_FILE, "#!/bin/sh"), ("data/aa.json", "{}"), ("data/bb.json", "{}"), ("data/amneziawg.ko", "ko")] {
            std::fs::create_dir_all(d.join(f).parent().unwrap()).unwrap();
            std::fs::write(d.join(f), text).unwrap();
        }
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard1", json!({"description": "[awgm:aa/s1]"}));
        let (w, _rec, _dns, _wg) = test_world(&f, &d).await;
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        let t = supervisor::spawn(w.clone(), rx, Box::new(File::open("/dev/urandom").unwrap()), || 1);
        let tap = w.bus.tap();
        let reg = Registry::new(mods).unwrap();
        let ex = Exclusive::new(w.store.clone(), w.bus.clone(), d.join("root"), reg.clone());
        let p = Paths { run: d.join("run"), data: d.join("data") };
        let m = crate::module::spawn(reg, p, w.bus.clone(), t.clone());
        let cfg = Cfg { modules: d.join("mods"), ndm: d.join("ndm"), data: d.join("data"), catalog: Arc::new(catalog()) };
        let inst = spawn(Ctx { cfg, modules: m.clone(), exclusive: ex.clone(), ndms: w.ndms.clone(), bus: w.bus.clone() });
        let app = http::router(App { tunnels: t, modules: m.clone(), exclusive: ex.clone(), bus: w.bus.clone(), installer: inst.clone() });
        crate::log::take_lines();
        Ix { f, d, w, m, ex, inst, app, tap, _fifos: fifos, _hooks: hooks }
    }

    impl Ix {
        fn has(&self, f: &str) -> bool {
            self.d.join(f).symlink_metadata().is_ok()
        }

        /// Журнал скриптов.
        fn log(&self) -> Vec<String> {
            std::fs::read_to_string(self.d.join("log")).unwrap_or_default().lines().map(str::to_owned).collect()
        }

        /// Строка из FIFO; чтение в `spawn_blocking` держит приостановленные часы.
        async fn line(&self, f: &str) -> String {
            let p = self.d.join(f);
            let mut s = String::new();
            tokio::task::spawn_blocking(move || {
                std::io::BufRead::read_line(&mut std::io::BufReader::new(File::open(p).unwrap()), &mut s).unwrap();
                s.trim().to_owned()
            })
            .await
            .unwrap()
        }

        fn gate(&self) {
            std::fs::write(self.d.join("gate"), "\n").unwrap();
        }

        /// Дождаться смены состояния по событию: до первого запуска модуль тоже `stopped`.
        async fn until(&mut self, n: &str, state: ModuleState) {
            let want = Event::Core(CoreEvent::ModuleChanged { name: name(n), state });
            while *self.tap.recv().await.unwrap() != want {}
        }

        /// Модуль работает и держит право группы.
        async fn running_holder(&mut self, n: &str) -> i32 {
            self.line(&format!("mods/{n}/current/up")).await;
            self.m.ready(&name(n), crate::VERSION).await.unwrap();
            self.until(n, ModuleState::Running).await;
            self.ex.take(&name(n)).await.unwrap();
            self.m.pid(n).unwrap()
        }

        fn right(&self) -> Option<String> {
            self.w.store.get().exclusive.get("routing").map(|n| n.as_str().to_owned())
        }

        /// Конец операции; возврат — её отказ.
        async fn done(&mut self, n: &str) -> Option<OpError> {
            while *self.tap.recv().await.unwrap() != changed("finished") {}
            assert!(self.inst.view().operation.is_none());
            self.inst.view().errors.get(&name(n)).cloned()
        }

        async fn uninstall(&mut self, n: &str, settings: Settings, force: bool) -> Option<OpError> {
            self.inst.uninstall(n, settings, force).await.unwrap();
            self.done(n).await
        }

        async fn call(&self, method: &str, path: &str, body: &str) -> (u16, Value) {
            let req = Request::builder().method(method).uri(path).body(Body::from(body.to_owned())).unwrap();
            let r = self.app.clone().oneshot(req).await.unwrap();
            let s = r.status().as_u16();
            let b = r.into_body().collect().await.unwrap().to_bytes();
            (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
        }

        async fn row(&self, n: &str) -> Option<Value> {
            self.call("GET", "/api/modules", "").await.1.as_array().unwrap().iter().find(|r| r["name"] == n).cloned()
        }

        /// Сколько раз NDMS просили снести `Wireguard1`.
        fn removals(&self) -> usize {
            self.f.posts().into_iter().filter(|p| *p == forms::remove("Wireguard1")).count()
        }

        /// Модуль установлен, остановлен и свободен: запускается.
        async fn intact(&mut self, n: &str) {
            assert!(self.has(&format!("mods/{n}/current/run.sh")) && self.has(&format!("data/{n}.json")));
            assert_eq!(self.m.state(n), Some(ModuleState::Stopped));
            self.m.start(n).await.unwrap();
            self.line(&format!("mods/{n}/current/up")).await;
        }

        /// От `aa` не осталось ничего, кроме настроек.
        async fn gone(&self) {
            assert_eq!((self.has("mods/aa"), self.has(HOOK_FILE), self.right(), self.row("aa").await), (false, false, None, None));
        }

        async fn fin(self) {
            let i = self.inst.shutdown();
            self.m.shutdown().await;
            i.await;
        }

        /// Строки `E` о модулях; читатель spool снесённого каталога пишет свои.
        fn errors(&self) -> Vec<String> {
            crate::log::take_lines().into_iter().filter(|l| l.starts_with("E модуль ") || l.starts_with("E [")).collect()
        }
    }

    // B22, B23. Мутация: `forget` до хука → «права нет», красный. Прочий порядок: снос меток до
    // хука → снос виден у ждущего хука; `current` удалён до хука → запускать нечего, висит;
    // настройки удаляются при `Keep` → красный.
    #[tokio::test]
    async fn uninstall_b22_order() {
        let see = "[ -L \"$D/mods/aa/current\" ] && c=есть || c=нет";
        let run = format!("trap '{see}; echo \"TERM: current $c\" >> \"$D/log\"; exit 0' TERM\necho up > \"$AWGM_MODULE_DIR/up\"\nwhile :; do sleep 1000 & wait; done");
        let hook = format!("{see}; grep -q routing \"$D/core.json\" && p=есть || p=нет\necho \"хук: current $c, право $p\" >> \"$D/log\"\necho hook > \"$D/at\"; read x < \"$D/gate\"");
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(&run, &hook), |_| {}))]).await;
        let pid = x.running_holder("aa").await;
        assert_eq!(x.call("POST", "/api/modules/aa/uninstall", r#"{"settings":"keep"}"#).await, (202, Value::Null));
        // О занятости панель узнаёт сразу; действий у занятого нет (В1).
        while *x.tap.recv().await.unwrap() != changed("uninstall") {}
        assert_eq!(x.line("at").await, "hook");
        assert!(!alive(pid));
        assert_eq!((x.removals(), x.has(HOOK_FILE)), (0, true));
        assert_eq!(x.row("aa").await.unwrap()["actions"], json!([]));
        x.gate();
        assert_eq!(x.done("aa").await, None);
        assert_eq!(x.log(), ["TERM: current есть", "хук: current есть, право есть"]);
        assert_eq!((x.removals(), x.has("data/aa.json")), (1, true));
        x.gone().await;
        assert!(crate::log::take_lines().iter().any(|l| l.contains("модуль aa удалён")));
        x.fin().await;
    }

    // R018. Мутация: `remove` не зовёт `forget` → `holder` = aa, красный.
    #[tokio::test]
    async fn reinstall_after_uninstall_has_no_right_r018() {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
        x.running_holder("aa").await;
        assert_eq!(x.uninstall("aa", Settings::Keep, false).await, None);
        x.m.adopt(Found::Ok(put(&x.d, "aa", RUN, |_| {}))).unwrap();
        let st = x.ex.get(&name("aa")).await.unwrap();
        assert_eq!((st.group.as_str(), st.holder), ("routing", None));
        x.fin().await;
    }

    // B23, R004. Мутация: удалять каталог данных или всё с именем `aa*` → `aa2.json` или чужие
    // файлы исчезли, красный.
    #[tokio::test]
    async fn uninstall_delete_settings_removes_only_own_file() {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", "exit 0", |_| {}))]).await;
        std::fs::write(x.d.join("data/aa2.json"), "{}").unwrap();
        assert_eq!(x.uninstall("aa", Settings::Delete, true).await, None);
        x.gone().await;
        let left = ["aa.json", "aa2.json", "bb.json", "amneziawg.ko"].map(|f| x.has(&format!("data/{f}")));
        assert_eq!(left, [false, true, true, true]);
        x.fin().await;
    }

    // Review Focus 6. Мутации: продолжать после отказа → модуля нет; одна ошибка на всех (или
    // начало операции стирает чужие) → `aa` стёрта операцией над `bb`; начало не стирает свою →
    // отказ виден и после удачи — красный.
    #[tokio::test]
    async fn uninstall_hook_failure_keeps_module() {
        let fails = "[ -e \"$D/ok\" ] || { echo 'E не вышло' >&2; exit 1; }";
        let mut x = ix(|d| ["aa", "bb"].map(|n| Found::Ok(put(d, n, &with_hook(RUN, fails), |_| {}))).into()).await;
        x.running_holder("aa").await;
        let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
        assert_eq!((e.code, e.details.is_none()), (Code::HookFailed, true));
        // Причина — в журнале один раз, строкой владельца.
        let log = x.errors();
        assert!(matches!(&log[..], [a, b] if a.contains("не вышло") && b.contains("хук удаления") && b.contains(&e.message)), "{log:?}");
        assert_eq!((x.right().as_deref(), x.removals(), x.has(HOOK_FILE)), (Some("aa"), 0, true));
        x.intact("aa").await;
        assert_eq!(x.uninstall("bb", Settings::Keep, false).await.map(|e| e.code), Some(Code::HookFailed));
        assert_eq!(x.inst.view().errors.get(&name("aa")), Some(&e));
        File::create(x.d.join("ok")).unwrap();
        assert_eq!(x.uninstall("aa", Settings::Keep, false).await, None);
        assert_eq!(x.inst.view().errors.keys().map(ModuleName::as_str).collect::<Vec<_>>(), ["bb"]);
        x.gone().await;
        x.fin().await;
    }

    // Q3. Мутация: хук и с `force` → след в журнале, красный.
    #[tokio::test]
    async fn uninstall_force_skips_hook_q3() {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, NO_HOOK), |_| {}))]).await;
        x.running_holder("aa").await;
        assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
        assert_eq!((x.log(), x.removals()), (vec![], 1));
        x.gone().await;
        x.fin().await;
    }

    // В6: и интерфейс, и файл хука (каталог `x.d` не прочитать и от root — `ELOOP`). Мутации:
    // отказ всегда лишь `W` → модуля нет без `force`; отказ всегда останавливает → модуль есть
    // после `force` — красный. Текст отказа NDMS строку журнала не рвёт: без `escape` (в `E` или в
    // `W`) — красный.
    #[tokio::test]
    async fn uninstall_label_failure_stops_unless_forced_v6() {
        for (ndms, code, why) in [(true, Code::NdmsRejected, r"boom\nE подделка\u{1b}"), (false, Code::Internal, "ndm/x.d: ")] {
            let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
            if ndms {
                x.f.rule(&forms::remove("Wireguard1").to_string(), Reply::Status("boom\nE подделка\u{1b}"));
            } else {
                std::os::unix::fs::symlink("x.d", x.d.join("ndm/x.d")).unwrap();
            }
            x.running_holder("aa").await;
            let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
            assert_eq!(e.code, code, "{e:?}");
            let log = x.errors();
            assert!(matches!(&log[..], [l] if l.contains("модуль aa: удаление:") && l.contains(why)), "{log:?}");
            assert_eq!(x.right().as_deref(), Some("aa"));
            x.intact("aa").await;
            assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
            let warn: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ") && l.contains("удаление продолжено")).collect();
            assert!(matches!(&warn[..], [l] if l.contains(why)), "{warn:?}");
            x.gone().await;
            x.fin().await;
        }
    }

    // B14, R018. Мутация: `hook` у повреждённого пропущен без `force` → каталог удалён, красный.
    #[tokio::test]
    async fn uninstall_broken_needs_force() {
        let mut x = ix(|d| {
            std::fs::create_dir_all(d.join("mods/aa/1.0")).unwrap();
            std::os::unix::fs::symlink("1.0", d.join("mods/aa/current")).unwrap();
            disk::find(&d.join("mods")).unwrap()
        })
        .await;
        x.w.store.update(|c| {
            c.exclusive.insert("routing".into(), name("aa"));
            Ok::<(), ()>(())
        }).await.unwrap();
        assert_eq!(x.row("aa").await.unwrap()["actions"], json!(["uninstall"]));
        let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
        assert_eq!((e.code, e.message.as_str()), (Code::HookFailed, "файлы модуля повреждены"));
        let log = x.errors();
        assert!(matches!(&log[..], [l] if l.contains("модуль aa: хук удаления: файлы модуля повреждены")), "{log:?}");
        assert_eq!((x.has("mods/aa/current"), x.right().as_deref(), x.has("data/aa.json")), (true, Some("aa"), true));
        assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
        x.gone().await;
        x.fin().await;
    }

    // Q6; и с `force`. Мутация: без проверки → 202, красный.
    #[tokio::test]
    async fn uninstall_dependents_409_q6() {
        let mut x = ix(|d| {
            vec![Found::Ok(put(d, "aa", &with_hook(RUN, NO_HOOK), |_| {})), Found::Ok(put(d, "bb", "exit 0", |m| m.requires.modules = vec![name("aa")]))]
        })
        .await;
        let pid = x.running_holder("aa").await;
        assert_eq!(x.inst.uninstall("aa", Settings::Keep, false).await, Err(Refused::Dependents(vec![name("bb")])));
        let (s, v) = x.call("POST", "/api/modules/aa/uninstall", r#"{"settings":"delete","force":true}"#).await;
        assert_eq!((s, &v["code"], &v["details"]), (409, &json!("conflict"), &json!({"dependents": ["bb"]})), "{v}");
        assert!(x.inst.view().operation.is_none());
        assert_eq!((x.m.state("aa"), x.m.pid("aa"), alive(pid)), (Some(ModuleState::Running), Some(pid), true));
        // Зависящий удалён — можно.
        assert_eq!(x.uninstall("bb", Settings::Keep, true).await, None);
        assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
        x.gone().await;
        x.fin().await;
    }

    // B5. Мутации: без проверки идущей → второй принят; операция — в самом запросе → снята вместе
    // с ним, второй принят — красный.
    #[tokio::test]
    async fn uninstall_second_is_409_b5() {
        let hook = "echo hook > \"$D/at\"; read x < \"$D/gate\"";
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook("exit 0", hook), |_| {})), Found::Ok(put(d, "bb", "exit 0", |_| {}))]).await;
        let req = Request::post("/api/modules/aa/uninstall").body(Body::from(r#"{"settings":"keep"}"#)).unwrap();
        let first = tokio::spawn(x.app.clone().oneshot(req));
        assert_eq!(x.line("at").await, "hook");
        // Клиент ушёл, ответ не дочитан.
        first.abort();
        let _ = first.await;
        for n in ["aa", "bb"] {
            assert_eq!(x.inst.uninstall(n, Settings::Keep, true).await, Err(Refused::Busy));
            let (s, v) = x.call("POST", &format!("/api/modules/{n}/uninstall"), r#"{"settings":"keep"}"#).await;
            assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
        }
        let (_, v) = x.call("GET", "/api/modules/catalog", "").await;
        assert_eq!(v["operation"], json!({"name": "aa", "kind": "uninstall"}));
        x.gate();
        assert_eq!(x.done("aa").await, None);
        x.gone().await;
        assert!(x.has("mods/bb/current"));
        x.fin().await;
    }

    // Review Focus 7: имя ищется в реестре, до диска оно не доходит. Мутации: принимать годное имя
    // без записи в реестре → `zz` 202; лишнее поле тела не отвергается → 202 — красный.
    #[tokio::test]
    async fn uninstall_bad_name_touches_nothing() {
        let x = ix(|d| vec![Found::Ok(put(d, "aa", "exit 0", |_| {}))]).await;
        std::fs::create_dir_all(x.d.join("mods/zz/1.0")).unwrap();
        std::os::unix::fs::symlink("1.0", x.d.join("mods/zz/current")).unwrap();
        for n in ["../x", "%2e%2e", "..%2fdata", ".", "a".repeat(17).as_str(), "zz", "AA"] {
            let (s, _) = x.call("POST", &format!("/api/modules/{n}/uninstall"), r#"{"settings":"delete","force":true}"#).await;
            assert_eq!(s, 404, "{n}");
        }
        for n in ["..", "../data", "", "zz"] {
            assert_eq!(x.inst.uninstall(n, Settings::Delete, true).await, Err(Refused::NotFound), "{n:?}");
        }
        // Без `settings` и с чужим полем — 400: выбор делает пользователь (B23).
        for b in ["{}", "", r#"{"settings":"all"}"#, r#"{"settings":"keep","forse":true}"#] {
            assert_eq!(x.call("POST", "/api/modules/aa/uninstall", b).await.0, 400, "{b}");
        }
        assert!(x.inst.view().operation.is_none() && x.has("mods/zz/1.0") && x.has("mods/aa/current/run.sh"));
        assert!(x.has("data/aa.json") && x.has(HOOK_FILE));
        x.fin().await;
    }

    // П12. Мутация: `Refused::Flag` не возвращается → 202, красный.
    #[cfg(feature = "dev")]
    #[tokio::test]
    async fn uninstall_flag_module_409() {
        let x = ix(|d| vec![Found::Ok(Installed { source: Source::Flag, ..put(d, "aa", "exit 0", |_| {}) })]).await;
        let (s, v) = x.call("POST", "/api/modules/aa/uninstall", r#"{"settings":"keep","force":true}"#).await;
        assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
        assert!(x.has("mods/aa/current/run.sh") && x.inst.view().operation.is_none());
        assert!(!x.row("aa").await.unwrap()["actions"].as_array().unwrap().contains(&json!("uninstall")));
        x.fin().await;
    }

    // `current` — настоящий каталог: не наша раскладка. Не тронуто ничего, модуль работает.
    // Мутация: без `check_current` → процесс снят, право стёрто, красный.
    #[tokio::test]
    async fn uninstall_real_directory_current_untouched() {
        let mut x = ix(|d| {
            let i = put(d, "aa", &with_hook(RUN, NO_HOOK), |_| {});
            std::fs::remove_file(d.join("mods/aa/current")).unwrap();
            std::fs::rename(d.join("mods/aa/1.0"), d.join("mods/aa/current")).unwrap();
            vec![Found::Ok(i)]
        })
        .await;
        let pid = x.running_holder("aa").await;
        let e = x.uninstall("aa", Settings::Delete, true).await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("mods/aa/current — каталог, а не ссылка"), "{e:?}");
        assert_eq!((x.m.pid("aa"), alive(pid), x.right().as_deref(), x.removals()), (Some(pid), true, Some("aa"), 0));
        assert!(x.has("mods/aa/current/run.sh") && x.has("data/aa.json") && x.has(HOOK_FILE));
        x.fin().await;
    }

    fn ofd(f: &File, kind: libc::c_int) {
        // SAFETY: `flock` — POD; указатель на живую переменную, дескриптор открыт.
        let rc = unsafe {
            let mut l: libc::flock = std::mem::zeroed();
            l.l_type = kind as _;
            libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(f), libc::F_OFD_SETLK, &mut l)
        };
        assert_eq!(rc, 0);
    }

    // Прежний процесс не снялся (`Conflict`) или его не проверить (`Io`): файлы не тронуты и с
    // `force`, причина — готовая, а не «действие не применимо». Мутация: `refusal` с `Conflict` →
    // красный.
    #[tokio::test]
    async fn uninstall_unconfirmed_prior_touches_nothing() {
        for io in [false, true] {
            let mut x = ix(|d| vec![Found::Ok(put(d, "aa", "[ -e \"$D/ok\" ] || exit 0; echo up > \"$AWGM_MODULE_DIR/up\"; exec sleep 1000", |_| {}))]).await;
            x.until("aa", ModuleState::Stopped).await;
            let lock = x.d.join("run/mod-aa.lock");
            let held = if io {
                std::os::unix::fs::symlink(&lock, &lock).unwrap();
                None
            } else {
                let f = File::create(&lock).unwrap();
                ofd(&f, libc::F_WRLCK);
                Some(f)
            };
            let e = x.uninstall("aa", Settings::Delete, true).await.unwrap();
            let want = if io { (Code::Internal, "mod-aa.lock") } else { (Code::Conflict, "прежний процесс модуля (pid -1) не завершился") };
            assert!(e.code == want.0 && e.message.contains(want.1), "{e:?}");
            assert_eq!((x.removals(), x.has(HOOK_FILE)), (0, true));
            match held {
                // Явно, а не закрытием: копия дескриптора в `fork` параллельного теста держала бы замок.
                Some(f) => ofd(&f, libc::F_UNLCK),
                None => std::fs::remove_file(&lock).unwrap(),
            }
            File::create(x.d.join("ok")).unwrap();
            // Свободен и цел: следующее занятие проходит.
            drop(x.m.claim("aa").await.unwrap());
            x.intact("aa").await;
            x.fin().await;
        }
    }

    // Настройки не удалить — модуль остаётся установленным, повтор проходит. Мутация: отказ
    // проглочен → модуля нет, а настройки есть, красный.
    #[tokio::test]
    async fn uninstall_settings_failure_keeps_module() {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
        x.running_holder("aa").await;
        let f = x.d.join("data/aa.json");
        std::fs::remove_file(&f).unwrap();
        std::fs::create_dir(&f).unwrap();
        let e = x.uninstall("aa", Settings::Delete, true).await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("data/aa.json"), "{e:?}");
        assert_eq!(x.right(), None);
        x.intact("aa").await;
        std::fs::remove_dir(&f).unwrap();
        assert_eq!(x.uninstall("aa", Settings::Delete, false).await, None);
        x.gone().await;
        x.fin().await;
    }

    // Право не стёрлось: `core.json` не записать. Каталог и настройки целы, повтор проходит. Мутации:
    // отказ проглочен; `forget` после `remove_current` или `retire` → `current` нет, красный.
    #[tokio::test]
    async fn uninstall_forget_failure_keeps_module() {
        let hook = "[ -e \"$D/ok\" ] || { mv \"$D/core.json\" \"$D/core.bak\"; mkdir \"$D/core.json\"; }";
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, hook), |_| {}))]).await;
        x.running_holder("aa").await;
        let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("core.json"), "{e:?}");
        assert_eq!(x.right().as_deref(), Some("aa"));
        x.intact("aa").await;
        std::fs::remove_dir(x.d.join("core.json")).unwrap();
        std::fs::rename(x.d.join("core.bak"), x.d.join("core.json")).unwrap();
        File::create(x.d.join("ok")).unwrap();
        assert_eq!(x.uninstall("aa", Settings::Delete, false).await, None);
        x.gone().await;
        x.fin().await;
    }

    // `current` не удалить: право уже стёрто (B22, R018), модуль в реестре и свободен, повтор
    // проходит. Мутации: отказ проглочен → модуля нет; `forget` позже → право цело — красный.
    #[tokio::test]
    async fn uninstall_current_failure_keeps_entry() {
        let hook = "[ -e \"$D/ok\" ] || { rm \"$D/mods/aa/current\"; mkdir \"$D/mods/aa/current\"; }";
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, hook), |_| {}))]).await;
        x.running_holder("aa").await;
        let e = x.uninstall("aa", Settings::Keep, false).await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("mods/aa/current"), "{e:?}");
        assert_eq!((x.right(), x.has("mods/aa/1.0/run.sh")), (None, true));
        std::fs::remove_dir(x.d.join("mods/aa/current")).unwrap();
        std::os::unix::fs::symlink("1.0", x.d.join("mods/aa/current")).unwrap();
        x.intact("aa").await;
        File::create(x.d.join("ok")).unwrap();
        assert_eq!(x.uninstall("aa", Settings::Keep, false).await, None);
        x.gone().await;
        x.fin().await;
    }

    // Ядро останавливается посреди удаления, хук уже прошёл: операция доходит до конца, иначе
    // удалённый модуль числился бы отказом. Мутация: `Closed` от `retire` — отказ → каталог на
    // месте, красный.
    #[tokio::test]
    async fn uninstall_finishes_while_core_stops() {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook("exit 0", "echo hook > \"$D/at\""), |_| {}))]).await;
        x.until("aa", ModuleState::Stopped).await;
        // Снос меток ждёт конца создания.
        let flight = x.w.ndms.creation_flight().await;
        x.inst.uninstall("aa", Settings::Keep, false).await.unwrap();
        assert_eq!(x.line("at").await, "hook");
        // Хук кончился, и владелец уже ответил установщику.
        while x.m.pid("aa").is_some() {
            tokio::task::yield_now().await;
        }
        let (i, m) = (x.inst.clone().shutdown(), x.m.clone().shutdown());
        assert_eq!(x.inst.uninstall("aa", Settings::Keep, false).await, Err(Refused::Closed));
        drop(flight);
        tokio::join!(i, m);
        assert_eq!((x.inst.view().errors.len(), x.has("mods/aa"), x.removals()), (0, false, 1));
    }

    fn server() -> crate::Server {
        crate::Server::spawn(|rx| async move {
            let _ = rx.await;
            Ok(())
        })
    }

    // Хук и модуль глухи к SIGTERM: команда — обоим сразу, SIGKILL обоих — через один `STOP_BOUND`.
    // Мутации: ждать установщик, потом звать `modules.shutdown()` → модули не закрыты, висит;
    // наоборот → установщик не закрыт, красный.
    #[tokio::test(start_paused = true)]
    async fn halt_stops_installer_and_modules_together() {
        let h = hold();
        let deaf = |f: &str| format!("trap '' TERM; echo $$ > \"$D/{f}\"; while :; do sleep 1000; done");
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook("exit 0", &deaf("at")), |_| {})), Found::Ok(put(d, "bb", &deaf("mods/bb/current/up"), |_| {}))]).await;
        x.line("mods/bb/current/up").await;
        x.until("aa", ModuleState::Stopped).await;
        x.inst.uninstall("aa", Settings::Keep, false).await.unwrap();
        x.line("at").await;
        let pids = ["aa", "bb"].map(|n| x.m.pid(n).unwrap());
        let sock = x.d.join("core.sock");
        let t0 = Instant::now();
        let halted = crate::halt(&x.w.bus, (server(), "HTTP"), x.inst.clone(), x.m.clone(), server(), &sock);
        let (r, ()) = tokio::join!(halted, async {
            tokio::task::yield_now().await;
            assert_eq!(x.inst.uninstall("bb", Settings::Keep, false).await, Err(Refused::Closed));
            assert_eq!(x.m.claim("bb").await.err(), Some(ActionError::Closed));
            tokio::time::advance(STOP_BOUND).await;
        });
        assert_eq!((r, t0.elapsed()), (Ok(()), STOP_BOUND));
        assert_eq!(pids.map(alive), [false, false]);
        assert!(x.has("mods/aa/current/run.sh"));
        drop(h);
    }

    // Не кончаются ни операция, ни модуль: окно одно на обоих, предупреждение — о каждом.
    // Мутация: два `timeout` по очереди → два окна, красный.
    #[tokio::test(start_paused = true)]
    async fn halt_waits_installer_and_modules_in_one_window() {
        let inst = Installer::idle(disk::empty_catalog());
        *lock(&inst.0.hand) = Some(Hand { tx: mpsc::unbounded_channel().0, task: tokio::spawn(std::future::pending()) });
        crate::log::take_lines();
        let t0 = Instant::now();
        let r = crate::halt(&Bus::new("x".into()), (server(), "HTTP"), inst, Modules::stuck(), server(), Path::new("/nonexistent/core.sock")).await;
        assert_eq!((r, t0.elapsed()), (Ok(()), crate::MODULES_DOWN_BOUND));
        let warns: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ")).collect();
        assert!(matches!(&warns[..], [a, b] if a.contains("операция над модулем") && b.contains("модули не вышли")), "{warns:?}");
    }

    // В1. Мутации: без отбора по `ARCH` → `cc` в ответе; `installed` всегда `true`; `errors` не
    // отдаётся → красный.
    #[tokio::test]
    async fn catalog_route_shape() {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook("exit 0", "exit 1"), |_| {}))]).await;
        let row = |n: &str, req: Value, installed: bool| {
            json!({"name": n, "title": {"ru": format!("М {n}"), "en": n}, "description": {"ru": "о", "en": "d"}, "requires": req, "size": 7, "unpackedSize": 9, "installed": installed})
        };
        let modules = |aa: bool| json!([row("aa", json!([]), aa), row("bb", json!(["aa"]), false)]);
        assert_eq!(x.call("GET", "/api/modules/catalog", "").await, (200, json!({"modules": modules(true), "errors": {}})));
        let e = x.uninstall("aa", Settings::Keep, false).await.unwrap();
        let want = json!({"modules": modules(true), "errors": {"aa": {"code": "hook_failed", "message": e.message}}});
        assert_eq!(x.call("GET", "/api/modules/catalog", "").await, (200, want));
        assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
        assert_eq!(x.call("GET", "/api/modules/catalog", "").await, (200, json!({"modules": modules(false), "errors": {}})));
        x.fin().await;
    }
}
