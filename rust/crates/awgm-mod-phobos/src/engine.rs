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
use awgm_proto::fetch::file::{Fail, FileError, FileErrorKind, file_watched};
use awgm_proto::fetch::{FileRequest, Progress};
use awgm_proto::{invalidate, log};
use awgm_store::StoreHandle;
use serde::Serialize;
use sha2::{Digest, Sha256};
use tokio::sync::{Notify, mpsc};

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

#[derive(Clone)]
struct Status {
    state: State,
    reason: Option<String>,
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
    /// Один `awgm-fetch` на модуль (B11): движок и пакет установки по очереди.
    pub fetching: Arc<tokio::sync::Mutex<()>>,
    /// Ему — файл, на котором запускать.
    pub runner: Runner,
    status: Arc<Mutex<Status>>,
    wanted: Arc<Notify>,
}

/// Кнопку нажали, пока качается (B9).
#[derive(Debug)]
pub struct Busy;

impl Engine {
    pub fn new(core: Core, store: StoreHandle<Data>, runner: Runner, cfg: Cfg, fetch: Option<PathBuf>) -> Engine {
        let Cfg { dir, pin, bound } = cfg;
        let status = Status { state: State::Missing, reason: None, busy: false, on_clock: false, clock: 0 };
        Engine { core, store, pin, dir, bound, fetch, fetching: Arc::default(), runner, status: Arc::new(Mutex::new(status)), wanted: Arc::default() }
    }

    pub fn version(&self) -> &'static str {
        self.pin.version
    }

    pub fn status(&self) -> (State, Option<String>) {
        let s = self.lock();
        (s.state, s.reason.clone())
    }

    fn lock(&self) -> MutexGuard<'_, Status> {
        self.status.lock().expect("состояние движка не отравлено")
    }

    fn path(&self) -> PathBuf {
        self.dir.join(format!("wg-obfuscator-{}", self.pin.version))
    }

    /// Сверка на старте (B4): до загрузок, поэтому `busy` не бывает.
    pub async fn check(&self) {
        let (state, reason) = self.settle().await;
        let mut s = self.lock();
        (s.state, s.reason) = (state, reason);
    }

    /// Повод «нет файла» (B3): старт с туннелями, `tunnel.changed`, импорт. Повреждённый файл ждёт кнопки.
    pub fn want(&self) {
        let mut s = self.lock();
        let absent = match s.state {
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
        (s.state, s.reason, s.busy, s.on_clock) = (State::Downloading, None, true, false);
        self.wanted.notify_one();
    }

    /// Очередь загрузок; кончается только вместе с модулем — снятая задача убивает загрузчика.
    pub async fn work(&self) -> std::convert::Infallible {
        loop {
            self.wanted.notified().await;
            let clock = self.lock().clock;
            invalidate::invalidate(&self.core, RESOURCE, "downloading").await;
            let got = {
                let _one = self.fetching.lock().await;
                self.fetch_file().await
            };
            let (state, refused) = self.settle().await;
            {
                let mut s = self.lock();
                (s.state, s.reason, s.busy) = (state, refused, false);
                if let Err((why, tls)) = got {
                    log::warn(format_args!("движок не скачан: {why}"));
                    s.reason = Some(why);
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

    /// Отказ — причина и «сертификат ли».
    async fn fetch_file(&self) -> Result<(), (String, bool)> {
        let other = |why: String| (why, false);
        let program = self.fetch.as_deref().ok_or_else(|| other("загрузчик awgm-fetch неизвестен: нет AWGM_FETCH".into()))?;
        fs::create_dir_all(&self.dir).map_err(|e| other(format!("каталог движка: {e}")))?;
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
                let _ = tx.send((done, total));
            }
        });
        let show = async {
            while let Some((done, total)) = rx.recv().await {
                let data = serde_json::json!({"done": done, "total": total});
                if let Err(e) = self.core.publish(&Publish::Stream { stream: STREAM.into(), data }).await {
                    log::warn(format_args!("ход загрузки не опубликован: {e}"));
                }
            }
        };
        let (loaded, ()) = tokio::join!(load, show);
        loaded.map_err(refusal)
    }

    /// Что на носителе; сверенный файл закреплённой версии берётся в работу (B8), и процессы узнают свой файл.
    async fn settle(&self) -> (State, Option<String>) {
        let path = self.path();
        let found = digest(&path);
        let mut reason = None;
        if matches!(&found, Ok(Some(sum)) if sum == self.pin.sha256) {
            match self.adopt(&path).await {
                Ok(()) => return (State::Ready, None),
                Err(why) => {
                    log::warn(&why);
                    reason = Some(why);
                }
            }
        }
        // Прежняя версия, на которой можно работать, пока новой нет (B7) или её не взять в работу (B8).
        if let Some(old) = self.store.get().owned.engine.clone().filter(|o| o.sha256 != self.pin.sha256) {
            match digest(&old.path) {
                Ok(Some(sum)) if sum == old.sha256 => {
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
            Err(e) => (State::Damaged, Some(format!("файл движка не читается: {e}"))),
        }
    }

    /// Права, запись в `owned`, перезапуск процессов на новом файле, и только потом уборка всего прочего в
    /// каталоге движка: прежних файлов и их `.part` (B8).
    async fn adopt(&self, path: &Path) -> Result<(), String> {
        fs::set_permissions(path, Permissions::from_mode(0o755)).map_err(|e| format!("права файла движка: {e}"))?;
        let engine =
            OwnedEngine { version: self.pin.version.to_owned(), sha256: self.pin.sha256.to_owned(), path: path.to_owned() };
        self.store
            .update(move |d| {
                d.owned.engine = Some(engine);
                Ok::<(), std::convert::Infallible>(())
            })
            .await
            .map_err(|e| format!("файл данных: {e}"))?;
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

fn refusal(e: FileError) -> (String, bool) {
    // stderr загрузчика: имя узла и причина, секретов в адресе движка нет.
    let said = String::from_utf8_lossy(&e.stderr);
    let said = said.trim();
    match e.kind {
        FileErrorKind::Io(e) => (format!("загрузчик не запустился: {e}"), false),
        FileErrorKind::Stopped => ("загрузка снята".into(), false),
        FileErrorKind::Timeout => ("загрузка не уложилась в срок".into(), false),
        FileErrorKind::Failed { fail, .. } => {
            let why = if said.is_empty() { fail.reason().to_owned() } else { format!("{}: {said}", fail.reason()) };
            (why, fail == Fail::Tls)
        }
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
