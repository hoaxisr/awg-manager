//! Надзор за ядром: родитель `awgm-core serve`. Его stderr уходит в syslog роутера (B16), смерть — в
//! `crash.json` (B17), перезапуск — по `rule::next`. Своего stderr нет: о себе — тоже в syslog.

use std::ffi::OsString;
use std::os::unix::fs::DirBuilderExt;
use std::path::PathBuf;
use std::process::{ExitStatus, Stdio};
use std::time::Duration;

use tokio::process::Command;
use tokio::signal::unix::{SignalKind, signal};
use tokio::time::{Instant, sleep_until};

use super::crash::{self, Crash};
use super::notify::{self, Notice, Started, Up};
use super::rule::{self, Action, Exit, Phase};
use super::{CORE_LOCK, SUPERVISOR_LOCK};
use crate::args::{parse_common, under};
use crate::cli::USAGE;
use crate::sys::clock::unix_now;
use crate::sys::flock;
use crate::sys::lines::Lines;
use crate::sys::process::{ended, kill};
use crate::sys::syslog::{Level, Syslog};

/// Срок ядра от запуска до замков групп. До них ядро ничего не ждёт: читает с носителя свой бинарь,
/// `core.json`, `components.xml`, манифесты и каталог, занимает порт, берёт чужие замки без ожидания; роутер
/// и прежние процессы модулей ждёт уже после. Это доли секунды; запас — на медленный USB-носитель
/// при загрузке роутера. Дольше — носитель завис, а init-скрипты стоят за нами в очереди.
pub const START_BOUND: Duration = Duration::from_secs(30);
/// Сколько ждать конца после SIGKILL: процесс, застрявший в ядре ОС, не должен держать `start`.
pub(super) const KILL_BOUND: Duration = Duration::from_secs(5);

const DEV_LOG: &str = "/dev/log";

/// Что запускать и где об этом сказано.
struct Cfg {
    exe: PathBuf,
    args: Vec<OsString>,
    run: PathBuf,
    syslog: PathBuf,
}

/// Внутренняя команда: её зовёт `start`, с теми же флагами.
pub fn run(args: &[&str]) -> Result<(), String> {
    let a = parse_common(args).ok_or_else(|| USAGE.to_owned())?;
    // Один раз: после обновления файла путь по `/proc/self/exe` уже не годится.
    let exe = std::env::current_exe().map_err(|e| format!("путь бинаря ядра: {e}"))?;
    let serve = std::iter::once("serve").chain(args.iter().copied()).map(OsString::from).collect();
    let cfg = Cfg { exe, args: serve, run: under(&a.sys_root, awgm_proto::RUN_DIR), syslog: under(&a.sys_root, DEV_LOG) };
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().map_err(|e| e.to_string())?;
    rt.block_on(async {
        let mut term = signal(SignalKind::terminate()).map_err(|e| format!("SIGTERM: {e}"))?;
        let stop = async move {
            term.recv().await;
        };
        supervise(cfg, stop, |s| notify::tell(&s)).await;
        Ok(())
    })
}

/// `reply` — ответ `start`, ровно один.
async fn supervise(cfg: Cfg, stop: impl Future<Output = ()>, reply: impl FnOnce(Started)) {
    let at = |f: &str, e: std::io::Error| format!("{}: {e}", cfg.run.join(f).display());
    if let Err(e) = std::fs::DirBuilder::new().recursive(true).mode(0o700).create(&cfg.run) {
        return reply(Err(at("", e)));
    }
    // До конца надзора.
    let _lock = match flock::take(&cfg.run.join(SUPERVISOR_LOCK)) {
        Ok(Some(f)) => f,
        Ok(None) => return reply(Ok(Up::Already)),
        Err(e) => return reply(Err(at(SUPERVISOR_LOCK, e))),
    };
    // Ядро без надзора: запущено руками или пережило прежний надзор.
    match flock::holder(&cfg.run.join(CORE_LOCK)) {
        Ok(None) => {}
        Ok(Some(_)) => return reply(Ok(Up::Already)),
        Err(e) => return reply(Err(at(CORE_LOCK, e))),
    }
    let mut stop = std::pin::pin!(stop);
    let mut s = Supervisor { cfg, syslog: None, reply: Some(reply), stopping: false, failed: false, crash: None };
    while s.life(stop.as_mut()).await {}
}

struct Supervisor<R> {
    cfg: Cfg,
    syslog: Option<Syslog>,
    /// `None` — `start` уже ответили.
    reply: Option<R>,
    stopping: bool,
    /// Ядро уже поднимали после отказа с кодом.
    failed: bool,
    /// Авария, после которой ядро запускается снова.
    crash: Option<Crash>,
}

/// Один прогон ядра.
struct Core {
    pid: u32,
    err: Lines,
    notices: Lines,
    phase: Phase,
    /// Последняя строка `E `: с ней ядро выходит с кодом.
    last_e: Option<String>,
}

impl<R: FnOnce(Started)> Supervisor<R> {
    /// Прогон ядра от запуска до решения о следующем: `true` — запустить снова.
    async fn life(&mut self, stop: std::pin::Pin<&mut impl Future<Output = ()>>) -> bool {
        let (status, phase, last_e) = match self.watch(stop).await {
            Ok(end) => end,
            Err(e) => {
                let why = format!("ядро не запустилось: {e}");
                self.say(std::process::id(), Level::Error, &why);
                self.answer(Err(why));
                if let Some(c) = self.crash.take() {
                    self.record(&Crash { restarted: false, ..c });
                }
                return false;
            }
        };
        // Не дождались и после SIGKILL — тот же сигнал.
        let exit = status.map_or(Exit::Signal(libc::SIGKILL), Exit::from);
        let action = rule::next(phase, exit, self.stopping, self.failed);
        let how = ended(status);
        let me = std::process::id();
        match (action, exit) {
            (_, Exit::Code(0 | rule::EXIT_RESTART)) => {}
            (Action::Done, _) => self.say(me, Level::Warn, &format!("ядро остановлено: {how}")),
            (Action::Restart, _) => {
                self.failed |= matches!(exit, Exit::Code(_));
                self.say(me, Level::Error, &format!("ядро упало: {how}; перезапуск"));
            }
            (Action::Stay, _) => {
                let when = if phase == Phase::Ready { "после готовности" } else { "до готовности" };
                self.say(me, Level::Error, &format!("ядро завершилось {when}: {how}; больше не запускается"));
            }
        }
        if action != Action::Done && exit != Exit::Code(rule::EXIT_RESTART) {
            let (signal, code) = match exit {
                Exit::Signal(s) => (Some(s), None),
                Exit::Code(c) => (None, Some(c)),
            };
            // Раньше запуска: новое ядро читает запись на старте.
            let c = Crash { at: unix_now(), signal, code, restarted: action == Action::Restart };
            self.record(&c);
            self.crash = Some(c);
        }
        if action != Action::Restart {
            // Уже отвеченному `start` это ничего не говорит.
            self.answer(Err(match exit {
                Exit::Code(0) => "ядро остановлено раньше, чем запустилось".to_owned(),
                Exit::Code(_) => last_e.unwrap_or_else(|| format!("ядро не запустилось: {how}")),
                Exit::Signal(_) => format!("ядро не запустилось: {how}; подробности — в журнале роутера"),
            }));
        }
        action == Action::Restart
    }

    fn record(&mut self, c: &Crash) {
        if let Err(e) = crash::write(&self.cfg.run, c) {
            self.say(std::process::id(), Level::Warn, &format!("запись об аварии: {e}"));
        }
    }

    /// Статус `None` — процесс не кончился и после SIGKILL.
    async fn watch(&mut self, mut stop: std::pin::Pin<&mut impl Future<Output = ()>>) -> std::io::Result<(Option<ExitStatus>, Phase, Option<String>)> {
        let mut cmd = Command::new(&self.cfg.exe);
        cmd.args(&self.cfg.args).env(notify::SUPERVISED, "1").stdin(Stdio::null()).stdout(Stdio::piped()).stderr(Stdio::piped());
        let mut child = cmd.spawn()?;
        let (Some(pid), Some(out), Some(err)) = (child.id(), child.stdout.take(), child.stderr.take()) else { unreachable!("трубы заданы, процесс не подобран") };
        let mut core = Core { pid, err: Lines::new(err.into_owned_fd()?)?, notices: Lines::new(out.into_owned_fd()?)?, phase: Phase::Starting, last_e: None };
        let mut deadline = Some(Instant::now() + START_BOUND);
        let mut killed = false;
        let status = loop {
            let at = deadline.unwrap_or_else(Instant::now);
            tokio::select! {
                // Поток строк — последним: он не задерживает ни остановку, ни срок.
                biased;
                () = stop.as_mut(), if !self.stopping => {
                    self.stopping = true;
                    kill(pid as i32, libc::SIGTERM);
                }
                s = child.wait() => break s.ok(),
                () = core.notices.readable() => {
                    for l in core.notices.read() {
                        if let Some(port) = core.notice(&l) {
                            deadline = None;
                            self.answer(Ok(Up::New { port }));
                        }
                    }
                }
                () = sleep_until(at), if deadline.is_some() => {
                    if killed {
                        break None;
                    }
                    killed = true;
                    deadline = Some(Instant::now() + KILL_BOUND);
                    let why = format!("ядро не взяло замки за {} с, снято", START_BOUND.as_secs());
                    self.say(std::process::id(), Level::Error, &why);
                    let _ = child.start_kill();
                }
                () = core.err.readable() => {
                    let lines = core.err.read();
                    self.log(&mut core, lines);
                }
            }
        };
        let lines = core.err.drain();
        self.log(&mut core, lines);
        // Мёртвому ядру замки уже не нужны: от его последних слов важна только готовность.
        for l in core.notices.drain() {
            core.notice(&l);
        }
        Ok((status, core.phase, core.last_e))
    }

    /// Строки ядра — от его pid. Без уровня — паника.
    fn log(&mut self, core: &mut Core, lines: Vec<String>) {
        for l in lines {
            if l.starts_with("I ") {
                continue;
            }
            if let Some(t) = l.strip_prefix("W ") {
                self.say(core.pid, Level::Warn, t);
                continue;
            }
            let t = l.strip_prefix("E ");
            self.say(core.pid, Level::Error, t.unwrap_or(&l));
            if let Some(t) = t {
                core.last_e = Some(t.to_owned());
            }
        }
    }

    /// Не доставлена — потеряна: ядро не должно ждать журнала. Сокета могло ещё не быть.
    fn say(&mut self, pid: u32, level: Level, text: &str) {
        if self.syslog.is_none() {
            self.syslog = Syslog::open(&self.cfg.syslog).ok();
        }
        if let Some(s) = &self.syslog {
            let _ = s.send(pid, level, text);
        }
    }

    fn answer(&mut self, s: Started) {
        if let Some(r) = self.reply.take() {
            r(s);
        }
    }
}

impl Core {
    /// Порт — ядро взяло замки.
    fn notice(&mut self, line: &str) -> Option<u16> {
        match serde_json::from_str(line).ok()? {
            Notice::Locked { port } => Some(port),
            Notice::Ready => {
                self.phase = Phase::Ready;
                None
            }
        }
    }
}

#[cfg(test)]
#[path = "supervise_tests.rs"]
mod tests;
