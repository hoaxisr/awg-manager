//! Задача-владелец модуля (MODULES.md §4): процесс, stderr, сроки, коды выхода, ожидание
//! зависимостей. Состояние модуля меняет только она; каждая смена — `module.changed` на шине.
//! Сроков, кроме трёх границ (`READY_BOUND`, `HOOK_BOUND`, `STOP_BOUND`), нет; перезапуск — один и сразу;
//! запуск по уже выполненной зависимости — один на каждую (`spent`), дальше — по её событиям.
//!
//! Выход процесса узнаётся по SIGCHLD и `waitid(WNOWAIT)` — без подбора. Подбор и снятие pid
//! из реестра — под одним замком (`reap`): номер, выданный заново после подбора, опознание
//! на `core.sock` не пройдёт. SIGKILL уходит до подбора и группе, и лидеру (он мог сменить
//! группу): зомби-лидер держит номер, и `kill` не попадёт в чужие процесс и группу.

use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::process::{Child, ExitStatus, Stdio};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_proto::events::{CoreEvent, Dep, DepKind, ModuleState};
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;
use awgm_proto::{CORE_SOCK_FILE, check_sock_len, env, exit, module_run_dir};
use tokio::net::unix::pipe;
use tokio::signal::unix::{Signal, SignalKind, signal};
use tokio::sync::{mpsc, oneshot};
use tokio::task::JoinSet;
use tokio::time::{Instant, sleep_until, timeout};

use super::{ActionError, Boot, Env, Found, HookError, Installed, NO_KMOD, Paths, Registry, Shared, Slot, lock, orphan, released, sock_path, wrong_contract};
use crate::bus::{Bus, Event};
use crate::log;
use crate::tunnel::record::TunnelId;
use crate::tunnel::supervisor::Tunnels;

/// Срок от запуска до `POST /ready`.
pub const READY_BOUND: Duration = Duration::from_secs(60);
/// Срок хука удаления (`bin uninstall`) от запуска до SIGTERM.
pub const HOOK_BOUND: Duration = Duration::from_secs(60);
/// Срок от SIGTERM до SIGKILL группе и процессу.
pub const STOP_BOUND: Duration = Duration::from_secs(5);
/// Строк stderr в памяти (П9).
pub const STDERR_TAIL: usize = 50;
/// Строка stderr длиннее режется, остаток до `\n` отбрасывается.
pub const STDERR_LINE_MAX: usize = 4096;

pub(crate) enum Cmd {
    Ready(oneshot::Sender<()>),
    Blocked(Dep, oneshot::Sender<()>),
    Start(oneshot::Sender<Result<(), ActionError>>),
    Reset(oneshot::Sender<Result<(), ActionError>>),
    Stop(oneshot::Sender<Result<(), ActionError>>),
    /// Процесса нет и не будет: `Shared::claimed` уже стоит (`Modules::claim`).
    Claim(oneshot::Sender<Result<(), ActionError>>),
    /// Хук удаления; шлёт только живой `Claim`.
    Hook(oneshot::Sender<Result<(), HookError>>),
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

/// Процесс модуля этого запуска или хук его удаления.
struct Run {
    child: Child,
    pid: i32,
    chld: Signal,
    err: pipe::Receiver,
    err_open: bool,
    /// Недочитанная строка stderr; `skip` — строка уже отрезана, ждём `\n`.
    line: Vec<u8>,
    skip: bool,
    ready: bool,
    deadline: Option<Instant>,
    stop: Option<Stop>,
    /// `POST /blocked` этого запуска и чем зависимость уже выполнена (`None` — ещё нет).
    blocked: Option<(Dep, Option<Met>)>,
    /// Хук удаления и кто ждёт его итога; `None` — сам модуль. Состояния модуля хук не меняет:
    /// `/ready` от него не считается, `/blocked` и код 69 до ожидания не доходят (`on_exit`).
    hook: Option<Vec<oneshot::Sender<Result<(), HookError>>>>,
}

/// Чем выполнена зависимость.
#[derive(Clone, Copy, PartialEq)]
enum Met {
    /// Прочитанным на `POST /blocked` состоянием: запуск по нему — один на зависимость (`Owner::spent`).
    State,
    /// Событием о ней.
    Event,
}

/// Проверка «туннель поднят» в полёте.
struct Check {
    dep: Dep,
    by: Met,
    /// Повод, пришедший за время полёта: ответ мог быть прочитан до него — проверить ещё раз.
    again: Option<Met>,
}

enum RunEv {
    Chld,
    Stderr,
    Deadline,
    Kill,
}

impl Run {
    async fn next(&mut self) -> RunEv {
        let now = Instant::now();
        let (deadline, kill) = (self.deadline, self.stop.as_ref().and_then(|s| s.kill_at));
        tokio::select! {
            _ = self.chld.recv() => RunEv::Chld,
            _ = self.err.readable(), if self.err_open => RunEv::Stderr,
            _ = sleep_until(deadline.unwrap_or(now)), if deadline.is_some() => RunEv::Deadline,
            _ = sleep_until(kill.unwrap_or(now)), if kill.is_some() => RunEv::Kill,
        }
    }

    /// Полные строки из куска stderr; строка не длиннее `STDERR_LINE_MAX`.
    fn feed(&mut self, mut b: &[u8]) -> Vec<String> {
        let mut out = Vec::new();
        while !b.is_empty() {
            let nl = b.iter().position(|&c| c == b'\n');
            let (seg, end) = match nl {
                Some(i) => (&b[..i], true),
                None => (b, false),
            };
            b = nl.map_or(&[][..], |i| &b[i + 1..]);
            if self.skip {
                self.skip = !end;
                continue;
            }
            let room = STDERR_LINE_MAX - self.line.len();
            self.line.extend_from_slice(&seg[..seg.len().min(room)]);
            if seg.len() > room || end {
                out.push(text(std::mem::take(&mut self.line)));
                self.skip = seg.len() > room && !end;
            }
        }
        out
    }

    /// После выхода лидера: всё, что он записал, уже в трубе — дочитать без ожидания (не
    /// больше, чем в трубе сейчас: сбежавший из группы писатель не задержит), и хвост без `\n`.
    fn drain(&mut self) -> Vec<String> {
        let mut out = Vec::new();
        let mut left = if self.err_open { buffered(&self.err) } else { 0 };
        let mut buf = [0u8; STDERR_LINE_MAX];
        while left > 0 {
            // `try_read` tokio отвечает `WouldBlock` по кэшу готовности, не спросив ядро: байты
            // в трубе уже есть, читаем дескриптор напрямую (он неблокирующий).
            let want = left.min(STDERR_LINE_MAX);
            // SAFETY: запись не больше `want` байт в живой `buf`; дескриптор жив (`self.err`).
            let n = unsafe { libc::read(self.err.as_raw_fd(), buf.as_mut_ptr().cast(), want) };
            let Ok(n @ 1..) = usize::try_from(n) else { break };
            left -= n.min(left);
            out.extend(self.feed(&buf[..n]));
        }
        if !self.skip && !self.line.is_empty() {
            out.push(text(std::mem::take(&mut self.line)));
        }
        out
    }
}

fn push_tail(tail: &mut std::collections::VecDeque<String>, line: String) {
    if tail.len() == STDERR_TAIL {
        tail.pop_front();
    }
    tail.push_back(line);
}

/// Байты строки — текст с заменой не-UTF-8; замена может удлинить строку, граница — по
/// символу.
pub(super) fn text(b: Vec<u8>) -> String {
    let mut s = String::from_utf8_lossy(&b).into_owned();
    let mut n = s.len().min(STDERR_LINE_MAX);
    while !s.is_char_boundary(n) {
        n -= 1;
    }
    s.truncate(n);
    s
}

/// Байт в трубе сейчас (`FIONREAD`); отказ — 0.
fn buffered(r: &pipe::Receiver) -> usize {
    let mut n: libc::c_int = 0;
    // SAFETY: FIONREAD пишет один `int` по переданному указателю; дескриптор жив (`r`).
    let rc = unsafe { libc::ioctl(r.as_raw_fd(), libc::FIONREAD, &mut n) };
    if rc == 0 { usize::try_from(n).unwrap_or(0) } else { 0 }
}

/// Процесс вышел (зомби) — без подбора. Отказ `waitid` (процесса нет среди детей) — тоже
/// «вышел»: дальше `reap` даст статус или его отсутствие.
fn exited(pid: i32) -> bool {
    // SAFETY: `siginfo_t` — POD, нули — допустимое значение; ядро заполняет его в `waitid`.
    let mut info: libc::siginfo_t = unsafe { std::mem::zeroed() };
    // SAFETY: указатель на живой `info`; WNOWAIT оставляет процесс неподобранным.
    let rc = unsafe { libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOHANG | libc::WNOWAIT) };
    // SAFETY: после успешного `waitid` поле `si_pid` определено (0 — состояние не менялось).
    rc != 0 || unsafe { info.si_pid() } != 0
}

/// Подбор процесса и снятие pid из реестра — под одним замком: между ними `Modules::pid`
/// не прочитает номер, который ядро могло выдать заново.
fn reap(child: &mut Child, sh: &Mutex<Shared>) -> Option<ExitStatus> {
    let mut s = lock(sh);
    s.pid = None;
    child.try_wait().ok().flatten()
}

/// `target` > 0 — процесс, < 0 — группа.
pub(super) fn kill(target: i32, sig: libc::c_int) {
    // SAFETY: kill(2) без указателей; ESRCH (процесса или группы уже нет) — не ошибка.
    unsafe { libc::kill(target, sig) };
}

/// Чем кончился процесс, кроме кода 0: текст причины.
pub(super) fn ended(status: Option<ExitStatus>) -> String {
    match (status.and_then(|s| s.code()), status.and_then(|s| s.signal())) {
        (Some(c), _) => format!("код {c}"),
        (None, Some(s)) => format!("сигнал {s}"),
        (None, None) => "статус выхода не получен".to_owned(),
    }
}

/// Причина `failed`: прежний процесс держит замок и после SIGKILL.
fn survived(pid: i32) -> String {
    format!("прежний процесс компонента (pid {pid}) не завершился")
}

/// Почему прежнего процесса нельзя считать вышедшим. Файлы его тогда не трогаются, и второй
/// экземпляр не запускается.
#[derive(Debug)]
enum Left {
    /// Держит замок.
    Pid(i32),
    /// Узнать не вышло: отказ системы.
    Unknown(String),
}

impl Left {
    fn unknown(f: &Path, e: std::io::Error) -> Left {
        Left::Unknown(format!("не проверить, жив ли прежний процесс компонента: {}: {e}", f.display()))
    }

    /// Причина `failed`.
    fn reason(&self) -> String {
        match self {
            Left::Pid(pid) => survived(*pid),
            Left::Unknown(why) => why.clone(),
        }
    }

    /// Ответ на действие.
    fn refusal(self, state: ModuleState) -> ActionError {
        match self {
            Left::Pid(pid) => ActionError::Prior(state, survived(pid)),
            Left::Unknown(why) => ActionError::Io(why),
        }
    }
}

/// Замок никто не держит.
fn vacant(lock_file: &Path) -> Result<(), Left> {
    match orphan::holder(lock_file) {
        Ok(None) => Ok(()),
        Ok(Some(pid)) => Err(Left::Pid(pid)),
        Err(e) => Err(Left::unknown(lock_file, e)),
    }
}

/// `vacant`, и группа, оставшаяся без лидера, снята.
fn swept(lock_file: &Path) -> Result<(), Left> {
    vacant(lock_file)?;
    orphan::sweep(lock_file).map_err(|e| Left::unknown(lock_file, e))
}

/// Причина `failed` вместо `survived`, когда того процесса не стало.
const PRIOR_GONE: &str = "прежний процесс компонента завершился, компонент можно запустить";

/// Конец процесса, пережившего SIGKILL. Нет ожидания или оно уже сработало — не кончается.
async fn next_gone(gone: &mut Option<oneshot::Receiver<()>>) {
    match gone {
        Some(g) if !g.is_terminated() => drop(g.await),
        _ => std::future::pending().await,
    }
}

/// Ожидание конца держателя: прежнее, пока оно идёт, — второе завело бы ещё поток и файл.
fn waiting<'a>(gone: &'a mut Option<oneshot::Receiver<()>>, lock_file: &Path) -> std::io::Result<&'a mut oneshot::Receiver<()>> {
    if gone.as_mut().is_some_and(|g| g.try_recv() != Err(oneshot::error::TryRecvError::Empty)) {
        *gone = None;
    }
    Ok(match gone {
        Some(g) => g,
        None => gone.insert(orphan::released(lock_file)?),
    })
}

pub(super) fn run_path(paths: &Paths, name: &ModuleName) -> PathBuf {
    paths.run.join(module_run_dir(name))
}

fn lock_path(paths: &Paths, name: &ModuleName) -> PathBuf {
    paths.run.join(format!("mod-{name}.lock"))
}

/// Файлы вышедшего процесса: своего и прежнего ядра.
fn tidy(paths: &Paths, name: &ModuleName) {
    // Упавший модуль оставил бы свой сокет; замок уже снят вместе с процессом.
    for f in [sock_path(&paths.run, name), lock_path(paths, name)] {
        if let Err(e) = std::fs::remove_file(&f)
            && e.kind() != std::io::ErrorKind::NotFound
        {
            log::warn(format_args!("{}: {e}", f.display()));
        }
    }
    // Рабочий каталог — tmpfs: конфиги исполнителей (в них секреты) модуль не переживают.
    let run_dir = run_path(paths, name);
    if let Err(e) = std::fs::remove_dir_all(&run_dir)
        && e.kind() != std::io::ErrorKind::NotFound
    {
        log::warn(format_args!("{}: {e}", run_dir.display()));
    }
}

/// Процесса модуля от прежнего ядра нет, и снято то, что от него осталось: группа и файлы.
fn prior(paths: &Paths, name: &ModuleName) -> Result<(), Left> {
    swept(&lock_path(paths, name))?;
    tidy(paths, name);
    Ok(())
}

/// Остановка прежнего процесса по тем же правилам, что своего: SIGTERM, через `STOP_BOUND`
/// SIGKILL группе и процессу. `Err(Pid)` — замок держат и после этого; конца ждёт `gone`. Ждать
/// нечем — и сигнал не шлётся: срока на выход процесс не получил бы.
async fn evict(paths: &Paths, name: &ModuleName, pid: i32, gone: &mut Option<oneshot::Receiver<()>>) -> Result<(), Left> {
    let f = lock_path(paths, name);
    // Ожидание — раньше сигнала: замок открыт, пока файл точно тот же.
    let gone = waiting(gone, &f).map_err(|e| Left::unknown(&f, e))?;
    log::warn(format_args!("модуль {name}: остановка процесса {pid}, оставшегося от прежнего ядра"));
    kill(pid, libc::SIGTERM);
    if timeout(STOP_BOUND, &mut *gone).await.is_err() {
        kill(-pid, libc::SIGKILL);
        kill(pid, libc::SIGKILL);
        let _ = timeout(STOP_BOUND, &mut *gone).await;
    }
    // Исполнители, оставшиеся в группе.
    kill(-pid, libc::SIGKILL);
    vacant(&f)?;
    tidy(paths, name);
    Ok(())
}

/// Владелец модуля повреждённого или чужого контракта. Запускать нечего, но процесс прежнего ядра он снимает — на
/// старте и на каждое занятие — по тем же правилам, что у исправного: без него тот работал бы
/// без надзора со своими правилами и портами.
pub(super) async fn broken(slot: Arc<Slot>, reg: Registry, paths: Arc<Paths>, bus: Bus, mut rx: mpsc::UnboundedReceiver<Cmd>) {
    // Остановка ядра вызвана: сам `Shutdown` может ещё стоять в очереди.
    let closed = || reg.lock().closed;
    let mut gone = None;
    if !closed() {
        // Отказ — в причине.
        let _ = oust_broken(&slot, &paths, &bus, &mut gone).await;
    }
    loop {
        let cmd = tokio::select! {
            biased;
            cmd = rx.recv() => cmd,
            () = next_gone(&mut gone) => {
                broken_reason(&slot, &bus, prior(&paths, slot.name()).err().as_ref());
                continue;
            }
        };
        let Some(cmd) = cmd else { return };
        match cmd {
            Cmd::Start(r) | Cmd::Stop(r) | Cmd::Reset(r) => drop(r.send(Err(ActionError::Conflict(slot.state())))),
            // Просьба, которую уже не ждут, не исполняется.
            Cmd::Claim(r) if r.is_closed() => {}
            Cmd::Claim(r) => {
                let res = if closed() {
                    Err(ActionError::Closed)
                } else {
                    oust_broken(&slot, &paths, &bus, &mut gone).await.map_err(|l| l.refusal(slot.state()))
                };
                let _ = r.send(res);
            }
            Cmd::Hook(r) => {
                let why = if let Found::Foreign(_) = slot.found { wrong_contract() } else { "файлы компонента повреждены".to_owned() };
                hook_skipped(slot.name(), &why);
                drop(r.send(Ok(())));
            }
            Cmd::Ready(ack) | Cmd::Blocked(_, ack) => drop(ack.send(())),
            Cmd::Shutdown => return,
            #[cfg(test)]
            Cmd::Sync(ack) => drop(ack.send(())),
            #[cfg(test)]
            Cmd::Hold(h) => drop(h.await),
        }
    }
}

/// Отказ хука удаления — в журнал и вызвавшему.
fn hook_failed(name: &ModuleName, why: String) -> HookError {
    log::error(format_args!("модуль {name}: хук удаления: {why}"));
    HookError::Failed(why)
}

/// Хук запустить нечем: удаление идёт без него, остальные его шаги — как обычно (B14).
fn hook_skipped(name: &ModuleName, why: &str) {
    log::warn(format_args!("модуль {name}: хук удаления пропущен: {why}"));
}

/// `prior` повреждённого; живой процесс снимается.
async fn oust_broken(slot: &Slot, paths: &Paths, bus: &Bus, gone: &mut Option<oneshot::Receiver<()>>) -> Result<(), Left> {
    let res = match prior(paths, slot.name()) {
        // Иначе номер не наш (`holder`): сигнал слать нельзя.
        Err(Left::Pid(pid)) if pid > 1 => evict(paths, slot.name(), pid, gone).await,
        res => res,
    };
    if let Err(Left::Pid(_)) = res {
        // Ждать нечем — причину сменит следующее занятие.
        let _ = waiting(gone, &lock_path(paths, slot.name()));
    }
    broken_reason(slot, bus, res.as_ref().err());
    res
}

/// Причина повреждённого: рядом с повреждением — почему прежний процесс не снят.
fn broken_reason(slot: &Slot, bus: &Bus, left: Option<&Left>) {
    let broken = slot.found.reason().unwrap_or_default();
    let reason = match left {
        None => broken,
        Some(l) => format!("{broken}; {}", l.reason()),
    };
    if left.is_some() {
        log::error(format_args!("модуль {}: {reason}", slot.name()));
    }
    if lock(&slot.sh).reason.replace(reason.clone()) != Some(reason) {
        bus.publish(Event::Core(CoreEvent::ModuleChanged { name: slot.name().clone(), state: slot.state() }));
    }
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
    left: Option<String>,
    closing: bool,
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
            #[cfg(test)]
            syncs: Vec::new(),
            #[cfg(test)]
            hold: None,
        }
    }

    pub(crate) async fn run(mut self) {
        let begin = !self.closed() && self.oust().await;
        if self.closed() || self.held && begin {
            self.set(ModuleState::Stopped, None);
        } else if begin {
            self.begin();
        }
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

    fn name(&self) -> &ModuleName {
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

    /// Процесс модуля, переживший прежнее ядро (R009). Не вышел и после SIGKILL — `failed`:
    /// второго экземпляра не будет.
    /// `false` — запускать не надо: прежний процесс не вышел, ядро останавливается или за время
    /// ожидания модуль остановили (и, может быть, снова запустили).
    async fn oust(&mut self) -> bool {
        let pid = match self.prior() {
            Err(Left::Pid(pid)) if pid > 1 => pid,
            // Номер не наш (`holder`) или процесс не проверить: скажет `spawn_proc`.
            _ => return true,
        };
        self.set(ModuleState::Starting, None);
        if let Err(l) = evict(&self.paths, &self.me.manifest.name, pid, &mut self.gone).await {
            let why = self.stay(&l);
            self.failed(why);
        }
        // Команды, пришедшие за время ожидания. Остановка ядра среди них — раньше запуска.
        let cmds: Vec<Cmd> = std::iter::from_fn(|| self.rx.try_recv().ok()).collect();
        self.closing = cmds.iter().any(|c| matches!(c, Cmd::Shutdown));
        for cmd in cmds {
            match cmd {
                // Вторая просьба остановить: обе ждали одного процесса.
                Cmd::Stop(reply) if self.state() == ModuleState::Stopped => {
                    let _ = reply.send(Ok(()));
                }
                cmd => self.on_cmd(cmd),
            }
        }
        self.run.is_none() && self.state() == ModuleState::Starting
    }

    /// `prior`; причина `failed` из-за прежнего процесса говорит то, что есть сейчас. Другая
    /// причина остаётся.
    fn prior(&mut self) -> Result<(), Left> {
        let res = prior(&self.paths, self.name());
        let now = res.as_ref().map_or_else(Left::reason, |()| PRIOR_GONE.to_owned());
        let Some(was) = self.left.take() else { return res };
        let mut s = lock(&self.slot.sh);
        if s.reason.as_ref() == Some(&was) && was != now {
            s.reason = Some(now.clone());
            let state = s.state;
            drop(s);
            self.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: self.name().clone(), state }));
        }
        self.left = res.is_err().then_some(now);
        res
    }

    /// Прежний процесс мешает: ждать его конца; возвращает причину.
    fn stay(&mut self, l: &Left) -> String {
        if let Left::Pid(_) = l {
            // Ждать нечем — причину сменит следующий запуск или занятие.
            let _ = waiting(&mut self.gone, &lock_path(&self.paths, &self.me.manifest.name));
        }
        self.left = Some(l.reason());
        l.reason()
    }

    fn peer_state(&self, name: &str) -> Option<ModuleState> {
        self.reg.slot(name).map(|s| s.state())
    }

    fn state(&self) -> ModuleState {
        self.slot.state()
    }

    /// Смена состояния: `waiting_for` и `startable` — из `wait`; событие на шину.
    fn set(&self, state: ModuleState, reason: Option<String>) {
        use ModuleState::*;
        let (waiting_for, startable) = match (state, &self.wait) {
            (Waiting, Some(Wait::Blocked(d))) => (Some(d.clone()), true),
            (Waiting, Some(Wait::Requires(d))) => (Some(d.clone()), false),
            (Stopped | Failed, _) => (None, true),
            _ => (None, false),
        };
        if let (Failed, Some(r)) = (state, &reason) {
            log::error(format_args!("модуль {}: {r}", self.name()));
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

    fn failed(&self, reason: impl Into<String>) {
        self.set(ModuleState::Failed, Some(reason.into()));
    }

    /// Старт ядра и «Запустить» из `stopped`/`failed`: версия или контракт, `requires`, затем запуск.
    fn begin(&mut self) {
        let m = self.manifest();
        if !m.compatible(crate::VERSION) {
            // Модулю каталога причину даёт каталог выпуска (`http::module_out`).
            let why = m.name.is_third_party().then(wrong_contract);
            return self.set(ModuleState::Outdated, why);
        }
        // В6(а): до первого потребителя.
        if m.requires.kmod {
            return self.failed(NO_KMOD);
        }
        if let Some(x) = m.requires.modules.iter().find(|x| self.peer_state(x.as_str()).is_none()) {
            self.wait = Some(Wait::Missing(x.clone()));
            return self.failed(format!("нет компонента {x}"));
        }
        self.requires_or_launch();
    }

    /// Все `requires.modules` в `running` — запуск, иначе `waiting` на первом из остальных.
    fn requires_or_launch(&mut self) {
        let m = self.manifest();
        let Some(x) = m.requires.modules.iter().find(|x| self.peer_state(x.as_str()) != Some(ModuleState::Running)) else {
            return self.launch();
        };
        let dep = Dep { kind: DepKind::Module, id: x.to_string() };
        if !matches!(&self.wait, Some(Wait::Requires(d)) if *d == dep) {
            self.wait = Some(Wait::Requires(dep));
            self.set(ModuleState::Waiting, None);
        }
    }

    fn launch(&mut self) {
        self.launch_after(None);
    }

    /// `crash` — перезапуск после падения: хвост упавшего запуска остаётся (за ним — строка-
    /// разделитель), иначе хвост начинается заново. Граница хвоста общая — `STDERR_TAIL`.
    fn launch_after(&mut self, crash: Option<&str>) {
        self.wait = None;
        // Любой повод к запуску, опередивший в цикле владельца просьбу `claim`.
        if self.claimed() {
            return self.set(ModuleState::Stopped, None);
        }
        self.last_e = None;
        {
            let mut s = lock(&self.slot.sh);
            match crash {
                Some(how) => push_tail(&mut s.tail, format!("--- перезапуск после падения ({how}) ---")),
                None => s.tail.clear(),
            }
        }
        match self.spawn_proc(&[], READY_BOUND) {
            Ok(run) => {
                // Окно «процесс запущен, pid ещё не в реестре»: на однопоточном рантайме ядра его
                // нет (между `spawn` и этой строкой нет `await`, обработчик `core.sock` не
                // вклинится); на многопоточном — микросекунды, и первый запрос модуля в них
                // получил бы 403 «запрос не от процесса модуля».
                lock(&self.slot.sh).pid = Some(run.pid);
                self.run = Some(run);
                self.set(ModuleState::Starting, None);
            }
            Err(e) => self.failed(e),
        }
    }

    /// Каталоги (П6), окружение §0 и `PATH`, процесс в своей группе; stderr — труба. `bound` —
    /// срок до SIGTERM.
    fn spawn_proc(&mut self, args: &[&str], bound: Duration) -> Result<Run, String> {
        check_sock_len(&self.sock())?;
        crate::create_data_dir(&self.paths.data)?;
        swept(&self.lock_file()).map_err(|l| self.stay(&l))?;
        // Процесса нет: каталог и файл замка после отказа никто больше не снимет.
        self.fork(args, bound).inspect_err(|_| self.tidy())
    }

    /// Часть `spawn_proc`, оставляющая файлы.
    fn fork(&self, args: &[&str], bound: Duration) -> Result<Run, String> {
        let (m, dir, sock, lock_file) = (&self.me.manifest, &self.me.dir, self.sock(), self.lock_file());
        let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
        let run_dir = self.run_dir();
        match std::fs::remove_dir_all(&run_dir) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(io(&run_dir, e)),
            _ => {}
        }
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&run_dir).map_err(|e| io(&run_dir, e))?;
        // `mode` у `DirBuilder` режется umask.
        std::fs::set_permissions(&run_dir, std::fs::Permissions::from_mode(0o700)).map_err(|e| io(&run_dir, e))?;
        // До запуска: SIGCHLD этого процесса не пройдёт мимо.
        let chld = signal(SignalKind::child()).map_err(|e| format!("SIGCHLD: {e}"))?;
        let (r, w) = std::io::pipe().map_err(|e| format!("труба stderr: {e}"))?;
        let err = pipe::Receiver::from_owned_fd(OwnedFd::from(r)).map_err(|e| format!("труба stderr: {e}"))?;
        let bin = dir.join(&m.bin);
        let mut cmd = Command::new(&bin);
        cmd.args(args)
            .process_group(0)
            .env_clear()
            .env(env::CORE_SOCK, self.paths.run.join(CORE_SOCK_FILE))
            .env(env::MODULE_SOCK, &sock)
            .env(env::RUN_DIR, &run_dir)
            .env(env::DATA_FILE, self.data_file())
            .env(env::MODULE_DIR, dir)
            .env(env::CORE_VERSION, crate::VERSION)
            .env(env::FETCH, &self.paths.fetch)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(w);
        if let Some(p) = std::env::var_os("PATH") {
            cmd.env("PATH", p);
        }
        let hold = orphan::hold(&lock_file).map_err(|e| io(&lock_file, e))?;
        // SAFETY: замыкание пригодно между `fork` и `exec` (см. `hold`).
        unsafe { cmd.pre_exec(hold) };
        let child = cmd.spawn().map_err(|e| io(&bin, e))?;
        // Конец записи закрывается с `cmd`: дальше он только у процессов модуля.
        drop(cmd);
        let pid = child.id() as i32;
        let deadline = Some(Instant::now() + bound);
        Ok(Run { child, pid, chld, err, err_open: true, line: Vec::new(), skip: false, ready: false, deadline, stop: None, blocked: None, hook: None })
    }

    fn on_cmd(&mut self, cmd: Cmd) {
        match cmd {
            Cmd::Ready(ack) => {
                self.on_ready();
                let _ = ack.send(());
            }
            Cmd::Blocked(dep, ack) => {
                self.on_blocked(dep);
                let _ = ack.send(());
            }
            Cmd::Start(reply) => {
                let r = self.start();
                let _ = reply.send(r);
            }
            Cmd::Reset(reply) => {
                let r = self.reset();
                let _ = reply.send(r);
            }
            Cmd::Stop(reply) => self.halt(reply),
            Cmd::Claim(reply) => self.vacate(reply),
            Cmd::Hook(reply) => self.hook(reply),
            Cmd::Shutdown => {
                self.closing = true;
                self.stop(Why::Shutdown);
            }
            #[cfg(test)]
            Cmd::Hold(h) => self.hold = Some(h),
            #[cfg(test)]
            Cmd::Sync(ack) => {
                while let Ok(e) = self.tap.try_recv() {
                    self.on_event(&e);
                }
                if self.checks.is_empty() {
                    let _ = ack.send(());
                } else {
                    self.syncs.push(ack);
                }
            }
        }
    }

    fn on_ready(&mut self) {
        let Some(r) = self.run.as_mut().filter(|r| r.stop.is_none() && !r.ready && r.hook.is_none()) else { return };
        r.ready = true;
        r.deadline = None;
        self.spent.clear();
        self.set(ModuleState::Running, None);
    }

    /// П7: ожидание — с этого момента; `module` читается сразу, `tunnel` — проверкой в полёте,
    /// `iface` — только хук после регистрации.
    fn on_blocked(&mut self, dep: Dep) {
        let running = dep.kind == DepKind::Module && self.peer_state(&dep.id) == Some(ModuleState::Running);
        let Some(r) = self.run.as_mut().filter(|r| r.stop.is_none()) else { return };
        r.blocked = Some((dep.clone(), None));
        if running {
            self.met(&dep, Met::State);
        }
        if dep.kind == DepKind::Tunnel {
            self.check(dep, Met::State);
        }
    }

    /// Зависимость `tunnel` (C1): включён и интерфейс поднят (`is_up`); ответ — в цикл.
    fn check(&mut self, dep: Dep, by: Met) {
        let Some(t) = self.tunnels.clone() else { return };
        if let Some(c) = self.flying.iter_mut().find(|c| c.dep == dep) {
            if c.again != Some(Met::Event) {
                c.again = Some(by);
            }
            return;
        }
        self.flying.push(Check { dep: dep.clone(), by, again: None });
        self.checks.spawn(async move {
            // Негодный id — такого туннеля нет и не будет.
            let up = match dep.id.parse::<TunnelId>() {
                Ok(id) => t.is_up(&id).await,
                Err(_) => false,
            };
            (dep, up)
        });
    }

    /// Ответ проверки: поднят — зависимость выполнена; ещё ждём, а повод за время полёта был —
    /// новая проверка.
    fn checked(&mut self, dep: &Dep, up: bool) {
        let Some(i) = self.flying.iter().position(|c| c.dep == *dep) else { return };
        let c = self.flying.swap_remove(i);
        if up {
            self.met(dep, c.by);
        }
        if let Some(by) = c.again
            && self.awaited() == Some(dep)
        {
            self.check(c.dep, by);
        }
    }

    /// Ждём эту зависимость: `/blocked` живого запуска (ещё не выполнена) или `waiting`.
    fn awaited(&self) -> Option<&Dep> {
        match (&self.run, &self.wait) {
            (Some(r), _) => r.blocked.as_ref().filter(|(_, met)| met.is_none()).map(|(d, _)| d),
            (None, Some(Wait::Blocked(d))) => Some(d),
            _ => None,
        }
    }

    /// Зависимость выполнена: у живого — пометка, в `waiting` — запуск. По состоянию —
    /// только если такого запуска ещё не было (`spent`).
    fn met(&mut self, dep: &Dep, by: Met) {
        if self.awaited() != Some(dep) || (by == Met::State && self.spent.contains(dep)) {
            return;
        }
        match self.run.as_mut().and_then(|r| r.blocked.as_mut()) {
            Some(b) => b.1 = Some(by),
            None => self.launch_met(dep.clone(), by),
        }
    }

    fn launch_met(&mut self, dep: Dep, by: Met) {
        if by == Met::State {
            self.spent.push(dep);
        }
        self.launch();
    }

    /// Событие о зависимости пришло, пока модуль работает и `/blocked` ещё не прислал: он мог
    /// решить раньше него — запуск по состоянию снова возможен.
    fn renew(&mut self, dep: &Dep) {
        if self.run.as_ref().is_some_and(|r| r.blocked.is_none()) {
            self.spent.retain(|d| d != dep);
        }
    }

    /// События шины — без ожиданий: `tap` без границы.
    fn on_event(&mut self, e: &Event) {
        let Event::Core(c) = e else { return };
        match c {
            CoreEvent::IfaceChanged { id, .. } => self.met(&Dep { kind: DepKind::Iface, id: id.clone() }, Met::Event),
            // Неизвестный или уже удалённый id — `is_up` даст «нет».
            CoreEvent::TunnelChanged { id } => {
                let dep = Dep { kind: DepKind::Tunnel, id: id.to_string() };
                self.renew(&dep);
                if self.awaited() == Some(&dep) {
                    self.check(dep, Met::Event);
                }
            }
            // Недостающий появился: первое его событие после `adopt`. Занятый не трогается — его
            // удаляют или заменяют.
            CoreEvent::ModuleChanged { name, .. } if matches!(&self.wait, Some(Wait::Missing(x)) if x == name) => {
                if !self.claimed() && self.run.is_none() {
                    self.begin();
                }
            }
            CoreEvent::ModuleChanged { name, state: ModuleState::Running } => {
                let dep = Dep { kind: DepKind::Module, id: name.to_string() };
                self.renew(&dep);
                self.met(&dep, Met::Event);
                if matches!(self.wait, Some(Wait::Requires(_))) && self.manifest().requires.modules.contains(name) {
                    self.requires_or_launch();
                }
            }
            _ => {}
        }
    }

    fn start(&mut self) -> Result<(), ActionError> {
        if self.closed() {
            return Err(ActionError::Closed);
        }
        // `run` без занятости — хук, брошенный вызвавшим: идёт до своего конца.
        if self.claimed() || self.hooking() {
            return Err(ActionError::Conflict(self.state()));
        }
        let blocked = match (self.state(), &self.wait) {
            (ModuleState::Stopped | ModuleState::Failed, _) => false,
            (ModuleState::Waiting, Some(Wait::Blocked(_))) => true,
            (s, _) => return Err(ActionError::Conflict(s)),
        };
        self.spent.clear();
        if blocked { self.launch() } else { self.begin() }
        Ok(())
    }

    /// Только без процесса; файла нет — успех. Чужие файлы каталога (`amneziawg.ko`, В11) не
    /// трогаются.
    fn reset(&self) -> Result<(), ActionError> {
        if self.closing {
            return Err(ActionError::Closed);
        }
        if self.claimed() || self.run.is_some() {
            return Err(ActionError::Conflict(self.state()));
        }
        vacant(&self.lock_file()).map_err(|l| l.refusal(self.state()))?;
        let f = self.data_file();
        match std::fs::remove_file(&f) {
            Err(e) if e.kind() != std::io::ErrorKind::NotFound => Err(ActionError::Io(format!("{}: {e}", f.display()))),
            _ => Ok(()),
        }
    }

    /// SIGTERM процессу, через `STOP_BOUND` — SIGKILL группе и процессу. Идущая остановка не меняется.
    fn stop(&mut self, why: Why) {
        let Some(r) = self.run.as_mut().filter(|r| r.stop.is_none()) else { return };
        kill(r.pid, libc::SIGTERM);
        r.deadline = None;
        r.stop = Some(Stop { kill_at: Some(Instant::now() + STOP_BOUND), why, acks: Vec::new() });
    }

    /// «Остановить»: ответ — когда процесса уже нет. Остановка по сроку готовности, если уже
    /// идёт, становится остановкой по просьбе. Без процесса — снять ожидание (или запуск,
    /// отложенный до конца прежнего процесса).
    fn halt(&mut self, reply: oneshot::Sender<Result<(), ActionError>>) {
        if self.closing {
            let _ = reply.send(Err(ActionError::Closed));
            return;
        }
        if self.hooking() {
            let _ = reply.send(Err(ActionError::Conflict(self.state())));
            return;
        }
        self.stop(Why::User);
        if let Some(s) = self.run.as_mut().and_then(|r| r.stop.as_mut()) {
            s.why = Why::User;
            s.acks.push(reply);
            return;
        }
        let r = match self.state() {
            ModuleState::Waiting | ModuleState::Starting => {
                self.wait = None;
                self.set(ModuleState::Stopped, None);
                Ok(())
            }
            s => Err(ActionError::Conflict(s)),
        };
        let _ = reply.send(r);
    }

    /// Идёт хук удаления.
    fn hooking(&self) -> bool {
        self.run.as_ref().is_some_and(|r| r.hook.is_some())
    }

    /// Занятие модуля: остановить, что запущено (и хук, брошенный прежним занявшим), снять
    /// ожидание; ответ — когда процесса нет. Процесса не было — `failed` и `outdated` остаются:
    /// они нужны панели, если модуль отпустят. Просьба, которую уже не ждут, не исполняется.
    fn vacate(&mut self, reply: oneshot::Sender<Result<(), ActionError>>) {
        if reply.is_closed() {
            return;
        }
        if self.closed() {
            let _ = reply.send(Err(ActionError::Closed));
            return;
        }
        self.stop(Why::User);
        if let Some(s) = self.run.as_mut().and_then(|r| r.stop.as_mut()) {
            s.why = Why::User;
            s.acks.push(reply);
            return;
        }
        // Прежний процесс, не снятый на старте, мог выйти сам: его файлы больше никто не уберёт.
        if let Err(l) = self.prior() {
            self.stay(&l);
            let _ = reply.send(Err(l.refusal(self.state())));
            return;
        }
        if matches!(self.state(), ModuleState::Waiting | ModuleState::Starting) {
            self.wait = None;
            self.set(ModuleState::Stopped, None);
        }
        let _ = reply.send(Ok(()));
    }

    /// Хук удаления (Q3): `bin uninstall` по тем же правилам, что модуль, — окружение, группа,
    /// замок, stderr в журнал. Вызвавшего хук не требует: брошенный идёт до конца или срока, и
    /// повторный вызов ждёт его же. Брошенный раньше запуска — не запускается. Чужой версии и чужого
    /// контракта — тоже выполняется: форма `bin uninstall` у всех номеров контракта одна.
    fn hook(&mut self, reply: oneshot::Sender<Result<(), HookError>>) {
        if reply.is_closed() {
            return;
        }
        if self.closed() {
            let _ = reply.send(Err(HookError::Closed));
            return;
        }
        if let Some(acks) = self.run.as_mut().and_then(|r| r.hook.as_mut()) {
            acks.push(reply);
            return;
        }
        if self.me.bare {
            hook_skipped(self.name(), "от прежней версии остался один манифест");
            let _ = reply.send(Ok(()));
            return;
        }
        self.last_e = None;
        push_tail(&mut lock(&self.slot.sh).tail, "--- хук удаления ---".to_owned());
        match self.spawn_proc(&["uninstall"], HOOK_BOUND) {
            Ok(run) => {
                lock(&self.slot.sh).pid = Some(run.pid);
                self.run = Some(Run { hook: Some(vec![reply]), ..run });
            }
            Err(e) => {
                let _ = reply.send(Err(hook_failed(self.name(), e)));
            }
        }
    }

    fn on_run(&mut self, ev: RunEv) {
        let name = self.name().clone();
        let Some(r) = self.run.as_mut() else { return };
        match ev {
            RunEv::Stderr => {
                let mut buf = [0u8; STDERR_LINE_MAX];
                let lines = match r.err.try_read(&mut buf) {
                    Ok(0) => {
                        r.err_open = false;
                        Vec::new()
                    }
                    Ok(n) => r.feed(&buf[..n]),
                    Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Vec::new(),
                    Err(_) => {
                        r.err_open = false;
                        Vec::new()
                    }
                };
                lines.into_iter().for_each(|l| self.line(l));
            }
            RunEv::Deadline => {
                if r.hook.is_some() {
                    log::warn(format_args!("модуль {name}: хук удаления не закончил за {} с, остановка", HOOK_BOUND.as_secs()));
                } else {
                    log::warn(format_args!("модуль {name}: не готов за {} с, остановка", READY_BOUND.as_secs()));
                }
                self.stop(Why::Deadline);
            }
            RunEv::Kill => {
                if let Some(s) = r.stop.as_mut() {
                    s.kill_at = None;
                }
                kill(-r.pid, libc::SIGKILL);
                // Лидер мог сменить группу. Процесс ещё не подобран — номер его.
                kill(r.pid, libc::SIGKILL);
            }
            // SIGCHLD общий для всех детей ядра: решает `exited`.
            RunEv::Chld if exited(r.pid) => self.on_exit(),
            RunEv::Chld => {}
        }
    }

    /// Строка stderr: уровень по префиксу (без него — `I`), метка модуля, хвост в памяти.
    fn line(&mut self, text: String) {
        let name = self.name();
        if let Some(t) = text.strip_prefix("E ") {
            log::error(format_args!("[{name}] {t}"));
            self.last_e = Some(t.to_owned());
        } else if let Some(t) = text.strip_prefix("W ") {
            log::warn(format_args!("[{name}] {t}"));
        } else {
            log::info(format_args!("[{name}] {}", text.strip_prefix("I ").unwrap_or(&text)));
        }
        push_tail(&mut lock(&self.slot.sh).tail, text);
    }

    fn tidy(&self) {
        tidy(&self.paths, self.name());
    }

    fn on_exit(&mut self) {
        let Some(mut r) = self.run.take() else { return };
        // П5: исполнитель не переживает модуль — после любого конца, не только по границе.
        kill(-r.pid, libc::SIGKILL);
        r.drain().into_iter().for_each(|l| self.line(l));
        let status = reap(&mut r.child, &self.slot.sh);
        self.tidy();
        if let Some(acks) = r.hook {
            let why = r.stop.as_ref().map(|s| s.why);
            let res = match why {
                // Прерван остановкой ядра, чем бы ни кончился.
                _ if self.closing => Err(HookError::Closed),
                None if status.is_some_and(|s| s.success()) => Ok(()),
                _ => {
                    let how = match why {
                        Some(Why::Deadline) => format!("не закончил за {} с", HOOK_BOUND.as_secs()),
                        _ => ended(status),
                    };
                    let how = self.last_e.take().unwrap_or(how);
                    Err(hook_failed(self.name(), how))
                }
            };
            for a in acks {
                let _ = a.send(res.clone());
            }
            for a in r.stop.map_or(Vec::new(), |s| s.acks) {
                let _ = a.send(Ok(()));
            }
            // Хук пережил `Claim`: «Запустить» применимо только теперь.
            if !self.claimed() {
                self.bus.publish(released());
            }
            return;
        }
        if let Some(s) = r.stop {
            match s.why {
                Why::Deadline => self.failed(format!("не готов за {} с", READY_BOUND.as_secs())),
                Why::User | Why::Shutdown => self.set(ModuleState::Stopped, None),
            }
            for a in s.acks {
                let _ = a.send(Ok(()));
            }
            return;
        }
        let code = status.and_then(|s| s.code());
        let is = |c: u8| code == Some(i32::from(c));
        if is(exit::OK) {
            self.set(ModuleState::Stopped, None);
        } else if is(exit::CONFIG) {
            let why = self.last_e.take().unwrap_or_else(|| format!("код {}", exit::CONFIG));
            self.failed(why);
        } else if is(exit::BLOCKED) {
            // В10: без `/blocked` ждать нечего.
            match r.blocked {
                None => self.failed(format!("код {} без /blocked", exit::BLOCKED)),
                Some((dep, Some(by))) => self.launch_met(dep, by),
                Some((dep, None)) => {
                    self.wait = Some(Wait::Blocked(dep));
                    self.set(ModuleState::Waiting, None);
                }
            }
        } else if is(exit::CORE_GONE) {
            // В10: при живом ядре — сбой модуля, перезапуск его не лечит.
            self.failed("компонент потерял поток событий");
        } else {
            let how = ended(status);
            if r.ready {
                // Один немедленный перезапуск; новый запуск — без `ready`.
                log::warn(format_args!("модуль {}: упал после готовности ({how}), перезапуск", self.name()));
                self.launch_after(Some(&how));
            } else {
                self.failed(how);
            }
        }
    }
}

#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::bus::Resource;
    use crate::data::CoreData;
    use crate::module::{Broken, HookError, ModuleInfo, Modules, ReadyError, Source};
    use crate::ndms::hooks::{HOOKS_CAP, Hook, HookKind};
    use crate::testutil::{FakeNdms, TmpDir};
    use crate::tunnel::observe::State;
    use crate::tunnel::record::{self, TunnelCreate};
    use crate::tunnel::supervisor;
    use crate::tunnel::world::{World, test_world};
    use awgm_proto::{CONTRACT, SUN_PATH_MAX};
    use awgm_proto::events::HookName;
    use awgm_proto::manifest::Foreign;
    use serde_json::{Value, json};
    use std::collections::{BTreeMap, VecDeque};
    use std::os::unix::ffi::OsStrExt;
    use std::os::unix::fs::MetadataExt;
    use ModuleState::*;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");
    /// Скрипт ждёт код выхода от теста (`say`).
    const WAIT_CMD: &str = r#"read c < "$AWGM_MODULE_DIR/cmd"; exit "$c""#;
    /// Скрипт сообщает свой pid (`up`) и живёт, пока его не убьют.
    const UP_SLEEP: &str = r#"echo $$ > "$AWGM_MODULE_DIR/up"; exec sleep 1000"#;

    pub(crate) fn mkfifo(p: &Path) {
        let c = std::ffi::CString::new(p.as_os_str().as_bytes()).unwrap();
        // SAFETY: строка с завершающим нулём живёт до конца вызова.
        assert_eq!(unsafe { libc::mkfifo(c.as_ptr(), 0o600) }, 0, "{p:?}");
    }

    /// Модуль-скрипт `<d>/<name>/run.sh`: первая строка — запись в счётчик запусков `count`;
    /// в каталоге FIFO `up` (скрипт → тест) и `cmd` (тест → скрипт).
    pub(crate) fn module(d: &Path, name: &str, body: &str) -> Installed {
        let dir = d.join(name);
        std::fs::create_dir_all(&dir).unwrap();
        let src = dir.join("run.src");
        std::fs::write(&src, format!("#!/bin/sh\necho run >> \"$AWGM_MODULE_DIR/count\"\n{body}\n")).unwrap();
        // Исполняемый файл пишет `install`, не этот процесс: копия нашего дескриптора записи в
        // чужом `fork` параллельного теста дала бы ETXTBSY при запуске.
        let ok = Command::new("install").arg("-m755").arg(&src).arg(dir.join("run.sh")).status().unwrap();
        assert!(ok.success());
        mkfifo(&dir.join("up"));
        mkfifo(&dir.join("cmd"));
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
        if let Some(v) = seed {
            std::fs::write(d.join("core.json"), v.to_string()).unwrap();
        }
        let (w, _rec, _dns, _wg) = test_world(&f, &d).await;
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        let t = supervisor::spawn(w.clone(), rx, Box::new(std::fs::File::open("/dev/urandom").unwrap()), || 1);
        let tap = w.bus.tap();
        let fifos = mods.iter().flat_map(fifos).collect();
        let reg = Registry::of(mods);
        let m = crate::module::spawn(reg.clone(), p, w.bus.clone(), Some(t.clone()), Boot::Run);
        Mx { f, d, w, t, m, reg, tap, seen: VecDeque::new(), fifos, _hooks: hooks }
    }

    async fn mx(mods: impl FnOnce(&Path) -> Vec<Installed>) -> Mx {
        let d = TmpDir::new("mod");
        let mods = mods(&d);
        let p = paths(&d);
        mx_on(FakeNdms::start(KN1810).await, d, None, p, mods).await
    }

    impl Mx {
        fn adopt(&mut self, i: Installed) -> Result<(), ActionError> {
            self.fifos.extend(fifos(&i));
            self.m.adopt(Found::Ok(i))
        }

        /// Следующая смена состояния модуля `name` по событию `module.changed`.
        async fn next(&mut self, name: &str) -> ModuleState {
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
        async fn up(&self, name: &str) -> i32 {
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
            self.info(name).reason.unwrap_or_default()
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

    // Модуль, принятый при работающем ядре, живёт как поставленный до старта; занятое имя —
    // отказ, второго процесса нет; панель узнаёт о новом. Мутации: `run` без `begin` → `Starting`
    // не приходит, тест висит; без проверки имени → вторая запись, `Ok`; без публикации — красный.
    #[tokio::test]
    async fn registry_adopt_starts_module_like_boot() {
        let mut x = mx(|_| Vec::new()).await;
        let i = module(&x.d, "aa", UP_SLEEP);
        x.adopt(i.clone()).unwrap();
        let added = Event::Invalidated { resource: Resource::Modules.into(), reason: "added".into() };
        assert!(std::iter::from_fn(|| x.tap.try_recv().ok()).any(|e| *e == added));
        x.expect("aa", Starting).await;
        let pid = x.up("aa").await;
        assert_eq!((x.m.pid("aa"), x.count("aa")), (Some(pid), 1));
        assert_eq!(x.adopt(i), Err(ActionError::Conflict(Starting)));
        let bad = |n: &str| Found::Broken(Broken { name: n.parse().unwrap(), version: None, reason: "r".into() });
        assert_eq!(x.m.adopt(bad("aa")), Err(ActionError::Conflict(Starting)));
        assert_eq!((x.m.pid("aa"), x.count("aa")), (Some(pid), 1));
        x.m.adopt(bad("bb")).unwrap();
        let i = module(&x.d, "bb", UP_SLEEP);
        assert_eq!(x.adopt(i), Err(ActionError::Conflict(Failed)));
        x.fin().await;
        assert!(!alive(pid));
    }

    // Review Focus 3. Остановка объявлена, но ещё не ожидалась: нового процесса уже не будет.
    // Мутация: признак ставится после ожидания задач → `Ok`, красный.
    #[tokio::test]
    async fn registry_closed_refuses_adopt() {
        let mut x = mx(|d| vec![module(d, "hello", UP_SLEEP)]).await;
        x.expect("hello", Starting).await;
        let down = x.m.clone().shutdown();
        let i = module(&x.d, "aa", UP_SLEEP);
        assert_eq!(x.adopt(i), Err(ActionError::Closed));
        down.await;
        assert_eq!((x.count("aa"), x.m.state("aa"), x.m.state("hello")), (0, None, Some(Stopped)));
        assert_eq!(x.m.start("hello").await, Err(ActionError::Closed));
    }

    /// Смены состояния модуля `name`, уже пришедшие на шину.
    fn changes(x: &mut Mx, name: &str) -> Vec<ModuleState> {
        std::iter::from_fn(|| x.tap.try_recv().ok())
            .filter_map(|e| match &*e {
                Event::Core(CoreEvent::ModuleChanged { name: n, state }) if n.as_str() == name => Some(*state),
                _ => None,
            })
            .collect()
    }

    // Остановка вызвана раньше, чем владелец начал: процесса нет и `Starting` нет; процесс от
    // прежнего ядра не трогаем — его снимет следующий старт. Мутации: `begin` без проверки
    // «закрыт» → запуск; `oust` без неё → `Starting` и SIGTERM прежнему — красный.
    #[tokio::test]
    async fn shutdown_before_first_poll_starts_nothing() {
        for orphan in [false, true] {
            let mut x = mx(|_| Vec::new()).await;
            let i = module(&x.d, "hello", UP_SLEEP);
            let old = orphan.then(|| stray(&x.d, "echo 0; exec sleep 1000").0);
            x.adopt(i).unwrap();
            x.m.clone().shutdown().await;
            let survived = old.map(|mut c| {
                let alive = c.try_wait().unwrap().is_none();
                c.kill().unwrap();
                c.wait().unwrap();
                alive
            });
            assert_eq!(changes(&mut x, "hello"), [Stopped]);
            assert_eq!((x.count("hello"), survived.unwrap_or(true)), (0, true));
        }
    }

    // «Запустить» в очереди раньше `Shutdown`, а остановка уже вызвана: отказ, запуска нет.
    // Мутация: `start` смотрит только на `closing` → `Ok` и `Starting`, красный.
    #[tokio::test]
    async fn start_queued_before_shutdown_starts_nothing() {
        let mut x = mx(|d| vec![module(d, "hello", "exit 0")]).await;
        x.expect("hello", Starting).await;
        x.expect("hello", Stopped).await;
        let (tx, rx) = oneshot::channel();
        x.m.tx("hello").unwrap().send(Cmd::Start(tx)).ok().unwrap();
        x.m.clone().shutdown().await;
        assert_eq!(rx.await, Ok(Err(ActionError::Closed)));
        assert_eq!((changes(&mut x, "hello"), x.count("hello")), (vec![], 1));
    }

    // Мутация: `peer_state` по снимку на момент `spawn` → «нет модуля aa» и после `adopt`, красный.
    #[tokio::test]
    async fn requires_sees_adopted_peer() {
        let mut x = mx(|d| vec![edit(module(d, "bb", UP_SLEEP), |m| m.requires.modules = req("aa"))]).await;
        x.expect("bb", Failed).await;
        assert_eq!(x.reason("bb"), "нет компонента aa");
        let i = module(&x.d, "aa", UP_SLEEP);
        x.adopt(i).unwrap();
        x.expect("aa", Starting).await;
        x.m.sync().await;
        assert_eq!(x.info("bb").state, Waiting);
        x.expect("bb", Waiting).await;
        assert_eq!(x.info("bb").waiting_for, Some(Dep { kind: DepKind::Module, id: "aa".into() }));
        x.ready("aa").await;
        x.expect("bb", Starting).await;
        x.up("bb").await;
        assert_eq!(x.count("bb"), 1);
        x.fin().await;
    }

    // Требуемое появилось — модуль встаёт сам, без «Запустить». Мутации: не ждать появления; ждать
    // любой модуль, а не названного в причине → лишняя строка; занятый не пропускать → красный.
    #[tokio::test]
    async fn missing_requires_adopted_wakes() {
        let two = || vec!["aa".parse().unwrap(), "cc".parse().unwrap()];
        let mut x = mx(|d| vec![edit(module(d, "bb", UP_SLEEP), |m| m.requires.modules = two())]).await;
        x.expect("bb", Failed).await;
        assert_eq!((x.reason("bb").as_str(), x.info("bb").startable), ("нет компонента aa", true));
        // Занятый не трогается: идёт его удаление или замена.
        let c = x.m.claim("bb").await.unwrap();
        let i = module(&x.d, "zz", UP_SLEEP);
        x.adopt(i).unwrap();
        x.expect("zz", Starting).await;
        let i = module(&x.d, "aa", UP_SLEEP);
        x.adopt(i).unwrap();
        x.expect("aa", Starting).await;
        x.m.sync().await;
        assert_eq!((x.reason("bb").as_str(), changes(&mut x, "bb")), ("нет компонента aa", vec![]));
        drop(c);
        // Одно появилось, другого всё ещё нет.
        x.ready("aa").await;
        x.m.sync().await;
        assert_eq!((x.info("bb").state, x.reason("bb").as_str()), (Failed, "нет компонента cc"));
        changes(&mut x, "bb");
        x.ready("zz").await;
        x.m.sync().await;
        assert_eq!(changes(&mut x, "bb"), vec![]);
        let i = module(&x.d, "cc", UP_SLEEP);
        x.adopt(i).unwrap();
        x.expect("cc", Starting).await;
        x.m.sync().await;
        assert_eq!(x.info("bb").state, Waiting);
        x.ready("cc").await;
        x.m.sync().await;
        assert_eq!(x.info("bb").state, Starting);
        x.fin().await;
    }

    // B14. Причина — одной строкой журнала, при вводе записи: отвергнутый повтор её не печатает.
    // Мутации: `Stopped` у повреждённой записи; её владелец отвечает `Ok`; `adopt` не
    // печатает; печать до проверки имени → красный.
    #[tokio::test]
    async fn broken_entry_listed_failed() {
        let x = mx(|_| Vec::new()).await;
        let bad = || Found::Broken(Broken { name: "aa".parse().unwrap(), version: None, reason: "файлы компонента повреждены: x".into() });
        crate::log::take_lines();
        x.m.adopt(bad()).unwrap();
        assert_eq!(x.m.adopt(bad()), Err(ActionError::Conflict(Failed)));
        assert_eq!(crate::log::take_lines(), ["E модуль aa: файлы компонента повреждены: x"]);
        let i = x.info("aa");
        assert_eq!((i.state, i.reason.as_deref(), i.startable), (Failed, Some("файлы компонента повреждены: x"), false));
        assert!(i.manifest.is_none() && x.m.manifest("aa").is_none());
        for r in [x.m.start("aa").await, x.m.stop("aa").await, x.m.reset("aa").await] {
            assert_eq!(r, Err(ActionError::Conflict(Failed)));
        }
        assert_eq!(x.m.start("bb").await, Err(ActionError::NotFound));
        x.fin().await;
    }

    // Мутация: повтор молча заменяет запись → `Ok`, красный.
    #[test]
    fn registry_repeated_name_refused() {
        let broken = || Found::Broken(Broken { name: "aa".parse().unwrap(), version: None, reason: String::new() });
        let e = Registry::new(vec![broken(), broken()]).err().unwrap();
        assert!(e.contains("aa") && e.contains("дважды"), "{e}");
    }

    // Право группы читает тот же реестр. Мутация: `Exclusive` со своей копией манифестов на
    // момент `new` → `Undeclared` и после `adopt`, красный.
    #[tokio::test]
    async fn exclusive_reads_registry() {
        let mut x = mx(|_| Vec::new()).await;
        let ex = crate::module::exclusive::Exclusive::new(x.w.store.clone(), x.w.bus.clone(), x.d.join("root"), x.reg.clone());
        let aa: ModuleName = "aa".parse().unwrap();
        assert_eq!(ex.take(&aa).await, Err(crate::module::exclusive::Refusal::Undeclared));
        let decl = awgm_proto::manifest::Exclusive { group: "routing".into(), locks: vec![] };
        let i = edit(module(&x.d, "aa", "exit 0"), |m| m.exclusive = Some(decl));
        x.adopt(i).unwrap();
        ex.take(&aa).await.unwrap();
        assert_eq!(x.w.store.get().exclusive.get("routing"), Some(&aa));
        x.fin().await;
    }

    /// Скрипт: обычный запуск — `run`, хук удаления — `hook`.
    pub(crate) fn with_hook(run: &str, hook: &str) -> String {
        format!("if [ \"$1\" = uninstall ]; then\n{hook}\nexit 0\nfi\n{run}")
    }

    /// Опросить будущее один раз и бросить: вызвавший ушёл, не дождавшись.
    async fn drop_after_poll<T>(f: impl Future<Output = T>) {
        tokio::select! {
            biased;
            _ = f => panic!("готово с первого опроса"),
            () = std::future::ready(()) => {}
        }
    }

    // Review Focus 2. Мутации: `start` не смотрит на занятость → `Ok`; `reset` — то же;
    // `startable` в списке без занятости → `true`; `Drop` не отпускает → `Conflict` в конце;
    // `Drop` не публикует → красный.
    #[tokio::test]
    async fn claim_refuses_start_until_released() {
        let mut x = mx(|d| vec![module(d, "aa", UP_SLEEP)]).await;
        x.expect("aa", Starting).await;
        let pid = x.up("aa").await;
        x.ready("aa").await;
        x.expect("aa", Running).await;
        std::fs::write(x.d.join("data/aa.json"), "{}").unwrap();
        let c = x.m.claim("aa").await.unwrap();
        assert!(!alive(pid));
        assert_eq!((x.m.state("aa"), x.m.pid("aa"), x.info("aa").startable), (Some(Stopped), None, false));
        assert_eq!(x.m.claim("aa").await.err(), Some(ActionError::Conflict(Stopped)));
        assert_eq!(x.m.start("aa").await, Err(ActionError::Conflict(Stopped)));
        assert_eq!(x.m.reset("aa").await, Err(ActionError::Conflict(Stopped)));
        x.m.sync().await;
        assert_eq!((x.count("aa"), x.d.join("data/aa.json").exists()), (1, true));
        x.expect("aa", Stopped).await;
        drop(c);
        // Состояние прежнее, `module.changed` нет: о применимости действий говорит инвалидация.
        assert_eq!(*x.tap.try_recv().unwrap(), released());
        x.m.sync().await;
        assert_eq!((x.count("aa"), x.info("aa").startable), (1, true));
        x.m.start("aa").await.unwrap();
        x.expect("aa", Starting).await;
        x.up("aa").await;
        assert_eq!(x.count("aa"), 2);
        assert_eq!(x.m.claim("zz").await.err(), Some(ActionError::NotFound));
        x.fin().await;
    }

    // П14, R009. `Boot::Held`: прежний процесс снят, запуска нет ни на старте, ни по просьбе, ни после
    // отпущенного занятия, а хук удаления идёт. Мутации: `begin()` на старте;
    // `claimed` не смотрит на `held`; `Held` пропускает `oust` → красный.
    #[tokio::test]
    async fn held_ousts_but_never_starts() {
        let x = mx(|_| Vec::new()).await;
        let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
        std::fs::create_dir_all(x.d.join("run/mod-hello")).unwrap();
        let hello = module(&x.d, "hello", "exit 0");
        let dep = |m: &mut Manifest| m.requires.modules = vec!["hello".parse().unwrap()];
        let reg = Registry::of(vec![hello, edit(module(&x.d, "aa", "exit 0"), dep)]);
        let m = crate::module::spawn(reg, paths(&x.d), x.w.bus.clone(), None, Boot::Held);
        m.sync().await;
        assert_eq!(orphan::holder(&x.d.join("run/mod-hello.lock")).unwrap(), None, "процесс не снят");
        old.wait().unwrap();
        for n in ["hello", "aa"] {
            assert_eq!(m.state(n), Some(Stopped));
            assert_eq!(m.start(n).await, Err(ActionError::Conflict(Stopped)));
        }
        let c = m.claim("hello").await.unwrap();
        c.hook().await.unwrap();
        drop(c);
        m.sync().await;
        // Одна строка — хук удаления.
        assert_eq!((m.start("hello").await, x.count("hello"), x.count("aa")), (Err(ActionError::Conflict(Stopped)), 1, 0));
        m.shutdown().await;
        x.fin().await;
    }

    // То же событие, что запускает ждущий модуль, при `Held` его не запускает. Мутация:
    // `launch_after` не смотрит на `held` → процесс есть, красный.
    #[tokio::test]
    async fn held_event_does_not_launch() {
        let x = mx(|_| Vec::new()).await;
        let me = module(&x.d, "hello", "exit 0");
        for boot in [Boot::Run, Boot::Held] {
            let slot = Arc::new(Slot::new(Found::Ok(me.clone())));
            let (_tx, rx) = mpsc::unbounded_channel();
            let env = Env { paths: Arc::new(paths(&x.d)), bus: x.w.bus.clone(), tunnels: None, boot };
            let mut o = Owner::new(me.clone(), slot, x.reg.clone(), &env, rx);
            o.wait = Some(Wait::Blocked(Dep { kind: DepKind::Iface, id: "Wireguard2".into() }));
            o.on_event(&Event::Core(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated }));
            assert_eq!((o.run.is_some(), o.wait.is_some()), (boot == Boot::Run, false));
            if let Some(mut r) = o.run.take() {
                r.child.wait().unwrap();
            }
        }
        x.fin().await;
    }

    // Мутация: `claim` не снимает ожидание → событие о зависимости меняет состояние, красный.
    #[tokio::test]
    async fn claim_dependency_event_does_not_launch() {
        let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD)]).await;
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Iface, "Wireguard2").await;
        x.expect("hello", Waiting).await;
        let c = x.m.claim("hello").await.unwrap();
        x.expect("hello", Stopped).await;
        x.publish(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated });
        x.m.sync().await;
        assert_eq!((changes(&mut x, "hello"), x.count("hello")), (vec![], 1));
        drop(c);
        x.fin().await;
    }

    // Мутации: `retire` не убирает запись → `Conflict` у `adopt`; не кончает владельца → `retire`
    // висит; не публикует `removed` → красный; `claim` не смотрит на «закрыт» → не `Closed`.
    #[tokio::test]
    async fn claim_retire_removes_entry_and_owner() {
        let mut x = mx(|d| vec![module(d, "aa", UP_SLEEP)]).await;
        x.expect("aa", Starting).await;
        let pid = x.up("aa").await;
        let c = x.m.claim("aa").await.unwrap();
        x.expect("aa", Stopped).await;
        c.retire().await.unwrap();
        let removed = Event::Invalidated { resource: Resource::Modules.into(), reason: "removed".into() };
        assert!(std::iter::from_fn(|| x.tap.try_recv().ok()).any(|e| *e == removed));
        assert!(!alive(pid) && x.m.list().is_empty() && x.reg.manifest("aa").is_none());
        assert_eq!(x.m.start("aa").await, Err(ActionError::NotFound));
        // Имя свободно, файлы сокета, замка и рабочего каталога — уже новой записи.
        let i = edit(module(&x.d, "bb", UP_SLEEP), |m| m.name = "aa".parse().unwrap());
        x.adopt(i).unwrap();
        x.expect("aa", Starting).await;
        let pid = x.up("bb").await;
        assert_eq!(x.m.pid("aa"), Some(pid));
        assert_eq!(orphan::holder(&x.d.join("run/mod-aa.lock")).unwrap(), Some(pid));
        // Остановка ядра: занять и убрать запись нельзя.
        let c = x.m.claim("aa").await.unwrap();
        let down = x.m.clone().shutdown();
        assert_eq!(x.m.claim("aa").await.err(), Some(ActionError::Closed));
        assert_eq!(c.hook().await, Err(HookError::Closed));
        assert_eq!(c.retire().await, Err(ActionError::Closed));
        down.await;
        assert!(x.reg.manifest("aa").is_some());
    }

    // B14. Мутация: хук повреждённого — отказ → красный.
    #[tokio::test]
    async fn claim_broken_entry_hook_skipped_retire_removes() {
        let x = mx(|_| Vec::new()).await;
        x.m.adopt(Found::Broken(Broken { name: "aa".parse().unwrap(), version: None, reason: "r".into() })).unwrap();
        let c = x.m.claim("aa").await.unwrap();
        assert_eq!(x.m.claim("aa").await.err(), Some(ActionError::Conflict(Failed)));
        crate::log::take_lines();
        assert_eq!(c.hook().await, Ok(()));
        assert_eq!(crate::log::take_lines(), ["W модуль aa: хук удаления пропущен: файлы компонента повреждены"]);
        assert_eq!((x.m.state("aa"), x.reason("aa").as_str()), (Some(Failed), "r"));
        c.retire().await.unwrap();
        assert!(x.m.list().is_empty());
        x.fin().await;
    }

    // Файлы сокета и замка у прежнего и нового владельца общие: новый ждёт конца прежнего. После
    // `shutdown` запись не меняется. Мутации: не ждать → запуск при живом прежнем; не смотреть на
    // «закрыт» → `Ok` — красный.
    #[tokio::test(start_paused = true)]
    async fn claim_replace_starts_after_old_owner() {
        let h = hold();
        let mut x = mx(|d| vec![module(d, "aa", "exit 0")]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        let i = edit(module(&x.d, "bb", "exit 0"), |m| m.name = "aa".parse().unwrap());
        let c = x.m.claim("aa").await.unwrap();
        let held = x.m.hold("aa");
        c.replace(Found::Ok(i.clone())).await.unwrap();
        // Часы сами двинутся, когда всем задачам нечего делать.
        drop(h);
        tokio::time::sleep(Duration::from_secs(1)).await;
        assert_eq!((changes(&mut x, "aa"), x.count("bb")), (vec![], 0));
        let h = hold();
        drop(held);
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        assert_eq!(x.count("bb"), 1);
        let c = x.m.claim("aa").await.unwrap();
        let down = x.m.clone().shutdown();
        assert_eq!(c.replace(Found::Ok(i)).await, Err(ActionError::Closed));
        down.await;
        assert_eq!((changes(&mut x, "aa"), x.count("bb")), (vec![], 1));
        drop(h);
    }

    /// Процесс, глухой к SIGTERM, чей замок держит и потомок с общей таблицей дескрипторов вне
    /// группы: SIGKILL его не снимает.
    fn unkillable() -> String {
        format!(
            r#"exec perl -e '
$SIG{{TERM}} = "IGNORE"; $| = 1; my $k = syscall({}, {}, 0, 0, 0, 0);
if (!$k) {{ setpgrp(0, 0); print "$$\n"; sleep 1000 while 1 }}
sleep 1000 while 1'"#,
            libc::SYS_clone,
            libc::CLONE_FILES | libc::SIGCHLD
        )
    }

    /// Сколько раз файл открыт этим процессом.
    fn opened(f: &Path) -> usize {
        std::fs::read_dir("/proc/self/fd").unwrap().filter(|e| std::fs::read_link(e.as_ref().unwrap().path()).is_ok_and(|l| l == f)).count()
    }

    fn broken_hello() -> Found {
        Found::Broken(Broken { name: "hello".parse().unwrap(), version: None, reason: "r".into() })
    }

    // Файлы модуля повреждены, а процесс от прежнего ядра жив: снят на старте ядра, без
    // просьбы. Мутации: `spawn` не заводит повреждённому владельца; владелец не снимает на
    // старте → SIGTERM не приходит, `wait_dead` висит; без уборки → файл замка на месте.
    #[tokio::test]
    async fn broken_live_process_ousted_at_start() {
        let mut x = mx(|_| Vec::new()).await;
        let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
        std::fs::create_dir_all(x.d.join("run/mod-hello")).unwrap();
        let reg = Registry::new(vec![broken_hello()]).unwrap();
        let m = crate::module::spawn(reg, paths(&x.d), x.w.bus.clone(), Some(x.t.clone()), Boot::Run);
        wait_dead(old.id() as i32).await;
        assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGTERM));
        m.sync().await;
        assert!(!x.d.join("run/mod-hello.lock").exists() && !x.d.join("run/mod-hello").exists());
        let i = m.list().remove(0);
        assert_eq!((i.state, i.reason.as_deref()), (Failed, Some("r")));
        // Появился после старта — снимает занятие.
        let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
        let c = m.claim("hello").await.unwrap();
        assert!(!x.d.join("run/mod-hello.lock").exists());
        assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGTERM));
        drop(c);
        assert_eq!(changes(&mut x, "hello"), []);
        m.shutdown().await;
        x.fin().await;
    }

    // Процесс не снялся и SIGKILL: pid — в причине, занять нельзя; вышел (сам — до занятия или
    // во время него) — занят, причина прежняя, следов нет. Ожидание конца процесса — одно на все
    // попытки, и следующему процессу оно не мешает. Мутации: `claim` повреждённого без снятия →
    // `Ok`; причина без pid; не возвращена; смена причины без события; ожидание на каждую
    // попытку → второй дескриптор; конченое ожидание не сброшено → нового процесса не ждут;
    // владелец не ждёт конца сам → причина не сменится — красный или висит.
    #[tokio::test(start_paused = true)]
    async fn claim_broken_ousts_live_process() {
        for during in [false, true] {
            let h = hold();
            let mut x = mx(|_| Vec::new()).await;
            let f = x.d.join("run/mod-hello.lock");
            let (mut old, kid) = stray(&x.d, &unkillable());
            let pid = old.id() as i32;
            x.m.adopt(broken_hello()).unwrap();
            tokio::task::yield_now().await;
            tokio::time::advance(STOP_BOUND).await;
            // SIGKILL отправлен — вторая граница уже взведена.
            wait_dead(pid).await;
            tokio::time::advance(STOP_BOUND).await;
            x.m.sync().await;
            let boot = (changes(&mut x, "hello"), x.reason("hello"));
            let m = x.m.clone();
            let claim = || {
                let m = m.clone();
                tokio::spawn(async move { m.claim("hello").await })
            };
            // Держатель — потомок: SIGTERM и SIGKILL уходят прежнему номеру, замок не отпущен.
            let asked = claim();
            for _ in 0..2 {
                // Просьба у владельца, затем граница взведена.
                tokio::task::yield_now().await;
            }
            tokio::time::advance(STOP_BOUND).await;
            for _ in 0..2 {
                tokio::task::yield_now().await;
            }
            tokio::time::advance(STOP_BOUND).await;
            let got = (asked.await.unwrap().map(drop), f.exists(), opened(&f));
            let t0 = Instant::now();
            let asked = during.then(claim);
            for _ in 0..2 {
                tokio::task::yield_now().await;
            }
            kill(kid, libc::SIGKILL);
            wait_dead(kid).await;
            old.wait().unwrap();
            let want = format!("r; прежний процесс компонента (pid {pid}) не завершился");
            assert_eq!(boot, (vec![Failed], want));
            assert_eq!(got, (Err(ActionError::Prior(Failed, survived(pid))), true, 1));
            // До занятия: о конце процесса владелец узнаёт сам.
            let own = !during && x.next("hello").await == Failed && x.reason("hello") == "r" && !f.exists();
            let c = asked.unwrap_or_else(claim).await.unwrap().unwrap();
            assert!(own != during && !f.exists());
            assert_eq!((x.m.state("hello"), x.reason("hello").as_str(), changes(&mut x, "hello").len()), (Some(Failed), "r", usize::from(during)));
            drop(c);
            // Новый процесс получает свой срок: выходит сам, когда ему разрешат.
            std::fs::create_dir_all(x.d.join("hello")).unwrap();
            mkfifo(&x.d.join("hello/cmd"));
            let (mut old, _) = stray(&x.d, r#"trap 'read x < "$AWGM_MODULE_DIR/cmd"; exit 7' TERM
echo 0; while :; do sleep 1000 & wait; done"#);
            let m = x.m.clone();
            let asked = tokio::spawn(async move { m.claim("hello").await.map(drop) });
            let p = x.d.join("hello/cmd");
            tokio::task::spawn_blocking(move || std::fs::write(p, "\n").unwrap()).await.unwrap();
            assert_eq!(asked.await.unwrap(), Ok(()));
            assert_eq!(old.wait().unwrap().code(), Some(7));
            assert_eq!(t0.elapsed(), Duration::ZERO);
            drop(h);
            x.fin().await;
        }
    }

    // Начатое снятие доводится до SIGKILL и без вызвавшего, и при остановке ядра, а `shutdown`
    // его ждёт, как и владельцев. Мутации: снятие — в отдельной задаче, которой `shutdown` не
    // ждёт → он кончается при живом процессе; повреждённый не в `hands` → то же — красный.
    #[tokio::test(start_paused = true)]
    async fn broken_oust_survives_cancel_and_holds_shutdown() {
        let h = hold();
        let x = mx(|_| Vec::new()).await;
        x.m.adopt(broken_hello()).unwrap();
        x.m.sync().await;
        std::fs::create_dir_all(x.d.join("hello")).unwrap();
        mkfifo(&x.d.join("hello/term"));
        let body = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
echo 0; while :; do sleep 1000 & wait; done"#;
        let (mut old, _) = stray(&x.d, body);
        let term = read_fifo(x.d.join("hello/term"));
        let m = x.m.clone();
        let asked = tokio::spawn(async move { m.claim("hello").await.map(drop) });
        assert_eq!(term.await, "t\n");
        asked.abort();
        assert!(asked.await.unwrap_err().is_cancelled());
        let down = tokio::spawn(x.m.clone().shutdown());
        for _ in 0..8 {
            tokio::task::yield_now().await;
        }
        let early = down.is_finished();
        tokio::time::advance(STOP_BOUND).await;
        down.await.unwrap();
        // Файл замка снимается, только когда держателя нет.
        let left = x.d.join("run/mod-hello.lock").exists();
        old.kill().unwrap();
        old.wait().unwrap();
        assert_eq!((early, left), (false, false));
        drop(h);
    }

    // Остановка вызвана раньше, чем владелец начал: прежний процесс не трогаем, как и у
    // исправного. Мутация: без проверки «закрыт» → SIGTERM, красный.
    #[tokio::test]
    async fn broken_shutdown_before_first_poll_ousts_nothing() {
        let x = mx(|_| Vec::new()).await;
        let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
        x.m.adopt(broken_hello()).unwrap();
        x.m.clone().shutdown().await;
        let alive = old.try_wait().unwrap().is_none();
        old.kill().unwrap();
        old.wait().unwrap();
        assert!(alive);
    }

    // Отказ до `exec` файлов не оставляет, на каком бы шаге ни случился: замок здесь — каталог.
    // Мутация: уборка только на отказе `cmd.spawn` → рабочий каталог на месте, красный.
    #[tokio::test]
    async fn spawn_failure_leaves_no_run_dir() {
        let mut x = mx(|d| vec![module(d, "aa", "exit 0")]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        std::fs::create_dir(x.d.join("run/mod-aa.lock")).unwrap();
        let run_dir = x.d.join("run/mod-aa");
        x.m.start("aa").await.unwrap();
        x.expect("aa", Failed).await;
        assert!(x.reason("aa").contains("mod-aa.lock") && !run_dir.exists(), "{}", x.reason("aa"));
        let c = x.m.claim("aa").await.unwrap();
        assert!(matches!(c.hook().await, Err(HookError::Failed(w)) if w.contains("mod-aa.lock")));
        assert!(!run_dir.exists());
        assert_eq!(x.count("aa"), 1);
        drop(c);
        x.fin().await;
    }

    // Без процесса занятие состояния не меняет: причина `failed` и `outdated` нужны панели, если
    // удаление не вышло. Мутация: всегда `Stopped` → красный.
    #[tokio::test]
    async fn claim_keeps_failed_and_outdated() {
        let mut x = mx(|d| vec![module(d, "aa", "exit 1"), edit(module(d, "bb", "exit 0"), |m| m.version = "0.1".into())]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Failed).await;
        x.expect("bb", Outdated).await;
        for (n, want) in [("aa", Failed), ("bb", Outdated)] {
            drop(x.m.claim(n).await.unwrap());
            assert_eq!(x.m.state(n), Some(want), "{n}");
            assert_eq!(changes(&mut x, n), [], "{n}");
        }
        assert_eq!(x.reason("aa"), "код 1");
        x.fin().await;
    }

    // Процесс модуля, который не снять, держит замок: «процесса нет» неправда. Мутация: без
    // проверки держателя → `Ok`, красный.
    #[tokio::test]
    async fn claim_refused_while_old_process_holds_lock() {
        let mut x = mx(|d| vec![module(d, "hello", "exit 0")]).await;
        x.expect("hello", Starting).await;
        x.expect("hello", Stopped).await;
        let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
        assert_eq!(x.m.claim("hello").await.err(), Some(ActionError::Prior(Stopped, survived(old.id() as i32))));
        old.kill().unwrap();
        old.wait().unwrap();
        // Отказ занятым не оставил.
        drop(x.m.claim("hello").await.unwrap());
        x.fin().await;
    }

    // Занят, пока снимается процесс прежнего ядра: ответ — когда его нет, запуска нет. Мутация:
    // запуск после `oust` без оглядки на команды → `Starting` вторично, красный.
    #[tokio::test]
    async fn claim_during_oust_launches_nothing() {
        let mut old = None;
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            // На SIGTERM выходит, только когда занятие уже в очереди владельца (`say`).
            let body = r#"trap 'read c < "$AWGM_MODULE_DIR/cmd"; exit "$c"' TERM
sleep 1000 >/dev/null & echo 0
while :; do wait; done"#;
            old = Some(stray(d, body).0);
            vec![m]
        })
        .await;
        x.expect("hello", Starting).await;
        let (c, ()) = tokio::join!(x.m.claim("hello"), x.say("hello", "7"));
        let c = c.unwrap();
        assert_eq!(old.unwrap().wait().unwrap().code(), Some(7));
        x.m.sync().await;
        assert_eq!((changes(&mut x, "hello"), x.count("hello")), (vec![Stopped], 0));
        drop(c);
        x.fin().await;
    }

    // Занят раньше, чем владелец начал: запуска нет. Мутация: запуск без проверки занятости →
    // `Starting`, красный.
    #[tokio::test]
    async fn claim_before_first_poll_launches_nothing() {
        let mut x = mx(|_| Vec::new()).await;
        let i = module(&x.d, "aa", UP_SLEEP);
        x.adopt(i).unwrap();
        let c = x.m.claim("aa").await.unwrap();
        assert_eq!((changes(&mut x, "aa"), x.count("aa")), (vec![Stopped], 0));
        drop(c);
        x.m.sync().await;
        assert_eq!((changes(&mut x, "aa"), x.count("aa")), (vec![], 0));
        x.fin().await;
    }

    // Отмена раньше, чем просьбу взял владелец: модуль работает как работал — упавший
    // перезапущен. Мутация: брошенная просьба исполняется → `Stopped`, красный.
    #[tokio::test]
    async fn claim_cancelled_before_owner_changes_nothing() {
        let body = format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#);
        let mut x = mx(|d| vec![module(d, "aa", &body)]).await;
        x.expect("aa", Starting).await;
        x.up("aa").await;
        x.ready("aa").await;
        x.expect("aa", Running).await;
        drop_after_poll(x.m.claim("aa")).await;
        x.m.sync().await;
        x.say("aa", "3").await;
        x.expect("aa", Starting).await;
        x.up("aa").await;
        x.fin().await;
    }

    // Остановка ядра, вызванная, пока ждали владельца, — «закрыт», а не занятый модуль и не
    // убранная запись. Мутации: `claim` без проверки после ожидания → `Ok`; `retire` без
    // проверки под замком реестра → `Ok`, записи нет — красный.
    #[tokio::test]
    async fn claim_and_retire_see_shutdown_after_wait() {
        for retire in [false, true] {
            let mut x = mx(|d| vec![module(d, "aa", "exit 0")]).await;
            x.expect("aa", Starting).await;
            x.expect("aa", Stopped).await;
            let m = x.m.clone();
            let mut f: std::pin::Pin<Box<dyn Future<Output = Result<(), ActionError>>>> = if retire {
                Box::pin(m.claim("aa").await.unwrap().retire())
            } else {
                Box::pin(async move { m.claim("aa").await.map(drop) })
            };
            drop_after_poll(&mut f).await;
            // Владелец ответил, ответ ещё не прочитан.
            x.m.sync().await;
            let down = x.m.clone().shutdown();
            assert_eq!(f.await, Err(ActionError::Closed), "retire: {retire}");
            down.await;
            assert_eq!(x.m.state("aa"), Some(Stopped));
        }
    }

    // Имя освобождается, когда прежнего процесса нет: иначе его уборка снесла бы сокет и замок
    // новой записи. Мутация: `retire` не ждёт брошенного хука → `adopt` проходит, красный.
    #[tokio::test]
    async fn claim_retire_keeps_name_until_hook_gone() {
        let hook = r#"trap 'read c < "$AWGM_MODULE_DIR/cmd"; exit "$c"' TERM
echo $$ > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;
        let mut x = mx(|d| vec![module(d, "aa", &with_hook("exit 0", hook))]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        let c = x.m.claim("aa").await.unwrap();
        let pid = tokio::select! {
            r = c.hook() => panic!("{r:?}"),
            pid = x.up("aa") => pid,
        };
        let i = module(&x.d, "bb", "exit 0");
        let i = edit(i, |m| m.name = "aa".parse().unwrap());
        let (r, ()) = tokio::join!(c.retire(), async {
            x.m.sync().await;
            assert_eq!(x.m.adopt(Found::Ok(i.clone())), Err(ActionError::Conflict(Stopped)));
            assert!(alive(pid));
            x.say("aa", "0").await;
        });
        assert_eq!((r, alive(pid), x.m.list().len()), (Ok(()), false, 0));
        x.m.adopt(Found::Ok(i)).unwrap();
        x.fin().await;
    }

    // Отмена посреди остановки: она доводится до конца, занятым модуль не остаётся. Мутация:
    // занятость снимает только выданный `Claim` → `Conflict` у `start`, красный.
    #[tokio::test(start_paused = true)]
    async fn claim_cancelled_midway_stops_and_frees() {
        let h = hold();
        let body = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
echo $$ > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;
        let mut x = mx(|d| {
            let m = module(d, "hello", body);
            mkfifo(&d.join("hello/term"));
            vec![m]
        })
        .await;
        x.expect("hello", Starting).await;
        let pid = x.up("hello").await;
        x.ready("hello").await;
        x.expect("hello", Running).await;
        let term = read_fifo(x.d.join("hello/term"));
        let m = x.m.clone();
        let t = tokio::spawn(async move { m.claim("hello").await.map(drop) });
        assert_eq!(term.await, "t\n");
        t.abort();
        assert!(t.await.unwrap_err().is_cancelled());
        tokio::time::advance(STOP_BOUND).await;
        x.expect("hello", Stopped).await;
        assert!(!alive(pid));
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        x.up("hello").await;
        kill(x.m.pid("hello").unwrap(), libc::SIGKILL);
        x.expect("hello", Failed).await;
        drop(h);
        x.fin().await;
    }

    // Q3. Мутации: запуск без аргумента → сценарий `run`; хук через `set(Starting)` →
    // `module.changed` — красный.
    #[tokio::test]
    async fn hook_runs_bin_with_uninstall_and_env() {
        let hook = r#"echo "$# $1 $AWGM_DATA_FILE" > "$AWGM_MODULE_DIR/args""#;
        let mut x = mx(|d| vec![module(d, "aa", &with_hook("exit 0", hook))]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        let c = x.m.claim("aa").await.unwrap();
        assert_eq!(c.hook().await, Ok(()));
        let want = format!("1 uninstall {}\n", x.d.join("data/aa.json").display());
        assert_eq!(std::fs::read_to_string(x.d.join("aa/args")).unwrap(), want);
        x.m.sync().await;
        assert_eq!((changes(&mut x, "aa"), x.count("aa")), (vec![], 2));
        assert!(!x.d.join("run/mod-aa").exists() && !x.d.join("run/mod-aa.lock").exists());
        drop(c);
        x.fin().await;
    }

    // Хук опознаётся на `core.sock` как модуль, но состояния не ведёт: ни `ready`, ни `blocked`,
    // ни «Остановить» его не касаются, код 69 — обычный отказ. Мутации: pid хука не в реестре;
    // `on_ready` без проверки хука; «Остановить» шлёт хуку SIGTERM; код 69 хука разбирается как у
    // модуля → красный.
    #[tokio::test]
    async fn hook_pid_passes_core_sock_identity() {
        let hook = format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#);
        let mut x = mx(|d| vec![module(d, "aa", &with_hook("exit 0", &hook))]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        let c = x.m.claim("aa").await.unwrap();
        let (r, ()) = tokio::join!(c.hook(), async {
            let pid = x.up("aa").await;
            assert_eq!(x.m.pid("aa"), Some(pid));
            x.ready("aa").await;
            x.blocked("aa", DepKind::Iface, "Wireguard2").await;
            assert_eq!(x.m.stop("aa").await, Err(ActionError::Conflict(Stopped)));
            assert_eq!(x.m.pid("aa"), Some(pid));
            x.say("aa", "69").await;
        });
        assert_eq!(r, Err(HookError::Failed("код 69".into())));
        assert_eq!(x.m.pid("aa"), None);
        assert_eq!((x.m.state("aa"), x.info("aa").waiting_for, changes(&mut x, "aa")), (Some(Stopped), None, vec![]));
        drop(c);
        x.fin().await;
    }

    // Review Focus 6. Отказ хука состояние не меняет и пишется в журнал. Мутации: причина — всегда
    // код; строка `E ` прежнего запуска не забыта; отказ запуска оставляет замок и каталог →
    // красный.
    #[tokio::test]
    async fn hook_nonzero_reports_last_e_line() {
        let hook = r#"[ -e "$AWGM_MODULE_DIR/loud" ] || exit 3
echo "E первая" >&2; echo "E не снял правило" >&2; exit 3"#;
        let mut x = mx(|d| vec![module(d, "aa", &with_hook("echo 'E порт занят' >&2; exit 1", hook))]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Failed).await;
        let c = x.m.claim("aa").await.unwrap();
        assert_eq!(c.hook().await, Err(HookError::Failed("код 3".into())));
        std::fs::write(x.d.join("aa/loud"), "").unwrap();
        crate::log::take_lines();
        assert_eq!(c.hook().await, Err(HookError::Failed("не снял правило".into())));
        assert!(crate::log::take_lines().contains(&"E модуль aa: хук удаления: не снял правило".to_owned()));
        std::fs::remove_file(x.d.join("aa/run.sh")).unwrap();
        let Err(HookError::Failed(why)) = c.hook().await else { panic!() };
        assert!(why.contains(&x.d.join("aa/run.sh").display().to_string()), "{why}");
        assert!(!x.d.join("run/mod-aa").exists() && !x.d.join("run/mod-aa.lock").exists());
        assert_eq!((x.m.state("aa"), x.reason("aa").as_str(), changes(&mut x, "aa")), (Some(Failed), "код 1", vec![]));
        drop(c);
        x.fin().await;
    }

    // Мутации: срок не взведён → тест висит; без SIGKILL группе (оба места) → `wait_dead` висит;
    // SIGKILL сразу → `term` не прочитать, тест висит.
    #[tokio::test(start_paused = true)]
    async fn hook_bound_60s_then_group_kill() {
        let h = hold();
        let hook = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
sleep 1000 &
echo $! > "$AWGM_MODULE_DIR/up"
while :; do wait; done"#;
        let mut x = mx(|d| {
            let m = module(d, "aa", &with_hook("exit 0", hook));
            mkfifo(&d.join("aa/term"));
            vec![m]
        })
        .await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        let c = x.m.claim("aa").await.unwrap();
        let t0 = Instant::now();
        let (r, kid) = tokio::join!(c.hook(), async {
            let kid = x.up("aa").await;
            let pid = x.m.pid("aa").unwrap();
            let term = read_fifo(x.d.join("aa/term"));
            tokio::time::advance(HOOK_BOUND - Duration::from_millis(1)).await;
            x.m.sync().await;
            assert!(!crate::log::take_lines().iter().any(|l| l.contains("не закончил")));
            tokio::time::advance(Duration::from_millis(1)).await;
            assert_eq!(term.await, "t\n");
            assert!(alive(pid) && alive(kid));
            tokio::time::advance(STOP_BOUND).await;
            kid
        });
        assert_eq!(r, Err(HookError::Failed("не закончил за 60 с".into())));
        assert_eq!(t0.elapsed(), HOOK_BOUND + STOP_BOUND);
        wait_dead(kid).await;
        drop((c, h));
        x.fin().await;
    }

    // Мутация: без границы длины строки → 1 МиБ в хвосте, красный.
    #[tokio::test]
    async fn hook_stderr_flood_is_bounded() {
        let hook = r"head -c 1048576 /dev/zero | tr '\0' a >&2";
        let mut x = mx(|d| vec![module(d, "aa", &with_hook("echo 'I запуск' >&2", hook))]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        let c = x.m.claim("aa").await.unwrap();
        assert_eq!(c.hook().await, Ok(()));
        assert_eq!(x.info("aa").stderr_tail, ["I запуск".to_owned(), "--- хук удаления ---".to_owned(), "a".repeat(STDERR_LINE_MAX)]);
        drop(c);
        x.fin().await;
    }

    // Мутации: `Shutdown` не останавливает хук → `shutdown` висит; итог по коду выхода → `Failed`.
    #[tokio::test]
    async fn hook_shutdown_returns_closed() {
        let mut x = mx(|d| vec![module(d, "aa", &with_hook("exit 0", UP_SLEEP))]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        let c = x.m.claim("aa").await.unwrap();
        let (r, pid) = tokio::join!(c.hook(), async {
            let pid = x.up("aa").await;
            x.m.clone().shutdown().await;
            pid
        });
        assert_eq!((r, alive(pid)), (Err(HookError::Closed), false));
        assert_eq!(c.hook().await, Err(HookError::Closed));
        assert_eq!(x.count("aa"), 2);
    }

    // Отмена. Брошенный хук остаётся под надзором владельца: до его конца модуль не
    // запускается, повторный вызов ждёт тот же процесс, новое занятие его снимает.
    // Мутации: `start` без проверки процесса → второй экземпляр или `Failed`; повторный `hook`
    // запускает заново → `Failed`; `startable` без оглядки на процесс → `true` при идущем хуке;
    // конец брошенного хука без события → `recv` висит — красный.
    #[tokio::test]
    async fn hook_cancelled_stays_supervised() {
        let hook = format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#);
        let mut x = mx(|d| vec![module(d, "aa", &with_hook("exit 0", &hook))]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        // Брошен до владельца: не запускался.
        let c = x.m.claim("aa").await.unwrap();
        drop_after_poll(c.hook()).await;
        x.m.sync().await;
        assert_eq!((x.m.pid("aa"), x.count("aa")), (None, 1));
        // Брошен на ходу, вызван снова: итог того же процесса.
        let pid = tokio::select! {
            r = c.hook() => panic!("{r:?}"),
            pid = x.up("aa") => pid,
        };
        assert_eq!(x.m.pid("aa"), Some(pid));
        let (r, ()) = tokio::join!(c.hook(), x.say("aa", "0"));
        assert_eq!((r, x.count("aa")), (Ok(()), 2));
        // Брошены и хук, и занятие.
        let pid = tokio::select! {
            r = c.hook() => panic!("{r:?}"),
            pid = x.up("aa") => pid,
        };
        drop(c);
        assert_eq!(x.m.start("aa").await, Err(ActionError::Conflict(Stopped)));
        assert_eq!((x.m.pid("aa"), alive(pid), x.info("aa").startable), (Some(pid), true, false));
        let c = x.m.claim("aa").await.unwrap();
        assert!(!alive(pid));
        // Брошенный хук кончился сам: панель узнаёт, что модуль снова можно запустить.
        let pid = tokio::select! {
            r = c.hook() => panic!("{r:?}"),
            pid = x.up("aa") => pid,
        };
        drop(c);
        assert_eq!(changes(&mut x, "aa"), []);
        x.say("aa", "0").await;
        let e = x.tap.recv().await.unwrap();
        assert_eq!((&*e, alive(pid), x.info("aa").startable), (&released(), false, true));
        x.fin().await;
    }

    // Отмена. `retire`, брошенный до владельца, ничего не убрал и модуль отпустил. Мутация:
    // `Drop` не отпускает после отменённого `retire` → `Conflict`, красный.
    #[tokio::test]
    async fn claim_retire_cancelled_keeps_entry() {
        let mut x = mx(|d| vec![module(d, "aa", "exit 0")]).await;
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        let c = x.m.claim("aa").await.unwrap();
        drop_after_poll(c.retire()).await;
        assert_eq!(x.m.state("aa"), Some(Stopped));
        x.m.start("aa").await.unwrap();
        x.expect("aa", Starting).await;
        x.expect("aa", Stopped).await;
        x.fin().await;
    }

    // П6, §0. Мутации: без `env_clear` → в файле `HOME`; не чистить каталог перед запуском →
    // `stale` в списке; не снимать после выхода → каталог на месте — красный.
    #[tokio::test]
    async fn module_env_and_run_dir() {
        let mut x = mx(|d| {
            std::fs::create_dir_all(d.join("run/mod-hello")).unwrap();
            std::fs::write(d.join("run/mod-hello/stale"), "x").unwrap();
            // Каталог после выхода снят: что в нём было при запуске — в каталог модуля.
            let body = r#"env > "$AWGM_MODULE_DIR/env"
stat -c %a "$AWGM_RUN_DIR" > "$AWGM_MODULE_DIR/mode"
ls -A "$AWGM_RUN_DIR" > "$AWGM_MODULE_DIR/ls"
echo secret > "$AWGM_RUN_DIR/conf""#;
            vec![module(d, "hello", body)]
        })
        .await;
        x.expect("hello", Starting).await;
        x.expect("hello", Stopped).await;
        let d = &x.d;
        let run = d.join("run/mod-hello");
        let s = |p: PathBuf| p.display().to_string();
        let want: BTreeMap<&str, String> = [
            (env::CORE_SOCK, s(d.join("run/core.sock"))),
            (env::MODULE_SOCK, s(d.join("run/mod-hello.sock"))),
            (env::RUN_DIR, s(run.clone())),
            (env::DATA_FILE, s(d.join("data/hello.json"))),
            (env::MODULE_DIR, s(d.join("hello"))),
            (env::CORE_VERSION, crate::VERSION.to_owned()),
            (env::FETCH, s(d.join("awgm-fetch"))),
            ("PATH", std::env::var("PATH").unwrap()),
        ]
        .into();
        let text = std::fs::read_to_string(d.join("hello/env")).unwrap();
        let got: BTreeMap<&str, &str> = text.lines().filter_map(|l| l.split_once('=')).collect();
        for (k, v) in &want {
            assert_eq!(got.get(k), Some(&v.as_str()), "{k}: {text}");
        }
        // Остальное — то, что ставит сам `sh`.
        let extra: Vec<&&str> = got.keys().filter(|k| !want.contains_key(*k) && !["PWD", "SHLVL", "_"].contains(*k)).collect();
        assert!(extra.is_empty(), "{extra:?}");
        assert_eq!(std::fs::read_to_string(d.join("hello/mode")).unwrap(), "700\n");
        assert_eq!(std::fs::read_to_string(d.join("hello/ls")).unwrap(), "");
        assert!(!run.exists());
        x.fin().await;
    }

    // Мутация: не снимать pid после конца → красный.
    #[tokio::test]
    async fn module_pid_registered_while_alive() {
        let mut x = mx(|d| vec![module(d, "hello", &format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#))]).await;
        x.expect("hello", Starting).await;
        let pid = x.up("hello").await;
        assert_eq!(x.m.pid("hello"), Some(pid));
        x.say("hello", "0").await;
        x.expect("hello", Stopped).await;
        assert_eq!(x.m.pid("hello"), None);
        assert!(!alive(pid));
        x.fin().await;
    }

    // Повторно выданный номер не пройдёт опознание: pid снимается под тем же замком, что и
    // подбор, а до подбора номер держит зомби. Мутация: не снимать pid в `reap` → красный.
    #[test]
    fn module_pid_cleared_with_reap() {
        let mut child = Command::new("sh").args(["-c", "exit 3"]).spawn().unwrap();
        let pid = child.id() as i32;
        let sh = Mutex::new(Shared::new(Some(pid)));
        // SAFETY: `siginfo_t` — POD; waitid с WNOWAIT ждёт выхода, не подбирая.
        unsafe {
            let mut info: libc::siginfo_t = std::mem::zeroed();
            assert_eq!(libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT), 0);
        }
        assert!(exited(pid));
        assert!(alive(pid), "зомби держит номер");
        assert_eq!(lock(&sh).pid, Some(pid));
        assert_eq!(reap(&mut child, &sh).and_then(|s| s.code()), Some(3));
        assert_eq!(lock(&sh).pid, None);
        assert!(!alive(pid));
        let mut live = Command::new("sleep").arg("1000").spawn().unwrap();
        assert!(!exited(live.id() as i32));
        live.kill().unwrap();
        live.wait().unwrap();
    }

    // Мутация: принимать любую версию → `ready("0.0.0")` даёт `Running`, красный.
    #[tokio::test]
    async fn module_ready_moves_to_running() {
        let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD)]).await;
        x.expect("hello", Starting).await;
        assert_eq!(x.m.ready(&"hello".parse().unwrap(), "0.0.0", CONTRACT).await, Err(ReadyError::VersionMismatch));
        assert_eq!(x.m.state("hello"), Some(Starting));
        x.ready("hello").await;
        assert_eq!(x.m.state("hello"), Some(Running));
        x.expect("hello", Running).await;
        x.fin().await;
    }

    // Мутация: перезапуск на 78 → после `Starting` снова `Starting`, а не `Failed`; красный.
    #[tokio::test]
    async fn module_exit_codes() {
        let body = r#"c=$(cat "$AWGM_MODULE_DIR/code")
[ "$c" = 78 ] && echo "E порт 443 занят" >&2
exit "$c""#;
        let mut x = mx(|d| {
            let m = module(d, "hello", body);
            std::fs::write(d.join("hello/code"), "0").unwrap();
            vec![m]
        })
        .await;
        x.expect("hello", Starting).await;
        x.expect("hello", Stopped).await;
        assert_eq!(x.count("hello"), 1);
        let cases = [("78", "порт 443 занят"), ("69", "код 69 без /blocked"), ("75", "компонент потерял поток событий")];
        for (n, (code, reason)) in cases.into_iter().enumerate() {
            std::fs::write(x.d.join("hello/code"), code).unwrap();
            x.m.start("hello").await.unwrap();
            x.expect("hello", Starting).await;
            x.expect("hello", Failed).await;
            assert_eq!(x.reason("hello"), reason);
            assert_eq!(x.count("hello"), n + 2, "{code}: второй запуск");
        }
        x.fin().await;
    }

    // Мутация: перезапуск без условия `ready` → после второго `kill -9` снова `Starting`
    // (3 строки), красный.
    #[tokio::test]
    async fn module_crash_after_ready_restarts_once() {
        let mut x = mx(|d| vec![module(d, "hello", UP_SLEEP)]).await;
        x.expect("hello", Starting).await;
        let p1 = x.up("hello").await;
        x.ready("hello").await;
        x.expect("hello", Running).await;
        kill(p1, libc::SIGKILL);
        x.expect("hello", Starting).await;
        let p2 = x.up("hello").await;
        assert_eq!(x.count("hello"), 2);
        kill(p2, libc::SIGKILL);
        x.expect("hello", Failed).await;
        assert_eq!(x.reason("hello"), "сигнал 9");
        assert_eq!(x.count("hello"), 2);
        // `ready` нового запуска возвращает кредит.
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        let p3 = x.up("hello").await;
        x.ready("hello").await;
        x.expect("hello", Running).await;
        kill(p3, libc::SIGKILL);
        x.expect("hello", Starting).await;
        x.up("hello").await;
        assert_eq!(x.count("hello"), 4);
        x.fin().await;
    }

    // Мутация: перезапуск при любом падении → `Starting`, красный.
    #[tokio::test]
    async fn module_crash_before_ready_fails() {
        let mut x = mx(|d| vec![module(d, "hello", "exit 1")]).await;
        x.expect("hello", Starting).await;
        x.expect("hello", Failed).await;
        assert_eq!(x.reason("hello"), "код 1");
        assert_eq!(x.count("hello"), 1);
        x.fin().await;
    }

    // Мутации: без срока или срок длиннее → `Failed` не приходит (часы удержаны), тест висит;
    // срок короче → строка «не готов» раньше `READY_BOUND`, красный.
    #[tokio::test(start_paused = true)]
    async fn module_ready_bound_60s() {
        let mut x = mx(|d| vec![module(d, "hello", "exec sleep 1000")]).await;
        x.expect("hello", Starting).await;
        let t0 = Instant::now();
        let pid = x.m.pid("hello").unwrap();
        crate::log::take_lines();
        let h = hold();
        tokio::time::advance(READY_BOUND - Duration::from_millis(1)).await;
        tokio::task::yield_now().await;
        assert!(!crate::log::take_lines().iter().any(|l| l.contains("не готов")));
        tokio::time::advance(Duration::from_millis(1)).await;
        x.expect("hello", Failed).await;
        assert_eq!(t0.elapsed(), READY_BOUND);
        assert_eq!(x.reason("hello"), "не готов за 60 с");
        assert!(!alive(pid));
        drop(h);
        x.fin().await;
    }

    // Мутация: `kill(pid)` вместо `kill(-pid)` (оба места) → ребёнок жив, `wait_dead` висит.
    #[tokio::test(start_paused = true)]
    async fn module_stop_sigterm_then_group_kill_after_5s() {
        let body = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
sleep 1000 &
echo $! > "$AWGM_MODULE_DIR/up"
while :; do wait; done"#;
        let mut x = mx(|d| {
            let m = module(d, "hello", body);
            mkfifo(&d.join("hello/term"));
            vec![m]
        })
        .await;
        x.expect("hello", Starting).await;
        // Сразу: иначе `READY_BOUND` истечёт на автопереводе часов.
        x.ready("hello").await;
        x.expect("hello", Running).await;
        let kid = x.up("hello").await;
        let pid = x.m.pid("hello").unwrap();
        // Чтение `term` держит часы до SIGTERM; к его приходу владелец уже взвёл границу.
        let term = read_fifo(x.d.join("hello/term"));
        let t0 = Instant::now();
        let sd = tokio::spawn(x.m.clone().shutdown());
        assert_eq!(term.await, "t\n");
        let h = hold();
        tokio::time::advance(STOP_BOUND).await;
        sd.await.unwrap();
        assert_eq!(t0.elapsed(), STOP_BOUND);
        drop(h);
        assert!(!alive(pid));
        wait_dead(kid).await;
        x.expect("hello", Stopped).await;
    }

    // Лидер ушёл из своей группы (группу завёл потомок, уже вышедший) и глух к SIGTERM: SIGKILL
    // только группе до него не дошёл бы. Мутация: снять `kill(r.pid, SIGKILL)` → остановка не
    // кончается, тест висит.
    #[tokio::test(start_paused = true)]
    async fn module_leader_outside_its_group_killed_by_pid() {
        // SIGTERM закрыт вне `sigsuspend`: иначе он пришёл бы между `up` и ожиданием и пропал.
        let body = r#"exec perl -MPOSIX -e '
my $term = POSIX::SigSet->new(SIGTERM); sigprocmask(SIG_BLOCK, $term);
sub put { open my $f, ">", "$ENV{AWGM_MODULE_DIR}/$_[0]" or die; print $f "$_[1]\n"; close $f }
$SIG{TERM} = sub { put("term", "t") };
my $k = fork; if (!$k) { sleep 1000; exit }
setpgrp($k, $k) and setpgrp(0, $k) or die "setpgrp: $!";
kill 9, $k; waitpid $k, 0;
put("up", $$);
sigsuspend(POSIX::SigSet->new) while 1'"#;
        let mut x = mx(|d| {
            let m = module(d, "hello", body);
            mkfifo(&d.join("hello/term"));
            vec![m]
        })
        .await;
        x.expect("hello", Starting).await;
        x.ready("hello").await;
        x.expect("hello", Running).await;
        let pid = x.up("hello").await;
        // SAFETY: getpgid(2) без указателей.
        assert_ne!(unsafe { libc::getpgid(pid) }, pid);
        let term = read_fifo(x.d.join("hello/term"));
        let sd = tokio::spawn(x.m.clone().shutdown());
        assert_eq!(term.await, "t\n");
        let h = hold();
        tokio::time::advance(STOP_BOUND).await;
        sd.await.unwrap();
        drop(h);
        assert!(!alive(pid));
        x.expect("hello", Stopped).await;
    }

    // Остановка ядра: `Shutdown` в очереди владельца раньше, чем модуль, увидевший конец
    // потока событий, выходит с 75. Владелец держится (`hold`), пока оба события не готовы.
    // Мутация: без `biased;` в цикле владельца выбор случаен — `failed` «потерял поток» в одном
    // из 8 прогонов (на замере — красный каждый раз из 3 запусков).
    #[tokio::test]
    async fn module_core_gone_after_shutdown_is_stopped() {
        let body = r#"echo $$ > "$AWGM_MODULE_DIR/up"; read c < "$AWGM_MODULE_DIR/cmd"; exit "$c""#;
        for _ in 0..8 {
            let mut x = mx(|d| vec![module(d, "hello", body)]).await;
            x.expect("hello", Starting).await;
            x.ready("hello").await;
            x.expect("hello", Running).await;
            let pid = x.up("hello").await;
            let h = x.m.hold("hello");
            let down = x.m.clone().shutdown();
            x.say("hello", "75").await;
            wait_dead(pid).await;
            // Отложенная задача ждёт оборота драйвера: SIGCHLD разослан, у владельца готовы оба.
            tokio::task::yield_now().await;
            drop(h);
            down.await;
            x.expect("hello", Stopped).await;
            assert_eq!(x.info("hello").reason, None);
        }
    }

    // Review Focus 1, П5. Мутация: группе SIGKILL только по границе → ребёнок жив,
    // `wait_dead` висит.
    #[tokio::test]
    async fn module_group_killed_after_exit() {
        let body = r#"sleep 1000 &
echo $! > "$AWGM_MODULE_DIR/up"
[ -e "$AWGM_MODULE_DIR/stay" ] && while :; do wait; done
exit 0"#;
        let mut x = mx(|d| vec![module(d, "hello", body)]).await;
        x.expect("hello", Starting).await;
        let kid = x.up("hello").await;
        x.expect("hello", Stopped).await;
        wait_dead(kid).await;
        // Упавший после `ready` модуль — то же.
        std::fs::write(x.d.join("hello/stay"), "").unwrap();
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        let kid = x.up("hello").await;
        x.ready("hello").await;
        x.expect("hello", Running).await;
        kill(x.m.pid("hello").unwrap(), libc::SIGKILL);
        x.expect("hello", Starting).await;
        x.up("hello").await;
        wait_dead(kid).await;
        x.fin().await;
    }

    /// Процесс модуля `hello` от прежнего ядра: `body` под замком, в своей группе; ждёт `up`.
    fn stray(d: &Path, body: &str) -> (Child, i32) {
        std::fs::create_dir_all(d.join("run")).unwrap();
        let mut cmd = Command::new("sh");
        cmd.arg("-c").arg(body).env("AWGM_MODULE_DIR", d.join("hello")).process_group(0).stdout(Stdio::piped());
        let hold = orphan::hold(&d.join("run/mod-hello.lock")).unwrap();
        // SAFETY: замыкание пригодно между `fork` и `exec` (см. `hold`).
        unsafe { cmd.pre_exec(hold) };
        let mut c = cmd.spawn().unwrap();
        let mut s = String::new();
        std::io::BufRead::read_line(&mut std::io::BufReader::new(c.stdout.take().unwrap()), &mut s).unwrap();
        (c, s.trim().parse().unwrap())
    }

    // R009. Исполнитель без окружения и дескриптора замка снят вместе с лидером, глухим к
    // SIGTERM. Мутации: без `oust` → SIGTERM не приходит, чтение `term` висит; без SIGKILL по
    // границе → тест висит; не снимать файл замка после выхода → красный.
    #[tokio::test(start_paused = true)]
    async fn module_orphan_killed_before_start() {
        let h = hold();
        let mut old = None;
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            let body = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
env -i sleep 1000 3>&- 4>&- 5>&- 6>&- 7>&- 8>&- 9>&- >/dev/null & echo $!
while :; do wait; done"#;
            mkfifo(&d.join("hello/term"));
            old = Some(stray(d, body));
            vec![m]
        })
        .await;
        let (mut old, kid) = old.unwrap();
        let term = read_fifo(x.d.join("hello/term"));
        x.expect("hello", Starting).await;
        assert_eq!(x.m.pid("hello"), None);
        assert_eq!(term.await, "t\n");
        assert_eq!(x.count("hello"), 0, "второй экземпляр при живом первом");
        tokio::time::advance(STOP_BOUND).await;
        x.expect("hello", Starting).await;
        drop(h);
        assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGKILL));
        wait_dead(kid).await;
        let pid = x.up("hello").await;
        assert_eq!(orphan::holder(&x.d.join("run/mod-hello.lock")).unwrap(), Some(pid));
        let f = x.d.join("run/mod-hello.lock");
        x.m.clone().shutdown().await;
        assert!(!f.exists(), "каталог ядра не опустеет");
    }

    // R009: исполнитель остался в группе, лидер вышел сам до старта ядра или по SIGTERM.
    // Мутации: без SIGKILL группе в `sweep` или после ожидания в `oust` → `wait_dead` висит.
    #[tokio::test]
    async fn module_orphan_group_killed_after_leader() {
        for tail in ["", "; wait"] {
            let mut kid = 0;
            let mut old = None;
            let mut x = mx(|d| {
                let m = module(d, "hello", UP_SLEEP);
                let (mut c, k) = stray(d, &format!("sleep 1000 >/dev/null & echo $!{tail}"));
                if tail.is_empty() {
                    c.wait().unwrap();
                }
                assert!(alive(k));
                (kid, old) = (k, Some(c));
                vec![m]
            })
            .await;
            x.expect("hello", Starting).await;
            wait_dead(kid).await;
            x.up("hello").await;
            old.unwrap().wait().unwrap();
            x.fin().await;
        }
    }

    // R009: прежний процесс не снять — второй экземпляр не запускается, файл данных не
    // удаляется. Мутации: без `holder` в `spawn_proc` → причина другая; в `reset` → файла нет.
    #[tokio::test]
    async fn module_held_lock_refuses_start_and_reset() {
        let mut x = mx(|d| vec![module(d, "hello", "exit 0")]).await;
        x.expect("hello", Starting).await;
        x.expect("hello", Stopped).await;
        let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
        std::fs::write(x.d.join("data/hello.json"), "{}").unwrap();
        x.m.start("hello").await.unwrap();
        x.expect("hello", Failed).await;
        assert_eq!(x.reason("hello"), format!("прежний процесс компонента (pid {}) не завершился", old.id()));
        assert_eq!(x.m.reset("hello").await, Err(ActionError::Prior(Failed, survived(old.id() as i32))));
        assert_eq!(x.m.stop("hello").await, Err(ActionError::Conflict(Failed)));
        assert!(x.d.join("data/hello.json").exists());
        old.kill().unwrap();
        old.wait().unwrap();
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        x.expect("hello", Stopped).await;
        x.fin().await;
    }

    // R009: прежний лидер вне своей группы и глух к SIGTERM. Мутация: без SIGKILL по pid в
    // `oust` → тест висит.
    #[tokio::test(start_paused = true)]
    async fn module_orphan_leader_outside_its_group_killed() {
        let h = hold();
        let mut old = None;
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            let body = r#"exec perl -e '
$SIG{TERM} = "IGNORE"; my $k = fork; if (!$k) { sleep 1000; exit }
setpgrp($k, $k) and setpgrp(0, $k) or die "setpgrp: $!";
kill 9, $k; waitpid $k, 0; $| = 1; print "$$\n"; sleep 1000 while 1'"#;
            old = Some(stray(d, body).0);
            vec![m]
        })
        .await;
        x.expect("hello", Starting).await;
        let mut old = old.unwrap();
        tokio::time::advance(STOP_BOUND).await;
        wait_dead(old.id() as i32).await;
        let got = x.next("hello").await;
        old.kill().unwrap();
        old.wait().unwrap();
        assert_eq!(got, Starting, "{}", x.reason("hello"));
        drop(h);
        x.fin().await;
    }

    // R017. Ответ — после конца процесса; код выхода не важен, перезапуска нет. Мутации: ответ
    // сразу → процесс жив; `why` не `User` в `on_exit` (общий разбор кода) → `Starting` вместо
    // `Stopped` — красный.
    #[tokio::test]
    async fn module_stop_running_no_restart() {
        let body = r#"trap 'exit 3' TERM
echo $$ > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;
        let mut x = mx(|d| vec![module(d, "hello", body)]).await;
        x.expect("hello", Starting).await;
        let pid = x.up("hello").await;
        x.ready("hello").await;
        x.expect("hello", Running).await;
        assert_eq!(x.m.stop("hello").await, Ok(()));
        assert!(!alive(pid));
        assert_eq!(x.m.state("hello"), Some(Stopped));
        x.expect("hello", Stopped).await;
        assert_eq!(x.count("hello"), 1);
        assert_eq!(x.m.stop("hello").await, Err(ActionError::Conflict(Stopped)));
        assert_eq!(x.m.stop("zz").await, Err(ActionError::NotFound));
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        x.up("hello").await;
        x.fin().await;
    }

    // R017. Ожидание снято: событие о зависимости модуль не запускает. Мутация: не снимать
    // `wait` → второй запуск, красный.
    #[tokio::test]
    async fn module_stop_waiting_forgets_dependency() {
        let mut x = mx(|d| {
            vec![
                module(d, "base", WAIT_CMD),
                module(d, "hello", WAIT_CMD),
                edit(module(d, "user", WAIT_CMD), |m| m.requires.modules = vec!["base".parse().unwrap()]),
            ]
        })
        .await;
        x.expect("user", Waiting).await;
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Iface, "Wireguard2").await;
        x.expect("hello", Waiting).await;
        for n in ["hello", "user"] {
            assert_eq!(x.m.stop(n).await, Ok(()));
            x.expect(n, Stopped).await;
        }
        x.ready("base").await;
        x.publish(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: HookName::IfCreated });
        x.m.sync().await;
        for (n, runs) in [("hello", 1), ("user", 0)] {
            assert_eq!((x.m.state(n), x.count(n)), (Some(Stopped), runs), "{n}");
            assert_eq!(x.info(n).waiting_for, None);
        }
        x.fin().await;
    }

    // R017. Глухой к SIGTERM, не готов за срок: «Остановить» во время этой остановки — итог
    // `stopped`, ответ получают оба просивших. Мутации: не менять `why` → `Failed`; ответ
    // только первому → `Closed` у второго — красный.
    #[tokio::test(start_paused = true)]
    async fn module_stop_joins_running_stop() {
        let h = hold();
        let body = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
echo $$ > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;
        let mut x = mx(|d| {
            let m = module(d, "hello", body);
            mkfifo(&d.join("hello/term"));
            vec![m]
        })
        .await;
        x.expect("hello", Starting).await;
        x.up("hello").await;
        let term = read_fifo(x.d.join("hello/term"));
        tokio::time::advance(READY_BOUND).await;
        assert_eq!(term.await, "t\n");
        let ask = || {
            let m = x.m.clone();
            tokio::spawn(async move { m.stop("hello").await })
        };
        let (a, b) = (ask(), ask());
        // Обе просьбы у владельца: `sync` встаёт в очередь за ними.
        tokio::task::yield_now().await;
        x.m.sync().await;
        assert!(!a.is_finished() && !b.is_finished());
        tokio::time::advance(STOP_BOUND).await;
        assert_eq!((a.await.unwrap(), b.await.unwrap()), (Ok(()), Ok(())));
        assert_eq!(x.m.state("hello"), Some(Stopped));
        drop(h);
        x.fin().await;
    }

    // R017. Не готов и глух к SIGTERM: на выход — 5 с от первой просьбы, вторая их не продлевает,
    // срок готовности больше не действует. Мутации: `Conflict` из `starting`; SIGKILL сразу →
    // `term` не прочитать, тест висит; вторая просьба сдвигает `kill_at` → тест висит; `stop`
    // не снимает `deadline` → строка «не готов» — красный.
    #[tokio::test(start_paused = true)]
    async fn module_stop_starting_bound_5s() {
        let h = hold();
        let body = r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM
echo $$ > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;
        let mut x = mx(|d| {
            let m = module(d, "hello", body);
            mkfifo(&d.join("hello/term"));
            vec![m]
        })
        .await;
        x.expect("hello", Starting).await;
        let pid = x.up("hello").await;
        tokio::time::advance(READY_BOUND - Duration::from_millis(1)).await;
        crate::log::take_lines();
        let ask = || {
            let m = x.m.clone();
            tokio::spawn(async move { m.stop("hello").await })
        };
        let term = read_fifo(x.d.join("hello/term"));
        let a = ask();
        assert_eq!(term.await, "t\n");
        tokio::time::advance(STOP_BOUND - Duration::from_millis(1)).await;
        let b = ask();
        tokio::task::yield_now().await;
        x.m.sync().await;
        assert!(alive(pid) && !a.is_finished() && !b.is_finished());
        tokio::time::advance(Duration::from_millis(1)).await;
        assert_eq!((a.await.unwrap(), b.await.unwrap()), (Ok(()), Ok(())));
        assert!(!crate::log::take_lines().iter().any(|l| l.contains("не готов")));
        drop(h);
        x.fin().await;
    }

    // R009 + R017. Прежний процесс не выходит и от SIGKILL: замок держит потомок с общей
    // таблицей дескрипторов, вне группы. «Остановить» честно отказывает, файл замка цел, второй
    // экземпляр не запускается. Мутации: `tidy` без проверки держателя → файла нет, запуск;
    // без `failed` → «Остановить» отвечает `Ok` — красный.
    #[tokio::test(start_paused = true)]
    async fn module_orphan_unkillable_fails_and_keeps_lock() {
        let h = hold();
        let mut old = None;
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            old = Some(stray(d, &unkillable()));
            vec![m]
        })
        .await;
        let (mut old, kid) = old.unwrap();
        let f = x.d.join("run/mod-hello.lock");
        x.expect("hello", Starting).await;
        let m = x.m.clone();
        let asked = tokio::spawn(async move { m.stop("hello").await });
        tokio::task::yield_now().await;
        tokio::time::advance(STOP_BOUND).await;
        // SIGKILL отправлен — вторая граница уже взведена.
        wait_dead(old.id() as i32).await;
        tokio::time::advance(STOP_BOUND).await;
        let got = (x.next("hello").await, asked.await.unwrap(), f.exists(), x.m.start("hello").await, x.next("hello").await);
        kill(kid, libc::SIGKILL);
        wait_dead(kid).await;
        old.wait().unwrap();
        assert_eq!(got, (Failed, Err(ActionError::Conflict(Failed)), true, Ok(()), Failed));
        // Процесс вышел сам: причина сменилась, модуль не запущен.
        x.expect("hello", Failed).await;
        assert_eq!(x.count("hello"), 0);
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        x.up("hello").await;
        drop(h);
        x.fin().await;
    }

    /// Прежний процесс `hello` не снялся на старте ядра: `failed` с его pid.
    async fn stuck_hello(edits: impl FnOnce(&mut Manifest)) -> (Mx, Child, i32) {
        let mut old = None;
        let mut x = mx(|d| {
            let m = edit(module(d, "hello", UP_SLEEP), edits);
            old = Some(stray(d, &unkillable()));
            vec![m]
        })
        .await;
        let (old, kid) = old.unwrap();
        x.expect("hello", Starting).await;
        tokio::task::yield_now().await;
        tokio::time::advance(STOP_BOUND).await;
        wait_dead(old.id() as i32).await;
        tokio::time::advance(STOP_BOUND).await;
        x.expect("hello", Failed).await;
        (x, old, kid)
    }

    // Прежний процесс не снялся: пока он жив, запуск и занятие отказывают сразу, файл замка не
    // трогают и второго ожидания не заводят. Вышел сам — `failed` остаётся, причина говорит, что
    // процесса нет, файлов его нет; узнаёт об этом владелец сам, на занятии или на запуске.
    // Запущенный процесс держит замок, хотя прежний файл у ядра ещё открыт (здесь — тестом, в
    // жизни — потоком `released`). Мутации: `hold` без удаления файла → копия дескриптора,
    // закрытая `exec`, сняла замок; `spawn_proc` без проверки держателя → запуск, файл другой;
    // `vacate` с `holder` → файлы и причина остались; `spawn_proc` заводит ожидание каждый раз →
    // лишний дескриптор; владелец не ждёт конца, смена причины без события → красный или висит.
    #[tokio::test(start_paused = true)]
    async fn module_after_unkillable_exits_on_its_own() {
        for first in ["event", "claim", "start"] {
            let h = hold();
            let (mut x, mut old, kid) = stuck_hello(|_| {}).await;
            let run = x.d.join("run");
            let f = run.join("mod-hello.lock");
            std::fs::create_dir(run.join("mod-hello")).unwrap();
            std::fs::write(run.join("mod-hello/conf"), "secret").unwrap();
            std::fs::write(run.join("mod-hello.sock"), "").unwrap();
            let prev = std::fs::File::open(&f).unwrap();
            let t0 = Instant::now();
            let started = (x.m.start("hello").await, x.next("hello").await, x.reason("hello"));
            let claimed = x.m.claim("hello").await.map(drop);
            let same = std::fs::metadata(&f).is_ok_and(|m| m.ino() == prev.metadata().unwrap().ino());
            let fds = opened(&f);
            // Просьба — в очереди раньше, чем владелец узнает о конце процесса.
            let held = x.m.hold("hello");
            let m = x.m.clone();
            let asked = tokio::spawn(async move {
                match first {
                    "claim" => m.claim("hello").await.map(Some),
                    "start" => m.start("hello").await.map(|()| None),
                    _ => Ok(None),
                }
            });
            tokio::task::yield_now().await;
            // Ответ на просьбу проверяется до следующего шага владельца.
            let after = x.m.hold("hello");
            kill(kid, libc::SIGKILL);
            wait_dead(kid).await;
            old.wait().unwrap();
            drop(held);
            let asked = asked.await.unwrap();
            assert_eq!(started, (Ok(()), Failed, survived(old.id() as i32)));
            assert_eq!((claimed, same, fds), (Err(ActionError::Prior(Failed, survived(old.id() as i32))), true, 2));
            if first == "event" {
                drop(after);
                x.expect("hello", Failed).await;
            } else if first == "claim" {
                assert_eq!(changes(&mut x, "hello"), [Failed]);
                drop((asked.unwrap(), after));
            } else {
                asked.unwrap();
                x.expect("hello", Starting).await;
                drop(after);
                let pid = x.up("hello").await;
                x.m.sync().await;
                assert_eq!((orphan::holder(&f).unwrap(), changes(&mut x, "hello")), (Some(pid), vec![]));
                drop((h, prev));
                x.fin().await;
                continue;
            }
            x.m.sync().await;
            let i = x.info("hello");
            assert_eq!((i.state, i.reason.as_deref(), i.startable), (Failed, Some(PRIOR_GONE), true));
            let left = std::fs::read_dir(&run).unwrap().map(|e| e.unwrap().file_name()).filter(|n| n.to_string_lossy().starts_with("mod-"));
            assert_eq!(left.collect::<Vec<_>>(), Vec::<std::ffi::OsString>::new());
            assert_eq!((x.count("hello"), changes(&mut x, "hello")), (0, vec![]));
            x.m.start("hello").await.unwrap();
            x.expect("hello", Starting).await;
            x.up("hello").await;
            assert_eq!(t0.elapsed(), Duration::ZERO);
            drop((h, prev));
            x.fin().await;
        }
    }

    // Конец прежнего процесса чужую причину `failed` не меняет. Мутация: `prior` владельца не
    // сверяет причину → красный.
    #[tokio::test(start_paused = true)]
    async fn module_prior_exit_keeps_other_reason() {
        let h = hold();
        let (mut x, mut old, kid) = stuck_hello(|m| m.requires.modules = req("nosuch")).await;
        assert_eq!(x.reason("hello"), survived(old.id() as i32));
        x.m.start("hello").await.unwrap();
        x.expect("hello", Failed).await;
        kill(kid, libc::SIGKILL);
        wait_dead(kid).await;
        old.wait().unwrap();
        drop(x.m.claim("hello").await.unwrap());
        x.m.sync().await;
        assert!(!x.d.join("run/mod-hello.lock").exists());
        assert_eq!((x.reason("hello").as_str(), changes(&mut x, "hello")), ("нет компонента nosuch", vec![]));
        drop(h);
        x.fin().await;
    }

    /// Файлы прежнего процесса `hello`: сокет и рабочий каталог.
    fn leave(d: &Path) {
        std::fs::create_dir_all(d.join("run/mod-hello")).unwrap();
        std::fs::write(d.join("run/mod-hello/conf"), "secret").unwrap();
        std::fs::write(d.join("run/mod-hello.sock"), "").unwrap();
    }

    /// Сколько из них и файла замка на месте.
    fn kept(d: &Path) -> usize {
        ["mod-hello/conf", "mod-hello.sock", "mod-hello.lock"].iter().filter(|f| d.join("run").join(f).symlink_metadata().is_ok()).count()
    }

    /// Файл замка не открыть и от root (`ELOOP`): по его пути — ссылка на саму себя. `false` —
    /// вернуть прежний.
    fn hide(d: &Path, on: bool) {
        let (f, aside) = (d.join("run/mod-hello.lock"), d.join("run/aside"));
        if on {
            std::fs::rename(&f, &aside).unwrap();
            std::os::unix::fs::symlink(&f, &f).unwrap();
        } else {
            std::fs::remove_file(&f).unwrap();
            std::fs::rename(&aside, &f).unwrap();
        }
    }

    /// Причина «не проверить» с путём замка и ответом системы.
    fn unknown(d: &Path, errno: i32) -> String {
        Left::unknown(&d.join("run/mod-hello.lock"), std::io::Error::from_raw_os_error(errno)).reason()
    }

    // Замок с чужим номером (здесь — OFD, `l_pid` = -1): сигнал слать некому, но конца держателя
    // ждут и исправный, и повреждённый. Проверка после его конца отказала — файлы целы, причина —
    // отказ системы, и следующее занятие её снимает. Мутации: ожидание не заведено (у каждого) или
    // причина при отказе не сменилась либо `prior` её не запомнил → висит; `holder` на отказ —
    // «нет», а `sweep` отказ глотает → красный или висит.
    #[tokio::test]
    async fn module_foreign_lock_released_updates_reason() {
        for (sound, hidden) in [(true, false), (true, true), (false, false), (false, true)] {
            let mut own = None;
            let mut x = mx(|d| {
                leave(d);
                let f = std::fs::File::create(d.join("run/mod-hello.lock")).unwrap();
                // SAFETY: `flock` — POD; указатель на живую переменную, дескриптор открыт.
                let rc = unsafe {
                    let mut l: libc::flock = std::mem::zeroed();
                    l.l_type = libc::F_WRLCK as _;
                    libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(&f), libc::F_OFD_SETLK, &mut l)
                };
                assert_eq!(rc, 0);
                own = Some(f);
                if sound { vec![module(d, "hello", UP_SLEEP)] } else { Vec::new() }
            })
            .await;
            if !sound {
                x.m.adopt(broken_hello()).unwrap();
            }
            let text = |why: String| if sound { why } else { format!("r; {why}") };
            x.expect("hello", Failed).await;
            assert_eq!((x.reason("hello"), kept(&x.d)), (text(survived(-1)), 3));
            if hidden {
                hide(&x.d, true);
            }
            drop(own);
            x.expect("hello", Failed).await;
            if hidden {
                let why = unknown(&x.d, libc::ELOOP);
                assert_eq!((x.reason("hello"), kept(&x.d)), (text(why), 3));
                hide(&x.d, false);
                drop(x.m.claim("hello").await.unwrap());
                x.expect("hello", Failed).await;
            }
            assert_eq!((x.reason("hello").as_str(), kept(&x.d)), (if sound { PRIOR_GONE } else { "r" }, 0));
            x.fin().await;
        }
    }

    // На старте ядра не проверить, жив ли прежний процесс (а он жив): файлы целы, второго
    // экземпляра и сигнала нет, все действия отказывают с ответом системы. Следующая просьба
    // проверяет заново и ждёт конца процесса. Мутации: `holder` на отказ — «нет» (ловит `reset`:
    // на остальных путях тот же файл читает и `sweep`); `reset` без проверки; `vacate` или запуск не заводят ожидания; причина не обновлена → красный или висит.
    #[tokio::test]
    async fn module_unverified_prior_touches_nothing() {
        for by_claim in [false, true] {
            let mut old = None;
            let mut x = mx(|d| {
                let m = module(d, "hello", UP_SLEEP);
                leave(d);
                old = Some(stray(d, "echo 0; exec sleep 1000").0);
                hide(d, true);
                vec![m]
            })
            .await;
            let mut old = old.unwrap();
            let pid = old.id() as i32;
            let why = unknown(&x.d, libc::ELOOP);
            x.expect("hello", Failed).await;
            assert_eq!(x.reason("hello"), why);
            assert_eq!(x.m.claim("hello").await.map(drop), Err(ActionError::Io(why.clone())));
            assert_eq!(x.m.reset("hello").await, Err(ActionError::Io(why.clone())));
            x.m.start("hello").await.unwrap();
            x.expect("hello", Failed).await;
            assert_eq!((x.reason("hello"), kept(&x.d), x.count("hello"), alive(pid)), (why, 3, 0, true));
            assert!(old.try_wait().unwrap().is_none());
            hide(&x.d, false);
            if by_claim {
                assert_eq!(x.m.claim("hello").await.map(drop), Err(ActionError::Prior(Failed, survived(pid))));
            } else {
                x.m.start("hello").await.unwrap();
            }
            x.expect("hello", Failed).await;
            assert_eq!((x.reason("hello"), kept(&x.d)), (survived(pid), 3));
            old.kill().unwrap();
            old.wait().unwrap();
            x.expect("hello", Failed).await;
            assert_eq!((x.reason("hello").as_str(), kept(&x.d)), (PRIOR_GONE, 0));
            x.fin().await;
        }
    }

    // То же у повреждённого: занятие отказывает, а когда проверка проходит — снимает процесс.
    // Мутация: `holder` на отказ — «нет», а `sweep` отказ глотает → висит.
    #[tokio::test]
    async fn broken_unverified_prior_touches_nothing() {
        let mut x = mx(|_| Vec::new()).await;
        leave(&x.d);
        let (mut old, _) = stray(&x.d, "echo 0; exec sleep 1000");
        hide(&x.d, true);
        x.m.adopt(broken_hello()).unwrap();
        x.expect("hello", Failed).await;
        let why = unknown(&x.d, libc::ELOOP);
        assert_eq!(x.reason("hello"), format!("r; {why}"));
        assert_eq!(x.m.claim("hello").await.map(drop), Err(ActionError::Io(why)));
        assert_eq!((kept(&x.d), old.try_wait().unwrap()), (3, None));
        hide(&x.d, false);
        drop(x.m.claim("hello").await.unwrap());
        assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGTERM));
        assert_eq!((x.reason("hello").as_str(), kept(&x.d)), ("r", 0));
        x.fin().await;
    }

    // Прежний процесс вышел по SIGTERM, но проверить это не вышло: файлы целы, модуль не запущен.
    // Мутация: в `evict` отказ проверки — как «держателя нет» → красный.
    #[tokio::test]
    async fn module_evicted_unverified_keeps_files() {
        let mut old = None;
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            leave(d);
            let body = r#"trap 'read x < "$AWGM_MODULE_DIR/cmd"; exit 7' TERM
echo 0; while :; do sleep 1000 & wait; done"#;
            old = Some(stray(d, body).0);
            vec![m]
        })
        .await;
        x.expect("hello", Starting).await;
        hide(&x.d, true);
        x.say("hello", "0").await;
        x.expect("hello", Failed).await;
        assert_eq!(old.unwrap().wait().unwrap().code(), Some(7));
        assert_eq!((x.reason("hello"), kept(&x.d), x.count("hello")), (unknown(&x.d, libc::ELOOP), 3, 0));
        x.fin().await;
    }

    // Замок свободен, но запись о группе не прочитать (здесь — `EIO` из `/proc/self/mem`): файл
    // остаётся следующей попытке. Мутации: `sweep` глотает отказ; запуск без `sweep` → красный.
    #[tokio::test]
    async fn module_unread_group_keeps_lock_file() {
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            leave(d);
            std::os::unix::fs::symlink("/proc/self/mem", d.join("run/mod-hello.lock")).unwrap();
            vec![m]
        })
        .await;
        let why = unknown(&x.d, libc::EIO);
        x.expect("hello", Failed).await;
        assert_eq!((x.reason("hello"), kept(&x.d)), (why.clone(), 3));
        x.m.start("hello").await.unwrap();
        x.expect("hello", Failed).await;
        assert_eq!(x.m.claim("hello").await.map(drop), Err(ActionError::Io(why)));
        assert_eq!((x.count("hello"), kept(&x.d)), (0, 3));
        std::fs::remove_file(x.d.join("run/mod-hello.lock")).unwrap();
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        x.up("hello").await;
        x.fin().await;
    }

    // Ждать конца процесса нечем (замок здесь — каталог: на запись не открыть): сигнала нет,
    // процесс жив. Мутация: сигнал раньше ожидания либо отказ ожидания — как конец процесса →
    // красный.
    #[tokio::test]
    async fn module_unwaitable_prior_not_signalled() {
        let mut old = None;
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            leave(d);
            std::fs::create_dir(d.join("run/mod-hello.lock")).unwrap();
            let f = std::fs::File::open(d.join("run/mod-hello.lock")).unwrap();
            let mut cmd = Command::new("sleep");
            cmd.arg("1000").process_group(0);
            // SAFETY: только системные вызовы; `flock` — POD, указатель на живую переменную.
            unsafe {
                cmd.pre_exec(move || {
                    let fd = std::os::fd::AsRawFd::as_raw_fd(&f);
                    let mut l: libc::flock = std::mem::zeroed();
                    l.l_type = libc::F_RDLCK as _;
                    if libc::fcntl(fd, libc::F_SETLK, &mut l) < 0 || libc::fcntl(fd, libc::F_SETFD, 0) < 0 {
                        return Err(std::io::Error::last_os_error());
                    }
                    Ok(())
                });
            }
            old = Some(cmd.spawn().unwrap());
            vec![m]
        })
        .await;
        let mut old = old.unwrap();
        x.expect("hello", Starting).await;
        x.expect("hello", Failed).await;
        assert_eq!((x.reason("hello"), kept(&x.d)), (unknown(&x.d, libc::EISDIR), 3));
        old.kill().unwrap();
        assert_eq!(old.wait().unwrap().signal(), Some(libc::SIGKILL), "был SIGTERM");
        drop(x.m.claim("hello").await.unwrap());
        assert_eq!((x.reason("hello").as_str(), x.count("hello")), (PRIOR_GONE, 0));
        x.fin().await;
    }

    // R017 + R009. «Остановить», пока ждём прежний процесс: новый не запускается, а «Запустить»
    // следом запускает один. Мутации: `oust` всегда `true` → лишний запуск; вторая просьба общим путём →
    // `Conflict` — красный.
    #[tokio::test(start_paused = true)]
    async fn module_stop_while_orphan_dies() {
        for again in [false, true] {
            let h = hold();
            let mut old = None;
            let mut x = mx(|d| {
                let m = module(d, "hello", UP_SLEEP);
                mkfifo(&d.join("hello/term"));
                old = Some(stray(d, r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM; echo 0; while :; do sleep 1000 & wait; done"#));
                vec![m]
            })
            .await;
            let term = read_fifo(x.d.join("hello/term"));
            x.expect("hello", Starting).await;
            assert_eq!(term.await, "t\n");
            let m = x.m.clone();
            let asked = tokio::spawn(async move {
                let stopped = async { tokio::join!(m.stop("hello"), m.stop("hello")) };
                if again { tokio::join!(stopped, m.start("hello")) } else { (stopped.await, Ok(())) }
            });
            tokio::task::yield_now().await;
            tokio::time::advance(STOP_BOUND).await;
            assert_eq!(asked.await.unwrap(), ((Ok(()), Ok(())), Ok(())));
            old.unwrap().0.wait().unwrap();
            x.m.sync().await;
            if again {
                x.up("hello").await;
            }
            assert_eq!(x.count("hello"), usize::from(again));
            assert_eq!(x.m.state("hello"), Some(if again { Starting } else { Stopped }));
            drop(h);
            x.fin().await;
        }
    }

    // Остановка ядра, пока ждём прежний процесс: новый не запускается и по «Запустить»,
    // пришедшему раньше неё, файлы прежнего сняты, `Stopped` — один раз. Мутации: `begin` без
    // проверки `closing` → остановка не кончается, тест висит; без `tidy` в `oust` → каталог на
    // месте; `closing` только в очереди → запуск и лишний `Stopped`; `halt` без `closing` →
    // ответ `Ok` — красный.
    #[tokio::test(start_paused = true)]
    async fn module_shutdown_while_orphan_dies() {
        let h = hold();
        let mut old = None;
        let mut x = mx(|d| {
            let m = module(d, "hello", UP_SLEEP);
            mkfifo(&d.join("hello/term"));
            std::fs::create_dir_all(d.join("run/mod-hello")).unwrap();
            std::fs::write(d.join("run/mod-hello/conf"), "secret").unwrap();
            old = Some(stray(d, r#"trap 'echo t > "$AWGM_MODULE_DIR/term"' TERM; echo 0; while :; do sleep 1000 & wait; done"#));
            vec![m]
        })
        .await;
        let term = read_fifo(x.d.join("hello/term"));
        x.expect("hello", Starting).await;
        assert_eq!(term.await, "t\n");
        let m = x.m.clone();
        let asked = tokio::spawn(async move { tokio::join!(m.stop("hello"), m.start("hello")) });
        tokio::task::yield_now().await;
        let sd = tokio::spawn(x.m.clone().shutdown());
        tokio::time::advance(STOP_BOUND).await;
        sd.await.unwrap();
        assert_eq!(asked.await.unwrap(), (Err(ActionError::Closed), Err(ActionError::Closed)));
        drop(h);
        old.unwrap().0.wait().unwrap();
        assert_eq!(x.count("hello"), 0);
        assert_eq!(x.m.state("hello"), Some(Stopped));
        x.expect("hello", Stopped).await;
        assert!(x.tap.try_recv().is_err(), "лишняя смена состояния");
        assert_eq!(std::fs::read_dir(x.d.join("run")).unwrap().count(), 0);
    }

    fn create_body(name: &str) -> Value {
        json!({
            "name": name, "backend": "nativewg", "defaultRoute": false, "wan": "auto",
            "interface": {"privateKey": "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=", "addresses": ["10.0.0.2/32"], "mtu": 1420, "dns": [],
                "awg": {"qlen": 0, "jc": 0, "jmin": 0, "jmax": 0, "s1": 0, "s2": 0, "s3": 0, "s4": 0,
                        "h1": "", "h2": "", "h3": "", "h4": ""}},
            "peer": {"publicKey": "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=", "endpoint": "192.0.2.1:51820", "allowedIps": ["0.0.0.0/0"]}
        })
    }

    const A: &str = "t-aaaaaa";

    /// `conf` интерфейса туннеля `A` (`Wireguard2`): в фейке и хуком в карте.
    fn conf(x: &Mx, level: &str) {
        let state = if level == "running" { "up" } else { "down" };
        x.f.set_iface("Wireguard2", json!({"state": state, "summary": {"layer": {"conf": level}}, "conf-layer": level}));
        let h = Hook {
            kind: HookKind::IfLayerChanged,
            id: "Wireguard2".into(),
            system_name: "nwg2".into(),
            layer: "conf".into(),
            level: level.into(),
            address: String::new(),
        };
        x.w.ndms.ifaces().apply(h);
    }

    /// `mx` с модулями `names` и выключенным nativewg-туннелем `A`, чей интерфейс поднят.
    async fn mx_tunnel(names: &[&str]) -> Mx {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard2", json!({"description": "tun [awgm:t-aaaaaa]", "state": "up", "summary": {"layer": {"conf": "running"}}, "conf-layer": "running"}));
        let mut data = CoreData::default();
        record::create(&mut data, A.parse().unwrap(), serde_json::from_value::<TunnelCreate>(create_body("tun")).unwrap(), None, 1).unwrap();
        let mut seed = serde_json::to_value(&data).unwrap();
        seed["tunnels"][A]["owned"] = json!({"link": {"backend": "nativewg", "ndms": "Wireguard2", "kernel": "nwg2"}});
        let d = TmpDir::new("mod");
        let mods = names.iter().map(|n| module(&d, n, WAIT_CMD)).collect();
        let p = paths(&d);
        mx_on(f, d, Some(seed), p, mods).await
    }

    /// Ждёт и запускается: `iface` — только свой хук; `module` — его `running`; `tunnel` —
    /// включён и `conf: running` без рукопожатия; события о неизвестном и удалённом туннеле
    /// не ломают ожидание. Мутации: запуск на любой хук → красный; `tunnel` по
    /// `state == running` → последний случай висит.
    #[tokio::test]
    async fn module_blocked_then_dependency_event_starts() {
        let id: TunnelId = A.parse().unwrap();
        let mut x = mx_tunnel(&["hello"]).await;
        let changed = |n: &str, h| CoreEvent::IfaceChanged { id: n.into(), hook: h };

        x.expect("hello", Starting).await;
        x.blocked("hello", DepKind::Iface, "Wireguard2").await;
        x.say("hello", "69").await;
        x.expect("hello", Waiting).await;
        let i = x.info("hello");
        assert_eq!(i.waiting_for, Some(Dep { kind: DepKind::Iface, id: "Wireguard2".into() }));
        assert!(i.startable);
        x.publish(changed("Wireguard3", HookName::IfLayerChanged));
        x.m.sync().await;
        assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 1));
        x.publish(changed("Wireguard2", HookName::IfLayerChanged));
        x.expect("hello", Starting).await;

        x.blocked("hello", DepKind::Module, "ro").await;
        x.say("hello", "69").await;
        x.expect("hello", Waiting).await;
        x.publish(CoreEvent::ModuleChanged { name: "ro".parse().unwrap(), state: Stopped });
        x.publish(CoreEvent::ModuleChanged { name: "other".parse().unwrap(), state: Running });
        x.m.sync().await;
        assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 2));
        x.publish(CoreEvent::ModuleChanged { name: "ro".parse().unwrap(), state: Running });
        x.expect("hello", Starting).await;

        // Туннель выключен (интерфейс поднят).
        x.blocked("hello", DepKind::Tunnel, A).await;
        x.say("hello", "69").await;
        x.expect("hello", Waiting).await;
        x.publish(CoreEvent::TunnelChanged { id: id.clone() });
        x.publish(CoreEvent::TunnelChanged { id: "t-zzzzzz".parse().unwrap() });
        x.publish(CoreEvent::TunnelDeleted { id: id.clone() });
        x.m.sync().await;
        assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 3));
        // Включён, запись NDMS `disabled`.
        conf(&x, "disabled");
        let rid = id.clone();
        x.w.store.update(move |d| record::set_enabled(d, &rid, true)).await.unwrap();
        x.publish(CoreEvent::TunnelChanged { id: id.clone() });
        x.m.sync().await;
        assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 3));
        // Включён и `conf: running`, рукопожатия нет.
        conf(&x, "running");
        assert_eq!(x.t.view(&id).await.unwrap().observed.state, State::Starting);
        x.publish(CoreEvent::TunnelChanged { id: id.clone() });
        x.expect("hello", Starting).await;
        x.say("hello", "0").await;
        x.expect("hello", Stopped).await;
        assert_eq!(x.count("hello"), 4);
        x.fin().await;
    }

    /// `/blocked` о зависимости; ответ проверки разобран до выхода с 69.
    async fn blocked_exit(x: &Mx, kind: DepKind, id: &str) {
        x.blocked("hello", kind, id).await;
        x.m.sync().await;
        x.say("hello", "69").await;
    }

    // Туннель поднят, но модулю мало (ждёт рукопожатия): запуск по состоянию — один, дальше —
    // по событию о туннеле, по одному на событие. Право на него возвращают `ready`, «Запустить»
    // и событие между запуском и `/blocked`; другая зависимость — нет. Мутации: не помечать
    // `spent` → `Starting` вместо `Waiting` (горячий цикл); не снимать его в `on_ready`,
    // `start`, `renew` → `Waiting` вместо `Starting`; снимать при другой зависимости, по
    // событию в `waiting` или после `/blocked` → `Starting` вместо `Waiting` — красный; считать событие состоянием →
    // запуска по событию нет, тест висит.
    #[tokio::test]
    async fn module_blocked_on_met_tunnel_starts_once_then_by_event() {
        let mut x = mx_tunnel(&["hello"]).await;
        x.t.sync().await;
        let id: TunnelId = A.parse().unwrap();
        x.w.store.update(move |d| record::set_enabled(d, &id, true)).await.unwrap();
        let changed = || CoreEvent::TunnelChanged { id: A.parse().unwrap() };
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Waiting).await;
        x.m.sync().await;
        assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 2));
        // Событие — ещё один запуск; права на запуск по состоянию оно не возвращает.
        x.publish(changed());
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Waiting).await;
        x.m.sync().await;
        assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Waiting), 3));
        // Событие после `/blocked`, до выхода.
        x.publish(changed());
        x.expect("hello", Starting).await;
        x.blocked("hello", DepKind::Tunnel, A).await;
        x.m.sync().await;
        x.publish(changed());
        x.m.sync().await;
        x.say("hello", "69").await;
        x.expect("hello", Starting).await;
        // Такое событие уже запустило модуль: права на запуск по состоянию не возвращает.
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Waiting).await;
        x.publish(changed());
        x.expect("hello", Starting).await;
        // `ready`.
        x.ready("hello").await;
        x.expect("hello", Running).await;
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Starting).await;
        // Другая зависимость права не возвращает.
        blocked_exit(&x, DepKind::Iface, "Wireguard9").await;
        x.expect("hello", Waiting).await;
        x.publish(CoreEvent::IfaceChanged { id: "Wireguard9".into(), hook: HookName::IfCreated });
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Waiting).await;
        // «Запустить».
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Starting).await;
        // Событие между запуском и `/blocked` — ещё один немедленный запуск, один.
        x.publish(changed());
        x.m.sync().await;
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Waiting).await;
        assert_eq!(x.count("hello"), 11);
        x.fin().await;
    }

    // Модуль чередует две выполненные зависимости: немедленный запуск — один на каждую.
    // Мутация: помнить только последнюю (`spent.clear()` перед `push`) → `Starting` вместо
    // `Waiting`, красный.
    #[tokio::test]
    async fn module_blocked_alternating_met_dependencies_is_finite() {
        let mut x = mx_tunnel(&["hello", "ro"]).await;
        x.t.sync().await;
        let id: TunnelId = A.parse().unwrap();
        x.w.store.update(move |d| record::set_enabled(d, &id, true)).await.unwrap();
        x.expect("ro", Starting).await;
        x.ready("ro").await;
        x.expect("ro", Running).await;
        x.expect("hello", Starting).await;
        x.m.sync().await;
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Module, "ro").await;
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Tunnel, A).await;
        x.expect("hello", Waiting).await;
        // Событие запускает один раз; вторая зависимость тоже уже потрачена.
        x.publish(CoreEvent::TunnelChanged { id: A.parse().unwrap() });
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Module, "ro").await;
        x.expect("hello", Waiting).await;
        // `running` модуля между запуском и `/blocked` право возвращает — как у туннеля.
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        blocked_exit(&x, DepKind::Module, "ro").await;
        x.expect("hello", Starting).await;
        x.publish(CoreEvent::ModuleChanged { name: "ro".parse().unwrap(), state: Running });
        x.expect("ro", Running).await;
        x.m.sync().await;
        blocked_exit(&x, DepKind::Module, "ro").await;
        x.expect("hello", Starting).await;
        x.say("hello", "0").await;
        x.expect("hello", Stopped).await;
        assert_eq!(x.count("hello"), 7);
        x.fin().await;
    }

    // Зависимость потрачена, её проверка по состоянию в полёте, приходит событие: запуск — по
    // проверке события. Мутация: `again` всегда `State` → запуска нет, красный.
    #[tokio::test]
    async fn module_event_during_state_check_starts() {
        let x = mx_tunnel(&[]).await;
        let id: TunnelId = A.parse().unwrap();
        x.w.store.update(move |d| record::set_enabled(d, &id, true)).await.unwrap();
        let me = module(&x.d, "hello", "exit 0");
        let slot = Arc::new(Slot::new(Found::Ok(me.clone())));
        let (_tx, rx) = mpsc::unbounded_channel();
        let env = Env { paths: Arc::new(paths(&x.d)), bus: x.w.bus.clone(), tunnels: Some(x.t.clone()), boot: Boot::Run };
        let mut o = Owner::new(me, slot, x.reg.clone(), &env, rx);
        let dep = Dep { kind: DepKind::Tunnel, id: A.into() };
        o.spent.push(dep.clone());
        o.wait = Some(Wait::Blocked(dep.clone()));
        o.check(dep, Met::State);
        o.on_event(&Event::Core(CoreEvent::TunnelChanged { id: A.parse().unwrap() }));
        for started in [false, true] {
            assert!(o.run.is_none());
            let (dep, up) = o.checks.join_next().await.unwrap().unwrap();
            assert!(up);
            o.checked(&dep, up);
            assert_eq!(o.run.is_some(), started);
        }
        o.run.take().unwrap().child.wait().unwrap();
        x.fin().await;
    }

    // Пока проверка туннеля в полёте, события о нём новых не заводят, но и не теряются: после
    // ответа — ещё одна. Мутации: без поиска в `flying` → 100 задач; без `again` → второй
    // проверки нет — красный.
    #[tokio::test]
    async fn module_tunnel_checks_do_not_pile_up() {
        let x = mx(|_| Vec::new()).await;
        let me = module(&x.d, "hello", "exit 0");
        let slot = Arc::new(Slot::new(Found::Ok(me.clone())));
        let (_tx, rx) = mpsc::unbounded_channel();
        let env = Env { paths: Arc::new(paths(&x.d)), bus: x.w.bus.clone(), tunnels: Some(x.t.clone()), boot: Boot::Run };
        let mut o = Owner::new(me, slot, x.reg.clone(), &env, rx);
        // Такого туннеля нет: ответ — «не поднят».
        o.wait = Some(Wait::Blocked(Dep { kind: DepKind::Tunnel, id: A.into() }));
        let e = Event::Core(CoreEvent::TunnelChanged { id: A.parse().unwrap() });
        (0..100).for_each(|_| o.on_event(&e));
        assert_eq!(o.checks.len(), 1);
        for left in [1, 0] {
            let (dep, up) = o.checks.join_next().await.unwrap().unwrap();
            assert!(!up);
            o.checked(&dep, up);
            assert_eq!(o.checks.len(), left);
        }
        x.fin().await;
    }

    // П7. Мутации: не читать состояние `module` при `/blocked` → `Waiting`; не помечать `spent`
    // → второй выход снова даёт `Starting` — красный.
    #[tokio::test]
    async fn module_blocked_dependency_already_running_starts_at_exit() {
        let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD), module(d, "ro", WAIT_CMD)]).await;
        x.expect("ro", Starting).await;
        x.ready("ro").await;
        x.expect("ro", Running).await;
        x.expect("hello", Starting).await;
        // `running` модуля `ro` разобран владельцем: дальше — только прочитанное состояние.
        x.m.sync().await;
        x.blocked("hello", DepKind::Module, "ro").await;
        x.say("hello", "69").await;
        x.expect("hello", Starting).await;
        x.blocked("hello", DepKind::Module, "ro").await;
        x.say("hello", "69").await;
        x.expect("hello", Waiting).await;
        assert_eq!(x.count("hello"), 2);
        x.publish(CoreEvent::ModuleChanged { name: "ro".parse().unwrap(), state: Running });
        x.expect("hello", Starting).await;
        x.say("hello", "0").await;
        x.expect("hello", Stopped).await;
        assert_eq!(x.count("hello"), 3);
        x.fin().await;
    }

    // П16. Мутация: запускать `user` сразу → первое событие `user` — `Starting`, красный.
    #[tokio::test]
    async fn module_requires_order() {
        let mut x = mx(|d| {
            vec![
                module(d, "base", WAIT_CMD),
                edit(module(d, "user", WAIT_CMD), |m| m.requires.modules = req("base")),
                edit(module(d, "lost", WAIT_CMD), |m| m.requires.modules = req("nosuch")),
            ]
        })
        .await;
        x.expect("base", Starting).await;
        x.expect("user", Waiting).await;
        let i = x.info("user");
        assert_eq!(i.state, Waiting);
        assert_eq!(i.waiting_for, Some(Dep { kind: DepKind::Module, id: "base".into() }));
        assert!(!i.startable);
        assert_eq!(x.m.start("user").await, Err(ActionError::Conflict(Waiting)));
        assert_eq!(x.count("user"), 0);
        x.expect("lost", Failed).await;
        assert_eq!(x.reason("lost"), "нет компонента nosuch");
        x.ready("base").await;
        x.expect("base", Running).await;
        x.expect("user", Starting).await;
        // Счётчик записан до чтения `cmd`: после ответа на `say`.
        x.say("user", "0").await;
        x.expect("user", Stopped).await;
        assert_eq!(x.count("user"), 1);
        x.fin().await;
    }

    // Review Focus 2. Мутация: без проверки длины → процесс запущен, красный.
    #[tokio::test]
    async fn module_long_sock_path_fails_with_length() {
        let d = TmpDir::new("mod");
        let name = "hellohellohello1";
        let file = awgm_proto::module_sock_file(&name.parse().unwrap());
        let run_len = SUN_PATH_MAX - 1 - file.len();
        let run = d.join("r".repeat(run_len - d.as_os_str().len() - 1));
        let sock = run.join(&file);
        assert_eq!(sock.as_os_str().len(), SUN_PATH_MAX);
        assert!(run.join(CORE_SOCK_FILE).as_os_str().len() < SUN_PATH_MAX);
        let mods = vec![module(&d, name, "exit 0")];
        let p = Paths { run, data: d.join("data"), fetch: d.join("awgm-fetch") };
        let mut x = mx_on(FakeNdms::start(KN1810).await, d, None, p, mods).await;
        x.expect(name, Failed).await;
        let r = x.reason(name);
        assert!(r.contains(&sock.display().to_string()) && r.contains("108"), "{r}");
        assert_eq!(x.count(name), 0);
        x.fin().await;
    }

    // Мутация: не удалять сокет или рабочий каталог после конца → красный.
    #[tokio::test]
    async fn module_socket_file_removed_after_crash() {
        let mut x = mx(|d| vec![module(d, "hello", &format!(r#": > "$AWGM_MODULE_SOCK"; : > "$AWGM_RUN_DIR/conf"; {UP_SLEEP}"#))]).await;
        x.expect("hello", Starting).await;
        let pid = x.up("hello").await;
        let sock = x.m.sock("hello").unwrap();
        let run = x.d.join("run/mod-hello");
        assert!(sock.exists() && run.join("conf").exists());
        kill(pid, libc::SIGKILL);
        x.expect("hello", Failed).await;
        assert!(!sock.exists() && !run.exists());
        x.fin().await;
    }

    // Мутация: отказ отправки владельцу как успех → красный.
    #[tokio::test]
    async fn module_actions_after_shutdown_closed() {
        let mut x = mx(|d| vec![module(d, "hello", "exit 0")]).await;
        x.expect("hello", Starting).await;
        x.expect("hello", Stopped).await;
        let f = x.d.join("data/hello.json");
        std::fs::write(&f, "{}").unwrap();
        let m = x.m.clone();
        x.m.clone().shutdown().await;
        assert_eq!(m.start("hello").await, Err(ActionError::Closed));
        assert_eq!(m.reset("hello").await, Err(ActionError::Closed));
        assert_eq!(m.start("nosuch").await, Err(ActionError::NotFound));
        assert!(f.exists());
    }

    // Q11: у стороннего своя версия, сверяется номер контракта. Мутация: сверять версию у всех →
    // `x-foo` не запущен, красный.
    #[tokio::test]
    async fn third_party_own_version_runs_q11() {
        let third = |i: Installed, contract| {
            edit(i, |m| (m.version, m.contract, m.author) = ("0.4.1".into(), Some(contract), Some("a".into())))
        };
        let mut x = mx(|d| vec![third(module(d, "x-foo", UP_SLEEP), CONTRACT), third(module(d, "x-new", "exit 0"), CONTRACT + 1)]).await;
        x.expect("x-foo", Starting).await;
        assert!(alive(x.up("x-foo").await));
        let foo: ModuleName = "x-foo".parse().unwrap();
        assert_eq!(x.m.ready(&foo, crate::VERSION, CONTRACT + 1).await, Err(ReadyError::VersionMismatch));
        assert_eq!(x.m.state("x-foo"), Some(Starting));
        assert_eq!(x.m.ready(&foo, "0.0.0", CONTRACT).await, Ok(()));
        x.expect("x-foo", Running).await;
        assert_eq!(x.info("x-foo").reason, None);
        x.expect("x-new", Outdated).await;
        assert_eq!((x.count("x-foo"), x.count("x-new")), (1, 0));
        assert_eq!(x.reason("x-new"), "нужна версия компонента для контракта 1");
        x.fin().await;
    }

    // Q11: манифест чужого контракта целиком не разобрать — модуль `outdated`, а не `failed`; файлы
    // целы, запуска нет ни сам по себе, ни хуком. Мутации: состояние `Failed`; строка `E` в журнал;
    // отказ хука «файлы повреждены» → красный.
    #[tokio::test]
    async fn third_party_foreign_contract_outdated() {
        let x = mx(|_| Vec::new()).await;
        let home = x.d.join("x-foo");
        let ver = module(&home, "vv", "exit 0").dir;
        let m = json!({"name": "x-foo", "contract": CONTRACT + 1, "version": "2.0", "bin": "run.sh", "colour": "red"}).to_string();
        std::fs::write(ver.join("manifest.json"), &m).unwrap();
        std::os::unix::fs::symlink("vv", home.join("current")).unwrap();
        let look = || crate::module::disk::inspect(&home, "x-foo".parse().unwrap(), std::fs::read_link(home.join("current")));
        crate::log::take_lines();
        x.m.adopt(look()).unwrap();
        x.m.sync().await;
        let why = "нужна версия компонента для контракта 1";
        let i = x.info("x-foo");
        assert_eq!((i.state, i.reason.as_deref(), i.version.as_deref(), i.startable), (Outdated, Some(why), Some("2.0"), false));
        assert!(i.manifest.is_none());
        assert_eq!(crate::log::take_lines(), Vec::<String>::new());
        for r in [x.m.start("x-foo").await, x.m.stop("x-foo").await, x.m.reset("x-foo").await] {
            assert_eq!(r, Err(ActionError::Conflict(Outdated)));
        }
        let c = x.m.claim("x-foo").await.unwrap();
        assert_eq!(c.hook().await, Ok(()));
        assert_eq!(crate::log::take_lines(), [format!("W модуль x-foo: хук удаления пропущен: {why}")]);
        drop(c);
        assert_eq!(x.m.state("x-foo"), Some(Outdated));
        assert!(!ver.join("count").exists());
        assert_eq!(std::fs::read_to_string(home.join("current/manifest.json")).unwrap(), m);
        x.fin().await;
    }

    // Манифест чужого контракта, прочитанный целиком: модуль не запускается, а хук удаления — да.
    // Мутация: не запускать хук при `!compatible` → красный.
    #[tokio::test]
    async fn third_party_foreign_contract_hook_runs() {
        let mut x = mx(|d| {
            let i = module(d, "x-foo", &with_hook("exit 0", r#"echo "$1" > "$AWGM_MODULE_DIR/hooked""#));
            vec![edit(i, |m| (m.version, m.contract, m.author) = ("0.4.1".into(), Some(CONTRACT + 1), Some("a".into())))]
        })
        .await;
        x.expect("x-foo", Outdated).await;
        assert_eq!(x.count("x-foo"), 0);
        let c = x.m.claim("x-foo").await.unwrap();
        assert_eq!(c.hook().await, Ok(()));
        assert_eq!(std::fs::read_to_string(x.d.join("x-foo/hooked")).unwrap(), "uninstall\n");
        assert_eq!((x.count("x-foo"), x.m.state("x-foo")), (1, Some(Outdated)));
        drop(c);
        x.fin().await;
    }

    // Записи реестра на старте ядра. Мутация: `spawn` отдаёт чужой контракт повреждённым → `failed`,
    // красный.
    #[tokio::test]
    async fn third_party_foreign_contract_at_boot() {
        let x = mx(|_| Vec::new()).await;
        let f = Foreign { name: "x-foo".parse().unwrap(), version: None };
        let reg = Registry::new(vec![Found::Foreign(f)]).unwrap();
        let m = crate::module::spawn(reg, paths(&x.d), x.w.bus.clone(), None, Boot::Run);
        m.sync().await;
        let i = m.list().remove(0);
        assert_eq!((i.state, i.version), (Outdated, None));
        m.shutdown().await;
        x.fin().await;
    }

    // Мутация: номер контракта вместо версии у всех → чужая версия запущена и готова, красный.
    #[tokio::test]
    async fn catalog_module_still_by_version() {
        let mut x = mx(|d| vec![module(d, "aa", WAIT_CMD), edit(module(d, "bb", "exit 0"), |m| m.version = "0.0.1".into())]).await;
        x.expect("aa", Starting).await;
        x.expect("bb", Outdated).await;
        assert_eq!((x.count("bb"), x.info("bb").reason), (0, None));
        assert_eq!(x.m.ready(&"aa".parse().unwrap(), "0.0.1", CONTRACT).await, Err(ReadyError::VersionMismatch));
        assert_eq!(x.m.state("aa"), Some(Starting));
        // Контракт модуля каталога задан версией: номер из тела не сверяется.
        assert_eq!(x.m.ready(&"aa".parse().unwrap(), crate::VERSION, CONTRACT + 1).await, Ok(()));
        x.expect("aa", Running).await;
        x.fin().await;
    }

    // Файлы прежнего ядра сняты и без запуска. Мутации: без сверки версии → запуск; без `tidy`,
    // когда держателя замка нет, → каталог ядра не пуст — красный.
    #[tokio::test]
    async fn module_outdated_never_started() {
        let mut x = mx(|d| {
            std::fs::create_dir_all(d.join("run/mod-hello")).unwrap();
            std::fs::write(d.join("run/mod-hello/conf"), "secret").unwrap();
            std::fs::write(d.join("run/mod-hello.lock"), "").unwrap();
            vec![edit(module(d, "hello", "exit 0"), |m| m.version = "0.0.1".into())]
        })
        .await;
        x.expect("hello", Outdated).await;
        assert_eq!(std::fs::read_dir(x.d.join("run")).unwrap().count(), 0);
        assert_eq!(x.m.stop("hello").await, Err(ActionError::Conflict(Outdated)));
        assert_eq!(x.count("hello"), 0);
        assert_eq!(x.m.start("hello").await, Err(ActionError::Conflict(Outdated)));
        assert_eq!(x.m.reset("hello").await, Ok(()));
        assert_eq!(x.count("hello"), 0);
        x.fin().await;
    }

    // В11. Мутация: разрешить сброс в `Running` → файл удалён, красный.
    #[tokio::test]
    async fn module_reset_deletes_only_own_file_when_stopped() {
        let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD)]).await;
        x.expect("hello", Starting).await;
        x.say("hello", "1").await;
        x.expect("hello", Failed).await;
        let data = x.d.join("data");
        let own = data.join("hello.json");
        for f in ["hello.json", "other.json", "amneziawg.ko"] {
            std::fs::write(data.join(f), "x").unwrap();
        }
        x.m.reset("hello").await.unwrap();
        assert!(!own.exists() && data.join("other.json").exists() && data.join("amneziawg.ko").exists());
        assert_eq!((x.m.state("hello"), x.count("hello")), (Some(Failed), 1));
        x.m.reset("hello").await.unwrap();
        // В `Waiting` — тоже.
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        x.blocked("hello", DepKind::Iface, "Wireguard9").await;
        x.say("hello", "69").await;
        x.expect("hello", Waiting).await;
        std::fs::write(&own, "x").unwrap();
        x.m.reset("hello").await.unwrap();
        assert!(!own.exists());
        assert_eq!(x.m.state("hello"), Some(Waiting));
        // В `Running` — нет.
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        x.ready("hello").await;
        std::fs::write(&own, "x").unwrap();
        assert_eq!(x.m.reset("hello").await, Err(ActionError::Conflict(Running)));
        assert!(own.exists());
        x.fin().await;
    }

    fn journal() -> Vec<String> {
        crate::log::take_lines().into_iter().filter(|l| l.contains("[hello]")).collect()
    }

    // П9. Мутация: уровень всегда `I` → красный.
    #[tokio::test]
    async fn module_stderr_levels_tail_and_label() {
        let body = r#"printf 'E a\nW b\nI c\nd\n' >&2
i=0; while [ $i -lt 60 ]; do echo "I n$i" >&2; i=$((i+1)); done"#;
        let mut x = mx(|d| vec![module(d, "hello", body)]).await;
        crate::log::take_lines();
        x.expect("hello", Starting).await;
        x.expect("hello", Stopped).await;
        let lines = journal();
        assert_eq!(lines[..4], ["E [hello] a", "W [hello] b", "I [hello] c", "I [hello] d"]);
        assert_eq!(lines.len(), 64);
        let tail = x.info("hello").stderr_tail;
        assert_eq!(tail.len(), STDERR_TAIL);
        assert_eq!((tail[0].as_str(), tail[49].as_str()), ("I n10", "I n59"));
        x.fin().await;
    }

    // Review Focus 3. Мутация: без границы длины строки → первая строка 1 МиБ, красный.
    #[tokio::test]
    async fn module_stderr_flood_is_bounded() {
        let body = r#"head -c 1048576 /dev/zero | tr '\0' a >&2
printf '\n\377\376\nE конец\n' >&2"#;
        let mut x = mx(|d| vec![module(d, "hello", body)]).await;
        crate::log::take_lines();
        x.expect("hello", Starting).await;
        x.expect("hello", Stopped).await;
        let lines = journal();
        assert_eq!(lines.len(), 3, "{:?}", lines.iter().map(|l| l.len()).collect::<Vec<_>>());
        assert_eq!(lines[0], format!("I [hello] {}", "a".repeat(STDERR_LINE_MAX)));
        assert_eq!(lines[1], "I [hello] \u{FFFD}\u{FFFD}");
        assert_eq!(lines[2], "E [hello] конец");
        assert_eq!(x.info("hello").stderr_tail.len(), 3);
        x.fin().await;
    }

    // Мутация: причина без пути → красный.
    #[tokio::test]
    async fn module_missing_binary_fails_with_text() {
        let mut x = mx(|d| vec![edit(module(d, "hello", "exit 0"), |m| m.bin = "nope".into())]).await;
        x.expect("hello", Failed).await;
        let r = x.reason("hello");
        assert!(r.contains(&x.d.join("hello/nope").display().to_string()), "{r}");
        x.fin().await;
    }

    // Мутация: не создавать каталог данных → красный.
    #[tokio::test]
    async fn module_data_dir_created_0700() {
        let mut x = mx(|d| {
            assert!(!d.join("data").exists());
            vec![module(d, "hello", "exit 0")]
        })
        .await;
        x.expect("hello", Starting).await;
        assert_eq!(mode(&x.d.join("data")), 0o700);
        x.fin().await;
    }

    /// Выход с 69 сразу после 204 на `/blocked`. Владелец удержан (`hold`): если `blocked`
    /// вернулся, не дождавшись регистрации, модуль выходит, SIGCHLD доходит до драйвера, и
    /// после отпуска команда и SIGCHLD готовы вместе — `select!` берёт их в случайном порядке,
    /// за 16 кругов хотя бы один `Failed` «код 69 без /blocked» (пропуск ~2^-16). С
    /// подтверждением `blocked` ждёт отпуска, выход — после него. Мутация: `blocked` не ждёт
    /// подтверждения → красный.
    #[tokio::test]
    async fn module_blocked_acked_before_exit() {
        let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD)]).await;
        x.expect("hello", Starting).await;
        for i in 0..16 {
            let dep = format!("Wireguard{i}");
            let pid = x.m.pid("hello").unwrap();
            let release = x.m.hold("hello");
            tokio::task::yield_now().await;
            let (m, d) = (x.m.clone(), Dep { kind: DepKind::Iface, id: dep.clone() });
            let b = tokio::spawn(async move { m.blocked(&"hello".parse().unwrap(), d).await });
            tokio::task::yield_now().await;
            let exit69 = || {
                std::fs::write(x.d.join("hello/cmd"), "69\n").unwrap();
                // SAFETY: `siginfo_t` — POD; WNOWAIT ждёт выхода, не подбирая (подберёт владелец).
                unsafe {
                    let mut info: libc::siginfo_t = std::mem::zeroed();
                    assert_eq!(libc::waitid(libc::P_PID, pid as libc::id_t, &mut info, libc::WEXITED | libc::WNOWAIT), 0);
                }
            };
            let early = b.is_finished();
            if early {
                exit69();
                // Драйвер успевает отметить SIGCHLD до отпуска владельца.
                tokio::task::yield_now().await;
            }
            release.send(()).unwrap();
            b.await.unwrap();
            if !early {
                exit69();
            }
            x.expect("hello", Waiting).await;
            x.publish(CoreEvent::IfaceChanged { id: dep, hook: HookName::IfCreated });
            x.expect("hello", Starting).await;
        }
        x.fin().await;
    }

    // Упал после `ready`, перезапуск тоже упал: в хвосте оба запуска, между ними разделитель;
    // ручной запуск начинает хвост заново. Мутация: чистить хвост и при перезапуске → красный.
    #[tokio::test]
    async fn module_failed_restart_keeps_previous_tail() {
        let body = format!(r#"echo "E запуск $(cat "$AWGM_MODULE_DIR/count" | wc -l)" >&2; {UP_SLEEP}"#);
        let mut x = mx(|d| vec![module(d, "hello", &body)]).await;
        x.expect("hello", Starting).await;
        let p1 = x.up("hello").await;
        x.ready("hello").await;
        x.expect("hello", Running).await;
        kill(p1, libc::SIGKILL);
        x.expect("hello", Starting).await;
        let p2 = x.up("hello").await;
        kill(p2, libc::SIGKILL);
        x.expect("hello", Failed).await;
        assert_eq!(x.info("hello").stderr_tail, ["E запуск 1", "--- перезапуск после падения (сигнал 9) ---", "E запуск 2"]);
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        let p3 = x.up("hello").await;
        kill(p3, libc::SIGKILL);
        x.expect("hello", Failed).await;
        assert_eq!(x.info("hello").stderr_tail, ["E запуск 3"]);
        x.fin().await;
    }
}
