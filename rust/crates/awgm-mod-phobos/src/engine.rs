//! Файл движка: что с ним на носителе (B4, B7, B8) и когда его качать (B2, B3, B5, B9, B10). Один
//! `awgm-fetch` на модуль (B11): пока он работает, новые поводы не копятся.

use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use awgm_proto::core::Core;
use awgm_proto::events::Publish;
use awgm_proto::fetch::file::file_watched;
use awgm_proto::fetch::{FileRequest, Progress};
use awgm_proto::{invalidate, log};
use awgm_store::StoreHandle;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, mpsc};

use crate::cause::{self, Cause};
use crate::data::{Data, OwnedEngine};
use crate::module::Cfg;
use crate::pins::Pin;
use crate::runner::Runner;

pub const RESOURCE: &str = "phobos.state";
const STREAM: &str = "phobos.download";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum State {
    Ready,
    Downloading,
    Missing,
    Damaged,
    Outdated,
}

/// Движок в `GET state`.
#[derive(Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Shown {
    pub state: State,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason_code: Option<Cause>,
    /// Ход идущей загрузки (B67); он же уходит в `phobos.download`.
    #[serde(skip_serializing_if = "Option::is_none")]
    progress: Option<Step>,
    /// Версия, на которой туннели работают, пока это не закреплённая (B68).
    #[serde(skip_serializing_if = "Option::is_none")]
    active_version: Option<String>,
}

#[derive(Clone, Copy, Serialize)]
struct Step {
    done: u64,
    total: u64,
}

/// Отказ: код и текст.
type Refusal = (Cause, String);

struct Status {
    shown: Shown,
    /// Идёт или заказана загрузка.
    busy: bool,
    /// Отказ был по сертификату: до сверки часов любой «ещё не действует» (B5).
    on_clock: bool,
    /// Сверок часов за жизнь модуля: пришедшая во время загрузки тоже считается.
    clock: u64,
}

#[derive(Clone)]
pub struct Engine {
    pub core: Core,
    pub store: StoreHandle<Data>,
    pin: Pin,
    dir: PathBuf,
    /// Общий срок загрузки (B10).
    bound: Duration,
    pub fetch: Option<PathBuf>,
    /// Пакеты установки — по одному (B11). Загрузку движка они не ждут: ссылка живёт 5 минут.
    pub packages: Arc<tokio::sync::Mutex<()>>,
    /// Ему — файл, на котором запускать.
    pub runner: Runner,
    status: Arc<Mutex<Status>>,
    wanted: Arc<Notify>,
}

impl Status {
    /// Новое состояние; повреждённый файл без отказа загрузки несёт свой код.
    fn set(&mut self, state: State, refused: Option<Refusal>) {
        self.shown.state = state;
        (self.shown.reason_code, self.shown.reason) = match refused {
            Some((cause, why)) => (Some(cause), Some(why)),
            None => ((state == State::Damaged).then_some(Cause::EngineDamaged), None),
        };
        self.shown.progress = None;
    }
}

/// Кнопку нажали, пока качается (B9).
#[derive(Debug)]
pub struct Busy;

impl Engine {
    pub fn new(core: Core, store: StoreHandle<Data>, runner: Runner, cfg: Cfg, fetch: Option<PathBuf>) -> Engine {
        let Cfg { dir, pin, bound } = cfg;
        let shown = Shown { state: State::Missing, reason: None, reason_code: None, progress: None, active_version: None };
        let status = Status { shown, busy: false, on_clock: false, clock: 0 };
        Engine { core, store, pin, dir, bound, fetch, packages: Arc::default(), runner, status: Arc::new(Mutex::new(status)), wanted: Arc::default() }
    }

    pub fn version(&self) -> &'static str {
        self.pin.version
    }

    pub fn status(&self) -> Shown {
        self.lock().shown.clone()
    }

    fn lock(&self) -> MutexGuard<'_, Status> {
        self.status.lock().expect("состояние движка не отравлено")
    }

    fn path(&self) -> PathBuf {
        self.dir.join(format!("wg-obfuscator-{}", self.pin.version))
    }

    /// Сверка на старте (B4): до загрузок, поэтому `busy` не бывает.
    pub async fn check(&self) {
        let (state, refused) = self.settle().await;
        self.lock().set(state, refused);
    }

    /// Повод «нет файла» (B3): старт с туннелями, `tunnel.changed`, импорт. Повреждённый файл ждёт кнопки.
    pub fn want(&self) {
        let mut s = self.lock();
        let absent = match s.shown.state {
            State::Missing | State::Outdated => true,
            State::Ready => !self.path().exists(),
            State::Downloading | State::Damaged => false,
        };
        if absent && !s.busy {
            self.start(&mut s);
        }
    }

    /// Кнопка (B9): качает и повреждённый, и целый.
    pub fn download(&self) -> Result<(), Busy> {
        let mut s = self.lock();
        if s.busy {
            return Err(Busy);
        }
        self.start(&mut s);
        Ok(())
    }

    pub fn clock_set(&self) {
        let mut s = self.lock();
        s.clock += 1;
        if s.on_clock && !s.busy {
            self.start(&mut s);
        }
    }

    fn start(&self, s: &mut Status) {
        s.set(State::Downloading, None);
        (s.busy, s.on_clock) = (true, false);
        self.wanted.notify_one();
    }

    /// Очередь загрузок; кончается только вместе с модулем — снятая задача убивает загрузчика.
    pub async fn work(&self) -> std::convert::Infallible {
        loop {
            self.wanted.notified().await;
            let clock = self.lock().clock;
            invalidate::invalidate(&self.core, RESOURCE, "downloading").await;
            let got = self.fetch_file().await;
            let (state, refused) = self.settle().await;
            {
                let mut s = self.lock();
                s.set(state, refused);
                (s.shown.progress, s.busy) = (None, false);
                if let Err((cause, why)) = got {
                    log::warn(format_args!("движок не скачан: {why}"));
                    (s.shown.reason_code, s.shown.reason) = (Some(cause), Some(why));
                    let tls = cause == Cause::DownloadCert;
                    if tls && s.clock != clock {
                        self.start(&mut s);
                    } else {
                        s.on_clock = tls;
                    }
                }
            }
            invalidate::invalidate(&self.core, RESOURCE, "engine").await;
        }
    }

    async fn fetch_file(&self) -> Result<(), Refusal> {
        let program = self.fetch.as_deref();
        let program = program.ok_or_else(|| (Cause::LoaderFailed, "загрузчик awgm-fetch неизвестен: нет AWGM_FETCH".into()))?;
        fs::create_dir_all(&self.dir)
            .map_err(|e| (cause::write(&e, Cause::EngineSaveFailed), format!("каталог движка: {e}")))?;
        let request = FileRequest {
            url: self.pin.url.to_owned(),
            out: self.path(),
            max: self.pin.size,
            sha256: Some(self.pin.sha256.to_owned()),
            size: Some(self.pin.size),
            headers: Default::default(),
            interface: None,
            dns: None,
        };
        let (tx, mut rx) = mpsc::unbounded_channel();
        let load = file_watched(program, &request, self.bound, std::future::pending(), move |step| {
            if let Progress::Download { done, total } = step {
                let step = Step { done, total };
                self.lock().shown.progress = Some(step);
                let _ = tx.send(step);
            }
        });
        let show = async {
            while let Some(step) = rx.recv().await {
                let data = serde_json::json!(step);
                if let Err(e) = self.core.publish(&Publish::Stream { stream: STREAM.into(), data }).await {
                    log::warn(format_args!("ход загрузки не опубликован: {e}"));
                }
            }
        };
        let (loaded, ()) = tokio::join!(load, show);
        loaded.map_err(cause::download)
    }

    /// Что на носителе; сверенный файл закреплённой версии берётся в работу (B8), и процессы узнают свой файл.
    async fn settle(&self) -> (State, Option<Refusal>) {
        let path = self.path();
        let found = digest(&path);
        let mut reason = None;
        if matches!(&found, Ok(Some(sum)) if sum == self.pin.sha256) {
            match self.adopt(&path).await {
                Ok(()) => {
                    self.lock().shown.active_version = None;
                    return (State::Ready, None);
                }
                Err(refused) => {
                    log::warn(&refused.1);
                    reason = Some(refused);
                }
            }
        }
        self.lock().shown.active_version = None;
        // Прежняя версия, на которой можно работать, пока новой нет (B7) или её не взять в работу (B8).
        if let Some(old) = self.store.get().owned.engine.clone().filter(|o| o.sha256 != self.pin.sha256) {
            match digest(&old.path) {
                Ok(Some(sum)) if sum == old.sha256 => {
                    self.lock().shown.active_version = Some(old.version).filter(|v| v != self.pin.version);
                    self.runner.engine(Some(old.path)).await;
                    return (State::Outdated, reason);
                }
                Ok(None) => {}
                _ => {
                    self.runner.engine(None).await;
                    return (State::Damaged, reason);
                }
            }
        }
        self.runner.engine(None).await;
        match found {
            _ if reason.is_some() => (State::Missing, reason),
            Ok(None) => (State::Missing, None),
            Ok(Some(_)) => (State::Damaged, None),
            Err(e) => (State::Damaged, Some((Cause::EngineDamaged, format!("файл движка не читается: {e}")))),
        }
    }

    /// Права, запись в `owned`, перезапуск процессов на новом файле, и только потом уборка всего прочего в
    /// каталоге движка: прежних файлов и их `.part` (B8).
    async fn adopt(&self, path: &Path) -> Result<(), Refusal> {
        fs::set_permissions(path, Permissions::from_mode(0o755))
            .map_err(|e| (cause::write(&e, Cause::EngineSaveFailed), format!("права файла движка: {e}")))?;
        let engine =
            OwnedEngine { version: self.pin.version.to_owned(), sha256: self.pin.sha256.to_owned(), path: path.to_owned() };
        self.store
            .update(move |d| {
                d.owned.engine = Some(engine);
                Ok::<(), std::convert::Infallible>(())
            })
            .await
            .map_err(|e| (cause::stored(&e), format!("файл данных: {e}")))?;
        self.runner.engine(Some(path.to_owned())).await;
        let others = fs::read_dir(&self.dir).into_iter().flatten().flatten().map(|e| e.path()).filter(|p| p != path);
        for old in others {
            if let Err(e) = fs::remove_file(&old) {
                log::warn(format_args!("прежний файл {}: {e}", old.display()));
            }
        }
        Ok(())
    }
}

/// SHA-256 файла; `None` — файла нет. ponytail: файл читается в память целиком (0,8 МБ).
fn digest(path: &Path) -> std::io::Result<Option<String>> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect())),
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e),
    }
}
