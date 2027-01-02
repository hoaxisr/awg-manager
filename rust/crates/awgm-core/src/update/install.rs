//! Установка новой версии (B29–B33, B35): ядро качает пакет и отдаёт его сценарию (`apply`), который это ядро и
//! остановит. Слот операций — общий с компонентами. Повторов и отката нет: отказ до сценария ничего не меняет, после
//! него службу поднимает сценарий.

use std::io;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::Arc;

use awgm_proto::RUN_DIR;
use awgm_proto::error::Code;
use awgm_proto::fetch::file::{FileErrorKind, file_watched};
use awgm_proto::fetch::{FileRequest, Progress};
use awgm_proto::opkg::compare_versions;
use serde::Serialize;
use serde_json::json;
use tokio::process::{Child, Command};
use tokio::sync::oneshot;
use tokio::task::spawn_blocking;

use super::check::{Found, Inner, Outcome as Checked, Updates, changed};
use super::index::{Entry, MAX_IPK};
use super::outcome::{self, LOCK_FILE, Outcome, Stage};
use super::package;
use crate::args::under;
use crate::auth::access::detached;
use crate::bus::Event;
use crate::http::{ApiError, no_space, refused};
use crate::log;
use crate::module::install::{FETCH_BOUND, Installer, OpError, Refused, Reserved, fetch_exit, fetch_overdue};
use crate::run::leftovers::CORE_BIN;
use crate::run::start::detach;
use crate::sys::flock;
use crate::sys::process::{arg_after, ended};
use crate::sys::sync::lock;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Step {
    Download,
    Verify,
    /// Идёт сценарий.
    Install,
}

/// Идущее обновление: в `GET /api/update` и в потоке `update:progress`. У шага без меры `done` и `total` — 0.
#[derive(Debug, Clone, Serialize)]
pub struct Operation {
    version: String,
    step: Step,
    done: u64,
    total: u64,
}

struct Job {
    entry: Entry,
    url: String,
    ipk: PathBuf,
}

/// Что застало новое ядро.
pub(super) struct Before {
    result: Option<Outcome>,
    /// Сценарий, запустивший это ядро, ещё идёт: какую версию ставит и когда кончится.
    script: Option<(String, oneshot::Receiver<()>)>,
}

impl Updates {
    /// Поставить `version`. Возврат — загрузка началась; дальше её ни обрыв клиента, ни панель не прерывают.
    pub async fn install(&self, installer: &Installer, version: String) -> Result<(), ApiError> {
        // Сценарий прежнего ядра слота не держит.
        if lock(&self.0.state).operation.is_some() {
            return Err(refused("", Refused::Busy));
        }
        // Раньше проверки: два нажатия — одна загрузка.
        let slot = installer.reserve("core").map_err(|e| refused("", e))?;
        let (x, installer) = (self.0.clone(), installer.clone());
        detached(async move {
            let job = x.prepare(version, installer).await?;
            let run = under(&x.root, RUN_DIR);
            // Итог прежней попытки к этой не относится: оборвись она, показать было бы его.
            outcome::remove(&run).map_err(|e| ApiError::new(Code::Internal, format!("итог прежнего обновления: {e}")))?;
            lock(&x.state).result = None;
            x.step(&job.entry.version, Step::Download, 0, job.entry.size);
            tokio::spawn(async move { x.run(slot, job).await });
            Ok(())
        })
        .await
    }
}

impl Inner {
    /// Просят то, что в индексе сейчас, и оно поместится.
    async fn prepare(&self, version: String, installer: Installer) -> Result<Job, ApiError> {
        let stale = |latest: Option<String>| ApiError::new(Code::Stale, "в репозитории уже другая версия").with_details(json!({ "latest": latest }));
        let (feed, entry) = match self.check(false).await {
            None => return Err(refused("", Refused::Closed)),
            Some(Found { feed: Some(feed), outcome: Checked::Newer(e) }) if e.version == version => (feed, e),
            Some(Found { outcome: Checked::Newer(e), .. }) => return Err(stale(Some(e.version))),
            Some(Found { outcome: Checked::Failed(e), .. }) => return Err(ApiError::new(Code::DownloadFailed, e.message)),
            Some(Found { outcome: Checked::UpToDate | Checked::Absent, .. }) => return Err(stale(None)),
        };
        let job = Job { url: feed.file_url(&entry.filename), ipk: package::path(&self.root, &entry.version), entry };
        let (root, e) = (self.root.clone(), job.entry.clone());
        let short = spawn_blocking(move || package::no_room(&root, &e, |dir| installer.space(dir))).await;
        match short.map_err(|e| ApiError::new(Code::Internal, format!("место: {e}")))? {
            Some((need, have)) => Err(no_space(need, have)),
            None => Ok(job),
        }
    }

    async fn run(&self, mut slot: Reserved, job: Job) {
        let r = self.perform(&mut slot, &job).await;
        if let Some(Outcome { message: Some(m), .. }) = &r {
            log::error(format_args!("обновление до {}: {m}", job.entry.version));
        }
        self.finished(r, || drop(slot));
    }

    /// `free` — освободить слот: событие зовёт панель уже к свободному.
    fn finished(&self, result: Option<Outcome>, free: impl FnOnce()) {
        {
            let mut s = lock(&self.state);
            s.operation = None;
            s.result = result;
        }
        free();
        self.bus.publish(changed("finished"));
    }

    /// `None` — ядро останавливается: недокачанное ждёт следующей попытки, а начатый сценарий кончит без него.
    async fn perform(&self, slot: &mut Reserved, job: &Job) -> Option<Outcome> {
        let version = &job.entry.version;
        let failed = |stage, code, message| Some(Outcome::failed(version, (self.now)(), stage, code, message));
        match self.download(slot, job).await {
            Ok(true) if !slot.stopping() => {}
            Ok(_) => return None,
            Err(e) => return failed(Stage::Download, e.code, e.message),
        }
        self.step(version, Step::Install, 0, 0);
        let mut script = match self.launch(job) {
            Ok(c) => c,
            Err(e) => {
                self.sweep().await;
                return failed(Stage::Install, Code::Internal, format!("сценарий обновления: {e}"));
            }
        };
        let status = tokio::select! {
            s = script.wait() => s.ok(),
            () = slot.stopped() => return None,
        };
        let done = outcome::read(&under(&self.root, RUN_DIR));
        if done.is_none() {
            self.sweep().await;
            return failed(Stage::Install, Code::Internal, format!("сценарий обновления прерван: {}", ended(status)));
        }
        done
    }

    /// `false` — прервана остановкой ядра.
    async fn download(&self, slot: &mut Reserved, job: &Job) -> Result<bool, OpError> {
        let (e, via) = (&job.entry, self.via.setting());
        let interface = self.via.interface(via.as_ref()).await.map_err(|e| OpError::new(Code::DownloadFailed, e.to_string()))?;
        let req = FileRequest {
            url: job.url.clone(),
            out: job.ipk.clone(),
            max: MAX_IPK,
            sha256: Some(e.sha256.clone()),
            size: Some(e.size),
            headers: Default::default(),
            interface,
            dns: None,
        };
        let watch = |p| match p {
            Progress::Download { done, total } => self.step(&e.version, Step::Download, done, total),
            Progress::Verify => self.step(&e.version, Step::Verify, 0, 0),
            _ => {}
        };
        let Err(e) = file_watched(&self.fetch, &req, FETCH_BOUND, slot.stopped(), watch).await else { return Ok(true) };
        match e.kind {
            FileErrorKind::Stopped => Ok(false),
            FileErrorKind::Timeout => Err(fetch_overdue()),
            FileErrorKind::Io(io) => Err(OpError::new(Code::Internal, format!("{}: {io}", self.fetch.display()))),
            FileErrorKind::Failed { status, .. } => fetch_exit(status, e.stderr).map(|()| true),
        }
    }

    /// Свой сеанс и без сигнала о смерти родителя: `prerm` остановит ядро, сценарий обязан остаться.
    fn launch(&self, job: &Job) -> io::Result<Child> {
        let path = under(&self.root, RUN_DIR).join(LOCK_FILE);
        if let Some(pid) = flock::holder(&path)? {
            return Err(io::Error::other(format!("уже идёт, процесс {pid}")));
        }
        let mut cmd = Command::new(under(&self.root, CORE_BIN));
        cmd.args(["self-update", "--version", &job.entry.version, "--ipk"]).arg(&job.ipk).arg("--sys-root").arg(&self.root);
        cmd.stdin(Stdio::null()).stdout(Stdio::null()).stderr(Stdio::null());
        let hold = flock::hold(&path)?;
        // SAFETY: оба пригодны между `fork` и `exec`: только системные вызовы.
        unsafe { cmd.pre_exec(detach).pre_exec(hold) };
        cmd.spawn()
    }

    async fn sweep(&self) {
        let root = self.root.clone();
        let _ = spawn_blocking(move || package::sweep(&root, None)).await;
    }

    /// Новый шаг — подсказка всем; ход — только зрителям.
    fn step(&self, version: &str, step: Step, done: u64, total: u64) {
        let op = Operation { version: version.to_owned(), step, done, total };
        if self.bus.viewers() {
            self.bus.publish(Event::Stream { name: "update:progress".to_owned(), data: json!(op) });
        }
        let before = lock(&self.state).operation.replace(op);
        if before.is_none_or(|b| b.step != step) {
            self.bus.publish(changed("operation"));
        }
    }

    /// Старт ядра: итог прежнего обновления либо ещё идущий сценарий, который это ядро и запустил.
    pub(super) async fn resume(self: &Arc<Self>) {
        let root = self.root.clone();
        let before = spawn_blocking(move || before(&root)).await;
        let Before { result, script } = before.unwrap_or_else(|e| Err(e.into())).unwrap_or_else(|e| {
            log::warn(format_args!("прежнее обновление: {e}"));
            Before { result: None, script: None }
        });
        lock(&self.state).result = result;
        let Some((version, gone)) = script else { return };
        self.step(&version, Step::Install, 0, 0);
        let x = self.clone();
        tokio::spawn(async move {
            // Отправитель брошен — тоже конец.
            let _ = gone.await;
            x.sweep().await;
            x.finished(told(&x.root), || {});
        });
    }
}

/// Блокирующее.
fn before(root: &std::path::Path) -> io::Result<Before> {
    let path = under(root, RUN_DIR).join(LOCK_FILE);
    let script = match flock::holder(&path)? {
        Some(pid) => {
            let version = arg_after(&under(root, "/proc"), pid, "--version").unwrap_or_else(|| crate::VERSION.to_owned());
            Some((version, flock::released(&path)?))
        }
        None => {
            package::sweep(root, None);
            None
        }
    };
    Ok(Before { result: script.is_none().then(|| told(root)).flatten(), script })
}

/// Итог, который ещё о чём-то говорит: с тех пор пакет могли поставить и из консоли.
fn told(root: &std::path::Path) -> Option<Outcome> {
    let current = |o: &Outcome| if o.ok { o.version == crate::VERSION } else { compare_versions(&o.version, crate::VERSION).is_gt() };
    outcome::read(&under(root, RUN_DIR)).filter(current)
}

#[cfg(test)]
#[path = "install_tests.rs"]
mod tests;
