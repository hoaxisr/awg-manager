//! Процессы движка, по одному на туннель (B39–B53): что должно работать, решают запись туннеля в ядре,
//! параметры и сверенный файл движка. Приводит к этому один проход [`Runner::settle`] — по событию,
//! действию человека или концу процесса; таймеров и опроса нет.

use std::collections::{BTreeMap, VecDeque};
use std::convert::Infallible;
use std::fs;
use std::io::ErrorKind;
use std::path::PathBuf;
use std::process::Command;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_proto::child::{self, Line, Process};
use awgm_proto::core::{Core, CoreError};
use awgm_proto::log;
use awgm_proto::tunnel::{Tunnel, TunnelId};
use awgm_store::StoreHandle;
use tokio::sync::mpsc::{self, UnboundedReceiver, UnboundedSender};

use crate::cause::{self, Cause as Why};
use crate::conf;
use crate::data::Data;

mod unit;

use unit::{Running, Seen, Spec, Unit};

/// Движок принял порт и работает (B44): `--ready-fd` у него нет.
const READY: &str = "WireGuard obfuscator successfully started";
/// Сколько последних жалоб движка идёт в причину (B50).
const COMPLAINTS: usize = 3;

/// Процесс туннеля, каким его видно снаружи; нет записи — процесса нет и не было отказа.
#[derive(Clone, PartialEq)]
pub enum Phase {
    Starting,
    Running,
    Failed(Why, String),
}

/// Что видно без ожидания: остановка держит `fleet` до трёх секунд.
#[derive(Default)]
struct Shown {
    engine: bool,
    phases: BTreeMap<TunnelId, Phase>,
}

/// Повод для прохода.
#[derive(Clone, Copy, PartialEq)]
enum Cause {
    Event,
    /// Правка и импорт: право на перезапуск возвращается, работающий без перемен процесс не трогается.
    Edit,
    /// «Запустить»: и работающий перезапускается — иначе с молчащим движком ничего не сделать (B44).
    Start,
}

/// Что сделать в очереди модуля: слова процессов и действия человека.
pub struct Said(What);

enum What {
    Ready(TunnelId, u32),
    /// С последними жалобами движка.
    Ended(TunnelId, u32, Vec<String>),
    Act(TunnelId, Cause),
}

/// Туннель после прохода.
#[derive(Default)]
pub struct Outcome {
    /// Сменилось то, что видно на странице.
    pub changed: bool,
    pub enabled: bool,
}

#[derive(Clone)]
pub struct Runner(Arc<Inner>);

struct Inner {
    core: Core,
    store: StoreHandle<Data>,
    run_dir: PathBuf,
    said: UnboundedSender<Said>,
    /// Держат проходы очереди и смена движка ([`Runner::engine`]): остановка и запуск друг друга ждут.
    fleet: tokio::sync::Mutex<Fleet>,
    shown: Mutex<Shown>,
}

#[derive(Default)]
struct Fleet {
    engine: Option<PathBuf>,
    units: BTreeMap<TunnelId, Unit>,
    last_run: u32,
}

impl Runner {
    pub fn new(core: Core, store: StoreHandle<Data>, run_dir: PathBuf) -> (Runner, UnboundedReceiver<Said>) {
        let (said, heard) = mpsc::unbounded_channel();
        let inner = Inner { core, store, run_dir, said, fleet: Default::default(), shown: Default::default() };
        (Runner(Arc::new(inner)), heard)
    }

    fn shown(&self) -> MutexGuard<'_, Shown> {
        self.0.shown.lock().expect("под этим замком не паникуют")
    }

    fn show(&self, id: &TunnelId, phase: Option<Phase>) {
        let mut shown = self.shown();
        match phase {
            Some(phase) => shown.phases.insert(id.clone(), phase),
            None => shown.phases.remove(id),
        };
    }

    /// Есть ли движок, на котором можно запускать, и процесс туннеля.
    pub fn look(&self, id: &TunnelId) -> (bool, Option<Phase>) {
        let shown = self.shown();
        (shown.engine, shown.phases.get(id).cloned())
    }

    /// Параметры сохранены: импорт или правка.
    pub fn edited(&self, id: TunnelId) {
        self.act(id, Cause::Edit);
    }

    pub fn start(&self, id: TunnelId) {
        self.act(id, Cause::Start);
    }

    fn act(&self, id: TunnelId, cause: Cause) {
        // Приёмника нет — модуль останавливается: запускать уже нечего.
        let _ = self.0.said.send(Said(What::Act(id, cause)));
    }

    /// Всё к записям ядра: на старте и на каждом `connected` (B59, B60). Ответ — сменилось ли видное на странице.
    pub async fn all(&self) -> Result<bool, CoreError> {
        // Свои — до чтения списка: туннеля, созданного импортом между ними, в списке ещё нет, а стирать его
        // параметры нельзя.
        let mine: Vec<TunnelId> = self.0.store.get().tunnels.keys().cloned().collect();
        let list = self.0.core.tunnels().await?;
        let mut changed = false;
        for id in mine {
            changed |= match list.iter().find(|t| t.id == id) {
                Some(t) => self.apply(&id, Some(t), Cause::Event).await.changed,
                None => self.forget(&id).await,
            };
        }
        Ok(changed)
    }

    /// `tunnel.changed`: чужой туннель и без параметров — мимо.
    pub async fn changed(&self, id: &TunnelId) -> Outcome {
        if !self.0.store.get().tunnels.contains_key(id) {
            return Outcome::default();
        }
        self.refresh(id, Cause::Event).await
    }

    /// Туннеля больше нет: процесс остановлен, параметры стёрты (B47).
    pub async fn forget(&self, id: &TunnelId) -> bool {
        let mut fleet = self.0.fleet.lock().await;
        if let Some(unit) = fleet.units.get_mut(id) {
            unit.stop().await;
            fleet.units.remove(id);
        }
        self.erase(id);
        drop(fleet);
        self.show(id, None);
        if !self.0.store.get().tunnels.contains_key(id) {
            return false;
        }
        let gone = id.clone();
        let erased = self.0.store.update(move |d| {
            d.tunnels.remove(&gone);
            Ok::<(), Infallible>(())
        });
        if let Err(e) = erased.await {
            log::warn(format_args!("параметры удалённого туннеля {id} не стёрты: {e}"));
        }
        true
    }

    /// Файл, на котором запускать; работающие на прежнем перезапускаются по одному (B8). `None` — сверенного
    /// нет: новых запусков не будет, работающие остаются.
    pub async fn engine(&self, file: Option<PathBuf>) {
        let mut fleet = self.0.fleet.lock().await;
        self.shown().engine = file.is_some();
        fleet.engine = file;
        for id in fleet.units.keys().cloned().collect::<Vec<_>>() {
            self.settle(&mut fleet, &id, Cause::Event).await;
        }
    }

    /// Ответ — как у [`Runner::all`].
    pub async fn hear(&self, Said(what): Said) -> bool {
        match what {
            What::Ready(id, run) => {
                let changed = self.0.fleet.lock().await.runs(&id, run);
                if changed {
                    self.show(&id, Some(Phase::Running));
                }
                changed
            }
            What::Ended(id, run, complaints) => self.ended(id, run, complaints).await,
            What::Act(id, cause) => self.refresh(&id, cause).await.changed,
        }
    }

    /// Все процессы — разом (B61). Звать, когда проходов больше нет: брошенный посреди остановки проход
    /// свой процесс не теряет.
    pub async fn stop(&self) {
        let mut fleet = self.0.fleet.lock().await;
        for unit in fleet.units.values_mut() {
            unit.leave();
        }
        for (id, unit) in &mut fleet.units {
            unit.stop().await;
            self.erase(id);
        }
    }

    fn conf_path(&self, id: &TunnelId) -> PathBuf {
        self.0.run_dir.join(format!("{id}.conf"))
    }

    /// Файл запуска без процесса не нужен (R136). Звать после выхода прежнего и под замком `fleet`: запуск
    /// пишет файл под ним же.
    fn erase(&self, id: &TunnelId) {
        let path = self.conf_path(id);
        match fs::remove_file(&path) {
            Err(e) if e.kind() != ErrorKind::NotFound => {
                log::warn(format_args!("туннель {id}: файл запуска {} не удалён: {e}", path.display()));
            }
            _ => {}
        }
    }

    /// Запись туннеля из ядра; `None` — его нет. Не прочитана — отказ уже в журнале.
    async fn read(&self, id: &TunnelId) -> Result<Option<Tunnel>, ()> {
        match self.0.core.tunnel(id).await {
            Ok(t) => Ok(Some(t)),
            Err(CoreError::Api { status: 404, .. }) => Ok(None),
            Err(e) => {
                log::warn(format_args!("туннель {id} не прочитан: {e}"));
                Err(())
            }
        }
    }

    async fn refresh(&self, id: &TunnelId, cause: Cause) -> Outcome {
        match self.read(id).await {
            Ok(Some(t)) => self.apply(id, Some(&t), cause).await,
            Ok(None) => Outcome { changed: self.forget(id).await, enabled: false },
            // Человек ждёт запуска и по прежней записи.
            Err(()) => self.apply(id, None, cause).await,
        }
    }

    /// `now` — свежая запись; `None` — остаётся прежняя.
    async fn apply(&self, id: &TunnelId, now: Option<&Tunnel>, cause: Cause) -> Outcome {
        let mut fleet = self.0.fleet.lock().await;
        let before = self.look(id);
        let unit = fleet.units.entry(id.clone()).or_default();
        let known = now.map(Seen::of).filter(|now| unit.seen.as_ref() != Some(now));
        let changed = known.is_some();
        unit.seen = known.or(unit.seen.take());
        let enabled = unit.seen.as_ref().is_some_and(|s| s.enabled);
        self.settle(&mut fleet, id, cause).await;
        Outcome { changed: changed || self.look(id) != before, enabled }
    }

    /// Текст конфига и выход (B40, B41); `None` — процесс не нужен.
    fn wanted(&self, id: &TunnelId, seen: &Seen) -> Option<Result<(String, Option<String>), &'static str>> {
        let data = self.0.store.get();
        let (params, port, target) = (data.tunnels.get(id)?, seen.relay_port?, seen.endpoint?);
        seen.enabled.then(|| conf::render(params, port, target).map(|text| (text, seen.wan.clone())))
    }

    /// Процесс туннеля — к тому, каким он должен быть, и без процесса — без файла запуска.
    async fn settle(&self, fleet: &mut Fleet, id: &TunnelId, cause: Cause) {
        self.bring(fleet, id, cause).await;
        if fleet.units.get(id).is_some_and(|u| u.running.is_none()) {
            self.erase(id);
        }
    }

    /// Без перемен не трогается ни работающий (B46), ни отказавший (B49).
    async fn bring(&self, fleet: &mut Fleet, id: &TunnelId, cause: Cause) {
        let engine = fleet.engine.clone();
        let Some(unit) = fleet.units.get_mut(id) else { return };
        let (conf, wan) = match unit.seen.as_ref().and_then(|seen| self.wanted(id, seen)) {
            Some(Ok(wanted)) => wanted,
            nothing => {
                unit.stop().await;
                (unit.launched, unit.spent) = (None, false);
                self.show(id, nothing.and_then(Result::err).map(|why| Phase::Failed(Why::KeyInvalid, why.to_owned())));
                return;
            }
        };
        if cause != Cause::Event {
            unit.spent = false;
        }
        let same = unit.launched.as_ref();
        let same = same.is_some_and(|l| l.conf == conf && l.wan == wan && engine.as_ref().is_none_or(|e| *e == l.engine));
        let leave = match cause {
            Cause::Event => true,
            Cause::Edit => unit.running.is_some(),
            Cause::Start => false,
        };
        if same && (leave || engine.is_none()) {
            return;
        }
        // Новый — только после выхода прежнего: порт у них один (B51).
        unit.stop().await;
        (unit.launched, unit.spent) = (None, false);
        let Some(engine) = engine else { return self.show(id, None) };
        self.launch(fleet, id, Spec { engine, conf, wan });
    }

    fn launch(&self, fleet: &mut Fleet, id: &TunnelId, spec: Spec) {
        fleet.last_run += 1;
        let run = fleet.last_run;
        let Some(unit) = fleet.units.get_mut(id) else { return };
        // До запуска: рукопожатие прежнего процесса новым не считается (B48).
        let since = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
        let phase = match self.spawn(id, run, &spec) {
            Ok(process) => {
                unit.running = Some(Running { process, run, since });
                unit.launched = Some(spec);
                Phase::Starting
            }
            // `launched` пуст: не запустившееся вовсе пробуется на следующем поводе.
            Err((cause, why)) => {
                log::warn(format_args!("туннель {id}: {why}"));
                Phase::Failed(cause, why)
            }
        };
        self.show(id, Some(phase));
    }

    /// В командной строке — только путь конфига (B43); ключ из строк движка вырезан (B52).
    fn spawn(&self, id: &TunnelId, run: u32, spec: &Spec) -> Result<Process, (Why, String)> {
        let path = self.conf_path(id);
        child::write_config(&path, &spec.conf)
            .map_err(|e| (cause::write(&e, Why::StartFailed), format!("конфиг движка {}: {e}", path.display())))?;
        let key = self.0.store.get().tunnels.get(id).map(|p| p.key.clone()).unwrap_or_default();
        let mut command = Command::new(&spec.engine);
        command.arg("--config").arg(&path);
        let complaints: Arc<Mutex<VecDeque<String>>> = Arc::default();
        let (said, told, heard, me) = (self.0.said.clone(), self.0.said.clone(), complaints.clone(), id.clone());
        let line = move |line: &Line<'_>| {
            log::info(format_args!("phobos[{me}]: {line}"));
            if line.is(|raw| parts(raw) == Some(("I", READY))) {
                let _ = said.send(Said(What::Ready(me.clone(), run)));
            } else if line.is(|raw| parts(raw).is_some_and(|(level, _)| level == "E")) {
                let line = line.to_string();
                let mut heard = heard.lock().expect("под этим замком не паникуют");
                if heard.len() == COMPLAINTS {
                    heard.pop_front();
                }
                heard.push_back(parts(&line).map_or(line.as_str(), |(_, text)| text).to_owned());
            }
        };
        let id = id.clone();
        let ended = move || {
            let last = std::mem::take(&mut *complaints.lock().expect("под этим замком не паникуют"));
            let _ = told.send(Said(What::Ended(id, run, last.into())));
        };
        Process::spawn("wg-obfuscator", command, key, line, ended)
            .map_err(|e| (cause::spawn(&e), format!("движок не запустился: {e}")))
    }

    /// Процесс вышел сам (B48–B50); об остановленном модулем он уже не свой.
    async fn ended(&self, id: TunnelId, run: u32, complaints: Vec<String>) -> bool {
        if !self.0.fleet.lock().await.runs(&id, run) {
            return false;
        }
        // Запись — на миг падения: в ней и рукопожатие, и не выключен ли туннель.
        let now = match self.read(&id).await {
            Ok(None) => return self.forget(&id).await,
            read => read.ok().flatten(),
        };
        let mut fleet = self.0.fleet.lock().await;
        let was_ready = self.look(&id).1 == Some(Phase::Running);
        let Some(unit) = fleet.units.get_mut(&id).filter(|u| u.runs(run)) else { return false };
        let since = unit.running.as_ref().map_or(0, |r| r.since);
        let served = now.as_ref().and_then(|t| t.handshake).is_some_and(|h| h > since);
        let port = unit.seen.as_ref().and_then(|s| s.relay_port);
        if let Some(now) = &now {
            unit.seen = Some(Seen::of(now));
        }
        let how = unit.stop().await;
        let spec = unit.launched.take();
        let again = was_ready && (!unit.spent || served);
        if !again {
            let why = if complaints.is_empty() { how.unwrap_or_default() } else { complaints.join("; ") };
            log::warn(format_args!("туннель {id}: движок не работает: {why}"));
            self.show(&id, Some(Phase::Failed(cause::ended(port), why)));
            unit.launched = spec.clone();
        }
        self.settle(&mut fleet, &id, Cause::Event).await;
        if again && let Some(unit) = fleet.units.get_mut(&id) {
            // Запись успела смениться — это уже новый повод, а не повтор.
            unit.spent = unit.launched.is_some() && unit.launched == spec;
        }
        true
    }
}

impl Fleet {
    /// Это нынешний процесс туннеля, а не остановленный раньше.
    fn runs(&self, id: &TunnelId, run: u32) -> bool {
        self.units.get(id).is_some_and(|u| u.runs(run))
    }
}

/// Уровень и текст строки движка `[<секция>][<уровень>] <текст>`.
fn parts(line: &str) -> Option<(&str, &str)> {
    line.strip_prefix('[')?.split_once("][")?.1.split_once("] ")
}

#[cfg(test)]
pub(crate) mod tests;
