//! Задача-владелец модуля (MODULES.md §4): процесс, stderr, сроки, коды выхода, ожидание
//! зависимостей. Состояние модуля меняет только она; каждая смена — `module.changed` на шине.
//! Сроков, кроме трёх границ (`READY_BOUND`, `HOOK_BOUND`, `STOP_BOUND`), нет; перезапуск — один и сразу;
//! запуск по уже выполненной зависимости — один на каждую (`spent`), дальше — по её событиям.
//!
//! Выход процесса узнаётся по SIGCHLD и `waitid(WNOWAIT)` — без подбора. Подбор и снятие pid
//! из реестра — под одним замком (`reap`): номер, выданный заново после подбора, опознание
//! на `core.sock` не пройдёт. SIGKILL уходит до подбора и группе, и лидеру (он мог сменить
//! группу): зомби-лидер держит номер, и `kill` не попадёт в чужие процесс и группу.

mod run;
mod prior;
mod launch;
mod deps;
mod commands;
mod events;
mod hooks;

use run::*;
pub(super) use prior::{broken, run_path};
pub(super) use crate::sys::{lines::text, process::{ended, kill}};
use prior::*;
use hooks::*;

use std::os::fd::OwnedFd;
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::process::{Child, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_proto::events::{CoreEvent, Dep, DepKind, ModuleState};
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;
use awgm_proto::{CORE_SOCK_FILE, check_sock_len, env, exit, module_run_dir};
use serde_json::json;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout};

use super::reason::{ended_reason, wrong_contract_reason};
use super::{ActionError, Boot, Env, Found, HookError, Installed, NO_KMOD, Paths, Reason, ReasonCode, Registry, Shared, Slot, lock, orphan, released, sock_path, wrong_contract};
use crate::bus::{Bus, Event};
use crate::{log, sys::{flock, lines::Lines}};
use crate::tunnel::record::TunnelId;
use crate::tunnel::supervisor::Tunnels;

/// Срок от запуска до `POST /ready`.
pub const READY_BOUND: Duration = Duration::from_secs(60);
/// Срок хука удаления (`bin uninstall`) и `bin release` от запуска до SIGTERM.
pub const HOOK_BOUND: Duration = Duration::from_secs(60);
/// Срок от SIGTERM до SIGKILL группе и процессу.
pub const STOP_BOUND: Duration = Duration::from_secs(5);
/// Строк stderr в памяти (П9).
pub const STDERR_TAIL: usize = 50;
pub use crate::sys::lines::LINE_MAX as STDERR_LINE_MAX;

pub(crate) enum Cmd {
    Ready(oneshot::Sender<()>),
    Blocked(Dep, oneshot::Sender<()>),
    Start(oneshot::Sender<Result<(), ActionError>>),
    Reset(oneshot::Sender<Result<(), ActionError>>),
    Stop(oneshot::Sender<Result<(), ActionError>>),
    /// Процесса нет и не будет: `Shared::claimed` уже стоит (`Modules::claim`).
    Claim(oneshot::Sender<Result<(), ActionError>>),
    /// Хук удаления; шлёт только живой `Claim`.
    Hook(oneshot::Sender<Result<(), HookError>>, Option<ModuleName>),
    Shutdown,
    #[cfg(test)]
    Sync(oneshot::Sender<()>),
    #[cfg(test)]
    Hold(oneshot::Receiver<()>),
}

/// Чего ждёт модуль: в `waiting`, а `Missing` — в `failed`.
enum Wait {
    /// Модуля из `requires.modules` нет: `failed` (MODULES.md §3), пока его не поставят.
    Missing(ModuleName),
    /// `requires.modules`: первый из списка не в `running`.
    Requires(Dep),
    /// `POST /blocked` и выход с 69.
    Blocked(Dep),
}

#[derive(Clone, Copy)]
enum Why {
    Deadline,
    User,
    Shutdown,
}

/// Наша остановка: SIGTERM отправлен, `kill_at` — SIGKILL группе и процессу (`None` — уже).
struct Stop {
    kill_at: Option<Instant>,
    why: Why,
    /// Кто ждёт конца процесса («Остановить»).
    acks: Vec<oneshot::Sender<Result<(), ActionError>>>,
}

pub(crate) struct Owner {
    me: Installed,
    /// Запись модуля в реестре.
    slot: Arc<Slot>,
    /// Другие модули: их состояние.
    reg: Registry,
    paths: Arc<Paths>,
    bus: Bus,
    tunnels: Option<Tunnels>,
    /// `Boot::Held`: модуль всегда занят.
    held: bool,
    rx: mpsc::UnboundedReceiver<Cmd>,
    /// Без границы буфера: разбор — без ожиданий снаружи (проверка туннеля — в `checks`).
    tap: mpsc::UnboundedReceiver<Arc<Event>>,
    run: Option<Run>,
    wait: Option<Wait>,
    /// Проверки «туннель поднят»: итог — в цикл владельца. В полёте — одна на зависимость
    /// (`flying`): при молчащем NDMS события о туннеле проверок не копят.
    checks: JoinSet<(Dep, bool)>,
    flying: Vec<Check>,
    /// Зависимости, по состоянию которых модуль уже запускали с последнего `ready` или
    /// «Запустить»: состояние «выполнена» его не устроило (ждёт, скажем, рукопожатия), второй
    /// такой запуск был бы горячим циклом. Событие о зависимости до `/blocked` снимает её одну.
    spent: Vec<Dep>,
    /// Текст последней строки `E ` этого запуска — причина выхода с 78.
    last_e: Option<String>,
    /// Прежний процесс, который не снялся: ожидание его конца и причина `failed` из-за него.
    gone: Option<oneshot::Receiver<()>>,
    left: Option<Reason>,
    closing: bool,
    /// Модуль кончился и ждёт `release`; внутри — остановки, ждущие его конца.
    owed: Option<Vec<oneshot::Sender<Result<(), ActionError>>>>,
    #[cfg(test)]
    syncs: Vec<oneshot::Sender<()>>,
    #[cfg(test)]
    hold: Option<oneshot::Receiver<()>>,
}

/// Что разбудило владельца, кроме команды.
enum Wake {
    Run(RunEv),
    Event(Arc<Event>),
    Check(Result<(Dep, bool), tokio::task::JoinError>),
    Gone,
}

/// Процесс, шина, проверка или конец прежнего процесса — что готово первым, без приоритета
/// между ними.
async fn wake(
    run: &mut Option<Run>,
    tap: &mut mpsc::UnboundedReceiver<Arc<Event>>,
    checks: &mut JoinSet<(Dep, bool)>,
    gone: &mut Option<oneshot::Receiver<()>>,
) -> Wake {
    tokio::select! {
        ev = next_run(run) => Wake::Run(ev),
        Some(e) = tap.recv() => Wake::Event(e),
        Some(r) = checks.join_next(), if !checks.is_empty() => Wake::Check(r),
        () = next_gone(gone) => Wake::Gone,
    }
}

async fn next_run(run: &mut Option<Run>) -> RunEv {
    match run {
        Some(r) => r.next().await,
        None => std::future::pending().await,
    }
}

impl Owner {
    pub(super) fn new(me: Installed, slot: Arc<Slot>, reg: Registry, env: &Env, rx: mpsc::UnboundedReceiver<Cmd>) -> Owner {
        Owner {
            me,
            slot,
            reg,
            paths: env.paths.clone(),
            bus: env.bus.clone(),
            tunnels: env.tunnels.clone(),
            held: env.boot == Boot::Held,
            rx,
            tap: env.bus.tap(),
            run: None,
            wait: None,
            checks: JoinSet::new(),
            flying: Vec::new(),
            spent: Vec::new(),
            last_e: None,
            gone: None,
            left: None,
            closing: false,
            owed: None,
            #[cfg(test)]
            syncs: Vec::new(),
            #[cfg(test)]
            hold: None,
        }
    }

    pub(crate) async fn run(mut self) {
        // Замок остаётся только от процесса, за которым не убрали: прежнее ядро его бросило.
        let left = self.lock_file().exists();
        let begin = !self.closed() && self.oust().await;
        if self.closed() || self.held && begin {
            self.set(ModuleState::Stopped, None);
        } else if begin {
            self.begin();
        }
        // Прежний процесс кончился, а новый не запустился: снять за ним больше некому.
        if left && self.run.is_none() && vacant(&self.lock_file()).is_ok() {
            self.owed = Some(Vec::new());
        }
        self.settle().await;
        while !(self.closing && self.run.is_none()) {
            #[cfg(test)]
            if let Some(h) = self.hold.take() {
                let _ = h.await;
            }
            tokio::select! {
                // Команды — первыми: `Shutdown`, отправленный до закрытия шины, разбирается
                // раньше выхода модуля, увидевшего конец потока событий (иначе код 75 дал бы
                // `failed` вместо `stopped`). Остальное — без приоритета (вложенный `select!`
                // выбирает случайно): ни поток событий шины не задерживает выход модуля и его
                // границы, ни поток stderr модуля — разбор шины (`tap` без границы рос бы).
                biased;
                // Все `Modules` брошены без `shutdown` — то же, что остановка.
                cmd = self.rx.recv(), if !self.closing => self.on_cmd(cmd.unwrap_or(Cmd::Shutdown)),
                w = wake(&mut self.run, &mut self.tap, &mut self.checks, &mut self.gone) => match w {
                    Wake::Run(ev) => self.on_run(ev),
                    Wake::Event(e) => self.on_event(&e),
                    Wake::Gone => {
                        // Итог — в причине.
                        let _ = self.prior();
                    }
                    Wake::Check(r) => {
                        // Паника проверки в выпуске — конец процесса (`panic = "abort"`).
                        if let Ok((dep, up)) = r {
                            self.checked(&dep, up);
                        }
                        #[cfg(test)]
                        if self.checks.is_empty() {
                            self.syncs.drain(..).for_each(|s| {
                                let _ = s.send(());
                            });
                        }
                    }
                },
            }
            self.settle().await;
        }
    }

    async fn settle(&mut self) {
        if let Some(waiters) = self.owed.take() {
            self.release().await;
            answer(waiters);
        }
    }

    /// Остановка вызвана: сам `Shutdown` может ещё стоять в очереди.
    fn closed(&self) -> bool {
        self.closing || self.reg.lock().closed
    }

    /// Модуль занят (`Modules::claim` или `Boot::Held`): не запускать.
    fn claimed(&self) -> bool {
        self.held || lock(&self.slot.sh).claimed
    }

    fn manifest(&self) -> Arc<Manifest> {
        self.me.manifest.clone()
    }

    pub(super) fn name(&self) -> &ModuleName {
        &self.me.manifest.name
    }

    fn sock(&self) -> PathBuf {
        sock_path(&self.paths.run, self.name())
    }

    fn data_file(&self) -> PathBuf {
        self.paths.data.join(format!("{}.json", self.name()))
    }

    /// `AWGM_RUN_DIR`: пустой перед каждым запуском, снимается после выхода.
    fn run_dir(&self) -> PathBuf {
        run_path(&self.paths, self.name())
    }

    /// Замок процесса модуля (`orphan`).
    fn lock_file(&self) -> PathBuf {
        lock_path(&self.paths, self.name())
    }

    fn state(&self) -> ModuleState {
        self.slot.state()
    }

    /// Смена состояния: `waiting_for` и `startable` — из `wait`; событие на шину.
    pub(super) fn set(&self, state: ModuleState, reason: Option<Reason>) {
        use ModuleState::*;
        let (waiting_for, startable) = match (state, &self.wait) {
            (Waiting, Some(Wait::Blocked(d))) => (Some(d.clone()), true),
            (Waiting, Some(Wait::Requires(d))) => (Some(d.clone()), false),
            (Stopped | Failed, _) => (None, true),
            _ => (None, false),
        };
        match (state, &reason) {
            (Failed, Some(r)) => log::error(format_args!("модуль {}: {}", self.name(), r.message)),
            (Running, _) => log::info(format_args!("модуль {}: работает", self.name())),
            (Stopped, _) => log::info(format_args!("модуль {}: остановлен", self.name())),
            _ => {}
        }
        {
            let mut s = lock(&self.slot.sh);
            s.state = state;
            s.reason = reason;
            s.waiting_for = waiting_for;
            s.startable = startable;
        }
        self.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: self.name().clone(), state }));
    }

    fn failed(&self, reason: Reason) {
        self.set(ModuleState::Failed, Some(reason));
    }

    pub(super) fn tidy(&self) {
        tidy(&self.paths, self.name());
    }
}

#[cfg(test)]
pub(crate) mod tests {
    mod registry;
    mod claim;
    mod broken;
    mod hook;
    mod release;
    mod lifecycle;
    mod prior;
    mod unverified;
    mod deps;
    mod foreign;
    mod output;
    use registry::*;
    use claim::*;
    use broken::*;
    use prior::*;
    use deps::*;
    use super::*;
    use crate::bus::Resource;
    use crate::data::CoreData;
    use crate::module::{Broken, HookError, ModuleInfo, Modules, ReadyError, Source};
    use crate::ndms::hooks::{Hook, HookKind};
    use crate::testutil::{FakeNdms, TmpDir};
    use crate::tunnel::observe::State;
    use crate::tunnel::record::{self, TunnelCreate};
    use crate::tunnel::world::World;
    use awgm_devkit::{executable, fifo};
    use awgm_proto::{CONTRACT, SUN_PATH_MAX};
    use awgm_proto::events::HookName;
    use awgm_proto::manifest::Foreign;
    use serde_json::Value;
    use std::collections::{BTreeMap, VecDeque};
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::process::ExitStatusExt;
    use ModuleState::*;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");
    /// Скрипт ждёт код выхода от теста (`say`).
    const WAIT_CMD: &str = r#"read c < "$AWGM_MODULE_DIR/cmd"; exit "$c""#;
    /// Скрипт сообщает свой pid (`up`), о SIGTERM — в `term`, и живёт дальше.
    const DEAF: &str = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
echo $$ > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;
    /// Скрипт сообщает свой pid (`up`) и живёт, пока его не убьют.
    const UP_SLEEP: &str = r#"echo $$ > "$AWGM_MODULE_DIR/up"; exec sleep 1000"#;

    /// Оставшийся от прошлого запуска процесс, глухой к SIGTERM.
    const DEAF_STRAY: &str = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM; echo 0; while :; do sleep 1000 & wait; done"#;

    /// Стенд с модулем, который уже отработал: `starting` → `stopped`.
    async fn mx_stopped(name: &str, body: &str) -> Mx {
        let mut x = mx(|d| vec![module(d, name, body)]).await;
        x.expect(name, ModuleState::Starting).await;
        x.expect(name, ModuleState::Stopped).await;
        x
    }

    /// Запущенный модуль доводится до `running`; вернуть его pid.
    async fn running(x: &mut Mx, name: &str) -> i32 {
        x.expect(name, ModuleState::Starting).await;
        let pid = x.up(name).await;
        x.ready(name).await;
        x.expect(name, ModuleState::Running).await;
        pid
    }

    /// `hello` снова ждёт зависимость после `count`-го запуска.
    async fn waiting_after(x: &mut Mx, count: usize) {
        x.expect("hello", ModuleState::Waiting).await;
        x.m.sync().await;
        assert_eq!((x.m.state("hello"), x.count("hello")), (Some(ModuleState::Waiting), count));
    }

    /// Дождаться выхода процесса, не подбирая его (подберёт владелец).
    pub(crate) fn await_exit(pid: i32) {
        // SAFETY: `siginfo_t` — POD; waitid с WNOWAIT ждёт выхода, не подбирая.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            assert_eq!(libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT), 0);
        }
    }

    /// Владелец `hello` без своей задачи: тест двигает его шаги сам. Второе — отправитель команд, держать живым.
    fn bare_owner(x: &Mx) -> (Owner, mpsc::UnboundedSender<Cmd>) {
        let me = module(&x.d, "hello", "exit 0");
        let slot = Arc::new(Slot::new(Found::Ok(me.clone())));
        let (tx, rx) = mpsc::unbounded_channel();
        let env = Env { paths: Arc::new(paths(&x.d)), bus: x.w.bus.clone(), tunnels: Some(x.t.clone()), boot: Boot::Run };
        (Owner::new(me, slot, x.reg.clone(), &env, rx), tx)
    }

    /// Модуль-скрипт `<d>/<name>/run.sh`: первая строка — запись в счётчик запусков `count`;
    /// в каталоге FIFO `up` (скрипт → тест) и `cmd` (тест → скрипт). `release` (зовётся только у
    /// модуля с полем `release`) в счётчик не идёт: строка в `released`, затем `release.sh` из того же каталога, если он есть, и выход 0.
    pub(crate) fn module(d: &Path, name: &str, body: &str) -> Installed {
        let dir = d.join(name);
        let release = r#"if [ "$1" = release ]; then
echo release >> "$AWGM_MODULE_DIR/released"
[ -f "$AWGM_MODULE_DIR/release.sh" ] && . "$AWGM_MODULE_DIR/release.sh"
exit 0
fi"#;
        executable(&dir.join("run.sh"), &format!("#!/bin/sh\n{release}\necho run >> \"$AWGM_MODULE_DIR/count\"\n{body}\n"));
        fifo(&dir.join("up"));
        fifo(&dir.join("cmd"));
        let mut m = crate::grant::manifest(&[]);
        m.name = name.parse().unwrap();
        m.bin = "run.sh".into();
        Installed { manifest: Arc::new(m), dir, source: Source::Disk, bare: false }
    }

    pub(crate) fn edit(i: Installed, f: impl FnOnce(&mut Manifest)) -> Installed {
        let mut m = Manifest::clone(&i.manifest);
        f(&mut m);
        Installed { manifest: Arc::new(m), ..i }
    }

    fn paths(d: &Path) -> Paths {
        Paths { run: d.join("run"), data: d.join("data"), fetch: d.join("awgm-fetch") }
    }

    struct Mx {
        f: FakeNdms,
        d: TmpDir,
        w: World,
        t: Tunnels,
        m: Modules,
        reg: Registry,
        tap: mpsc::UnboundedReceiver<Arc<Event>>,
        /// Смены других модулей, прочитанные `next`.
        seen: VecDeque<(ModuleName, ModuleState)>,
        /// `up` и `cmd` модулей, открытые на чтение и запись до конца теста: строка в FIFO не
        /// пропадёт. Иначе копия конца, на миг живущая в чужом `fork` параллельного теста,
        /// открывала бы FIFO без настоящей второй стороны — и та ждала бы вечно.
        fifos: Vec<std::fs::File>,
        _hooks: mpsc::Sender<Hook>,
    }

    fn fifos(m: &Installed) -> [std::fs::File; 2] {
        ["up", "cmd"].map(|f| std::fs::OpenOptions::new().read(true).write(true).open(m.dir.join(f)).unwrap())
    }

    /// Мир на `FakeNdms`, туннели и модули; `seed` — `core.json` до старта.
    async fn mx_on(f: FakeNdms, d: TmpDir, seed: Option<Value>, p: Paths, mods: Vec<Installed>) -> Mx {
        let (w, hooks, t) = crate::testutil::tunnels_on(&f, &d, seed).await;
        let tap = w.bus.tap();
        let fifos = mods.iter().flat_map(fifos).collect();
        let reg = Registry::of(mods);
        let m = crate::module::spawn(reg.clone(), p, w.bus.clone(), Some(t.clone()), Boot::Run);
        Mx { f, d, w, t, m, reg, tap, seen: VecDeque::new(), fifos, _hooks: hooks }
    }

    /// Запуск `hello` ждёт прежний процесс, а тот уже получил SIGTERM.
    async fn heard_term(x: &mut Mx) {
        let term = read_fifo(x.d.join("hello/term"));
        x.expect("hello", Starting).await;
        assert_eq!(term.await, "t\n");
    }

    async fn mx(mods: impl FnOnce(&Path) -> Vec<Installed>) -> Mx {
        let d = TmpDir::new("mod");
        let mods = mods(&d);
        let p = paths(&d);
        mx_on(FakeNdms::start(KN1810).await, d, None, p, mods).await
    }

    /// Модуль `hello` из `body` и FIFO `term`: в него тело пишет о SIGTERM.
    async fn mx_term(body: &str) -> Mx {
        mx(|d| {
            let m = module(d, "hello", body);
            fifo(&d.join("hello/term"));
            vec![m]
        })
        .await
    }

    impl Mx {
        fn adopt(&mut self, i: Installed) -> Result<(), ActionError> {
            self.fifos.extend(fifos(&i));
            self.m.adopt(Found::Ok(i))
        }

        /// Следующая смена состояния модуля `name` по событию `module.changed`.
        pub(super) async fn next(&mut self, name: &str) -> ModuleState {
            if let Some(i) = self.seen.iter().position(|(n, _)| n.as_str() == name) {
                return self.seen.remove(i).unwrap().1;
            }
            loop {
                let e = self.tap.recv().await.unwrap();
                if let Event::Core(CoreEvent::ModuleChanged { name: n, state }) = &*e {
                    if n.as_str() == name {
                        return *state;
                    }
                    self.seen.push_back((n.clone(), *state));
                }
            }
        }

        /// Следующая смена — `want`; иначе падение с причиной и хвостом stderr.
        async fn expect(&mut self, name: &str, want: ModuleState) {
            let got = self.next(name).await;
            if got != want {
                let i = self.info(name);
                panic!("{name}: {got:?} вместо {want:?}; причина {:?}; хвост {:?}", i.reason, i.stderr_tail);
            }
        }

        fn count(&self, name: &str) -> usize {
            std::fs::read_to_string(self.d.join(name).join("count")).map_or(0, |s| s.lines().count())
        }

        async fn ready(&self, name: &str) {
            self.m.ready(&name.parse().unwrap(), crate::VERSION, CONTRACT).await.unwrap();
        }

        async fn blocked(&self, name: &str, kind: DepKind, id: &str) {
            self.m.blocked(&name.parse().unwrap(), Dep { kind, id: id.into() }).await;
        }

        /// Код выхода скрипту, ждущему `cmd`.
        async fn say(&self, name: &str, code: &str) {
            let p = self.d.join(name).join("cmd");
            let code = format!("{code}\n");
            tokio::task::spawn_blocking(move || std::fs::write(p, code).unwrap()).await.unwrap();
        }

        /// Строка из `up` (pid); чтение в `spawn_blocking` держит приостановленные часы.
        pub(super) async fn up(&self, name: &str) -> i32 {
            let p = self.d.join(name).join("up");
            let line = tokio::task::spawn_blocking(move || {
                let mut s = String::new();
                std::io::BufRead::read_line(&mut std::io::BufReader::new(std::fs::File::open(p).unwrap()), &mut s).unwrap();
                s
            });
            line.await.unwrap().trim().parse().unwrap()
        }

        fn info(&self, name: &str) -> ModuleInfo {
            self.m.list().into_iter().find(|i| i.name.as_str() == name).unwrap()
        }

        fn reason(&self, name: &str) -> String {
            self.info(name).reason.map_or_else(String::new, |r| r.message)
        }

        fn publish(&self, e: CoreEvent) {
            self.w.bus.publish(Event::Core(e));
        }

        async fn fin(self) {
            self.m.shutdown().await;
        }
    }

    async fn read_fifo(p: PathBuf) -> String {
        tokio::task::spawn_blocking(move || std::fs::read_to_string(p).unwrap()).await.unwrap()
    }

    pub(crate) fn alive(pid: i32) -> bool {
        // SAFETY: kill(2) с сигналом 0 — только проверка существования.
        unsafe { libc::kill(pid, 0) == 0 }
    }

    /// Ждать конца чужого (не своего ребёнка) процесса: pidfd читаем, когда процесс вышел.
    pub(crate) async fn wait_dead(pid: i32) {
        tokio::task::spawn_blocking(move || {
            // SAFETY: системный вызов без указателей.
            let fd = unsafe { libc::syscall(libc::SYS_pidfd_open, pid, 0) } as libc::c_int;
            if fd < 0 {
                return;
            }
            let mut p = libc::pollfd { fd, events: libc::POLLIN, revents: 0 };
            // SAFETY: один живой `pollfd`, затем закрытие своего дескриптора.
            unsafe {
                libc::poll(&mut p, 1, -1);
                libc::close(fd);
            }
        })
        .await
        .unwrap();
    }

    /// Удержание приостановленных часов: пока задача в полёте, рантайм их сам не переводит.
    /// Срок — предохранитель: сломанный код доходит до своих сроков и роняет тест, а не вешает его.
    pub(crate) fn hold() -> std::sync::mpsc::Sender<()> {
        let (tx, rx) = std::sync::mpsc::channel::<()>();
        tokio::task::spawn_blocking(move || {
            let _ = rx.recv_timeout(Duration::from_secs(60));
        });
        tx
    }

    fn mode(p: &Path) -> u32 {
        std::fs::metadata(p).unwrap().permissions().mode() & 0o7777
    }

    fn req(n: &str) -> Vec<ModuleName> {
        vec![n.parse().unwrap()]
    }

    /// Скрипт: обычный запуск — `run`, хук удаления — `hook`.
    pub(crate) fn with_hook(run: &str, hook: &str) -> String {
        format!("if [ \"$1\" = uninstall ]; then\n{hook}\nexit 0\nfi\n{run}")
    }
}
