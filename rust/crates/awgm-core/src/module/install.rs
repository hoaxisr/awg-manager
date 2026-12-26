//! Установщик модулей (installer.md B5–B22): одна операция на всё ядро. Отказ до начала —
//! сразу в ответе; сама операция — в задаче, обрыв HTTP-клиента её не трогает, а её отказ лежит
//! в `View` под именем модуля. Качает, сверяет и распаковывает `awgm-fetch` (B7): сеть, zstd и
//! запись исполняемых файлов — не в ядре. Сторонний модуль (Q10, Q13) ставится в два шага: `probe`
//! скачивает и показывает, `confirm` ставит показанное.

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_proto::catalog::{Archive, Catalog};
use awgm_proto::error::Code;
use awgm_proto::fetch::{self, Progress};
use awgm_proto::manifest::{L10n, Manifest};
use awgm_proto::name::ModuleName;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, spawn_blocking};

use super::exclusive::Exclusive;
use super::ports::Ports;
use super::publications::Publications;
use crate::grant::{self, Granted};
use super::sup::{self, STDERR_LINE_MAX};
use super::{ActionError, Claim, HookError, ModuleInfo, Modules, Source, disk, lock};
use crate::bus::{Bus, Event, Resource};
use crate::coresock::{guest_error, port_refused};
use crate::http::{action_error, dependents, no_space};
use crate::log;
use crate::ndms::facade::{Ndms, Unremoved};
use crate::ndms::write::escape;

/// Срок `awgm-fetch` на один модуль (П7): 64 МиБ на 100 КБ/с — 11 минут.
pub const FETCH_BOUND: Duration = Duration::from_secs(20 * 60);

/// Пределы стороннего архива (В5): заявленных размеров у него нет.
pub const THIRD_ARCHIVE_MAX: u64 = 64 << 20;
pub const THIRD_UNPACKED_MAX: u64 = 128 << 20;

/// Длина ссылки на архив: она лежит в памяти и в `origin.json`.
const URL_MAX: usize = 2048;

/// Свободно байт и «это ubifs»; `None` — неизвестно (`disk::free_space`).
type Space = fn(&Path) -> Option<(u64, bool)>;

pub struct Cfg {
    /// Каталог модулей.
    pub modules: PathBuf,
    /// Каталог хуков NDM.
    pub ndm: PathBuf,
    /// Файлы настроек модулей.
    pub data: PathBuf,
    pub catalog: Arc<Catalog>,
    /// Помощник `awgm-fetch`.
    pub fetch: PathBuf,
    pub space: Space,
}

pub struct Ctx {
    pub cfg: Cfg,
    pub modules: Modules,
    pub exclusive: Exclusive,
    pub ports: Ports,
    pub publications: Publications,
    pub ndms: Ndms,
    pub bus: Bus,
}

/// Что делать с настройками удаляемого модуля (B23).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Settings {
    Keep,
    Delete,
}

/// Что снять в наборе (`apply`) и как поступить с настройками.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Removal {
    pub name: String,
    pub settings: Settings,
}

/// Шаг набора для панели.
#[derive(Clone, Serialize)]
pub struct Step {
    pub name: ModuleName,
    pub kind: &'static str,
    pub state: StepState,
}

#[derive(Clone, Copy, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum StepState {
    Pending,
    Running,
    Done,
    Failed,
    /// Не начинался: не встал тот, кто ему нужен.
    Skipped,
}

/// Шаг набора: `Some` — удалить, так поступив с настройками; `None` — установить.
type Todo = (ModuleName, Option<Settings>);

fn kind(gone: Option<Settings>) -> &'static str {
    if gone.is_some() { "uninstall" } else { "install" }
}

/// Отказ до начала: ничего не изменилось.
#[derive(Debug, PartialEq, Eq)]
pub enum Refused {
    NotFound,
    /// Идёт другая операция (B5).
    Busy,
    /// Модуль нужен этим (Q6).
    Dependents(Vec<ModuleName>),
    /// Ссылка на сторонний архив не годится (Q10). Самой ссылки в отказе нет.
    BadUrl,
    /// Откуда взят установленный сторонний, не прочитано: обновить его неоткуда.
    NoOrigin,
    /// Операция сейчас невозможна; причина — для панели.
    Conflict(&'static str),
    /// Набор (`apply`) составлен неверно.
    Invalid(&'static str),
    /// Набор: ставить или снимать нечего — такого модуля нет.
    Unknown(String),
    /// Набор: этот модуль уже установлен.
    Installed(ModuleName),
    /// Набор: снимаемый `name` нужен устанавливаемому `by`.
    Needed { name: ModuleName, by: ModuleName },
    /// Не хватает места (B9), байт.
    NoSpace { need: u64, have: u64 },
    /// Ядро останавливается.
    Closed,
}

/// Файлы модуля из `--module` не наши.
#[cfg(feature = "dev")]
const FLAG: Refused = Refused::Conflict("компонент задан флагом --module: не ставится и не снимается");

/// Отказ операции: то, что видит панель.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct OpError {
    pub code: Code,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
    /// Отказал шаг удаления, который `force` пропускает; наружу — только у удаления (`Failure`).
    #[serde(skip)]
    pub forcible: bool,
}

impl OpError {
    fn new(code: Code, message: String) -> OpError {
        OpError { code, message, details: None, forcible: false }
    }
}

/// Отказ операции над модулем: `kind` — вид этой операции, `install` или `uninstall`, чтобы панель повторила её же.
/// У удаления ещё `force` — «Удалить всё равно» обойдёт этот отказ — и `settings`, выбор пользователя для повтора.
#[derive(Clone, Serialize)]
pub struct Failure {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub force: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub settings: Option<Settings>,
    #[serde(flatten)]
    pub error: OpError,
}

/// Отказ `probe` или `confirm` стороннего: `kind` — `probe` или `install`; имя и название — если манифест
/// прочитан.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct ThirdFailure {
    pub kind: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub name: Option<ModuleName>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub title: Option<L10n>,
    #[serde(flatten)]
    pub error: OpError,
}

/// Скачанный и разобранный, но не подтверждённый сторонний модуль (Q13); файлы — в `.staging`.
/// `Debug` нет намеренно, как и у `Origin`.
#[derive(Clone)]
pub struct Pending {
    pub manifest: Arc<Manifest>,
    /// Целиком; наружу — только `shown`.
    pub url: String,
    pub sha256: String,
    pub size: u64,
    pub unpacked_size: u64,
    /// Версия установленного модуля с этим именем.
    pub installed: Option<String>,
    /// Ссылка, по которой он взят, — целиком. Другая — модуль заменит, может быть, чужой автор.
    pub from: Option<String>,
    /// Установлен этот же архив: обновлений нет (Q15).
    pub same: bool,
}

/// Ссылка для показа: без строки запроса и фрагмента (В4).
pub fn shown(url: &str) -> &str {
    url.split(['?', '#']).next().unwrap_or_default()
}

/// Ссылка на сторонний архив (Q10): `https://`, без имени и пароля. Только видимые ASCII — её
/// показывают перед подтверждением. `file:///` — только dev-сборке (П3).
fn url_ok(url: &str) -> bool {
    let host = url.strip_prefix("https://").and_then(|r| r.split(['/', '?', '#']).next());
    let local = cfg!(feature = "dev") && url.starts_with("file:///");
    url.len() <= URL_MAX && url.bytes().all(|b| b.is_ascii_graphic()) && (local || host.is_some_and(|h| !h.is_empty() && !h.contains('@')))
}

/// Место на накопителе модулей (П8), байт.
#[derive(Default)]
pub struct Usage {
    /// `None` — неизвестно.
    pub free: Option<u64>,
    pub ubifs: bool,
    /// Все установленные с диска, и сторонние: занимает и освободит замена версии (`disk::freed`).
    pub installed: BTreeMap<ModuleName, (u64, u64)>,
}

/// Идущая операция и отказы прежних.
#[derive(Clone, Default)]
pub struct View {
    /// Модуль и вид операции: `install`, `uninstall` или `probe` — у него до разбора архива имени
    /// нет. Установка с зависимостями называет тот, который ставится сейчас.
    pub operation: Option<(Option<ModuleName>, &'static str)>,
    /// Название ставимого стороннего: ни в каталоге, ни в списке модулей его ещё нет.
    pub title: Option<L10n>,
    /// Номер идущей операции; конец операции его увеличивает. Первый у каждого запуска ядра свой
    /// (`first_id`).
    pub id: u64,
    /// Шаги идущего набора; у прочих операций пусто.
    pub steps: Vec<Step>,
    /// Набор ещё можно прервать.
    pub cancellable: bool,
    /// Последний отказ каждого модуля; стирается началом операции над ним же (B17), а принятым
    /// набором — у всех.
    pub errors: BTreeMap<ModuleName, Failure>,
    pub pending: Option<Pending>,
    /// Отказ загрузки по ссылке или установки нового стороннего; стирается следующим `probe`, `cancel` и
    /// `dismiss`. Вместе с `pending` или идущим `probe` не бывает.
    pub probe_error: Option<ThirdFailure>,
}

impl View {
    fn begin(&mut self, name: &ModuleName, kind: &'static str) {
        self.errors.remove(name);
        self.operation = Some((Some(name.clone()), kind));
    }
}

/// Случайный: с нуля номер операции прежнего запуска ядра повторился бы, и панель приняла бы новую операцию
/// за ту. 32 бита: в JS целые точны до 2^53.
fn first_id() -> u64 {
    let mut b = [0; 4];
    std::fs::File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut b)).expect("/dev/urandom есть всегда: его читает и старт ядра");
    u32::from_ne_bytes(b).into()
}

/// Блокирующий файловый шаг — вне потока рантайма.
async fn files<T: Send + 'static>(f: impl FnOnce() -> io::Result<T> + Send + 'static) -> Result<T, OpError> {
    spawn_blocking(f).await.unwrap_or_else(|e| Err(e.into())).map_err(|e| {
        if e.kind() == io::ErrorKind::StorageFull {
            return OpError::new(Code::NoSpace, "закончилось место".into());
        }
        OpError::new(Code::Internal, e.to_string())
    })
}

fn archive<'a>(c: &'a Catalog, name: &ModuleName) -> Option<&'a Archive> {
    c.get(name.as_str())?.archives.get(disk::ARCH)
}

/// Модуль годен и стоит в версии ядра. Модуль из `--module` — всегда: файлы не наши.
fn ready(m: &ModuleInfo) -> bool {
    m.source != Source::Disk || m.manifest.as_ref().is_some_and(|m| m.version == crate::VERSION)
}

/// Что ставить ради `roots`: они сами и зависимости, кроме уже стоящих в этой версии; нужный раньше
/// зависящего (B11).
fn plan(c: &Catalog, list: &[ModuleInfo], roots: &[ModuleName]) -> Vec<ModuleName> {
    let mut v = c.order(roots);
    v.retain(|n| roots.contains(n) || !list.iter().any(|m| m.name == *n && ready(m)));
    v
}

/// Что ставить после обновления ядра (B18): модули каталога прежних версий и недостающее им,
/// зависимости первыми. Манифест прежней версии новое ядро может не разобрать — тогда версию
/// называет ссылка `current`. Повреждённый модуль версии ядра не входит: его переустанавливает
/// пользователь.
async fn outdated(ctx: &Ctx) -> Vec<ModuleName> {
    let (c, root, list) = (ctx.cfg.catalog.clone(), ctx.cfg.modules.clone(), ctx.modules.list());
    let read = move || {
        let linked = |m: &ModuleInfo| std::fs::read_link(root.join(m.name.as_str()).join("current")).is_ok_and(|to| to == Path::new(crate::VERSION));
        let (own, old): (Vec<_>, Vec<_>) = list.into_iter().partition(|m| ready(m) || m.manifest.is_none() && linked(m));
        // Нет архива под это ядро — модуля в выпуске нет (B20).
        let old: Vec<_> = old.into_iter().map(|m| m.name).filter(|n| archive(&c, n).is_some()).collect();
        let mut todo = c.order(&old);
        todo.retain(|n| !own.iter().any(|m| m.name == *n));
        todo
    };
    spawn_blocking(read).await.unwrap_or_default()
}

/// Хватает ли места (B9, П9): `Ok(true)` — только если прежнюю версию срезать до скачивания,
/// `Err` — сколько нужно и сколько есть. Блокирующее.
fn fit(space: Space, modules: &Path, name: &ModuleName, a: &Archive) -> Result<bool, (u64, u64)> {
    let Some((have, ubifs)) = space(modules) else { return Ok(false) };
    let need = disk::need(a.size, a.unpacked_size, ubifs);
    if have >= need {
        return Ok(false);
    }
    let freed = disk::current_dir(&modules.join(name.as_str())).map_or(0, |d| disk::freed(&d, ubifs));
    if have.saturating_add(freed) >= need { Ok(true) } else { Err((need, have)) }
}

/// Не хватает места набору целиком (П4): `Some` — сколько нужно и сколько есть вместе с тем, что
/// освободят удаления, — они идут первыми, — и замена прежних версий, как в `fit`. Порядок установок сумма не
/// учитывает: каждый шаг ещё раз сверяет место сам. Ставить нечего — `None`: снимать можно и с полного
/// накопителя. Место неизвестно — тоже `None`. `held` — распакованное ждущего стороннего: не хватит места —
/// установка его удалит (В2). Правило `packed` — к каждому отдельно, как в каталоге: панель складывает его
/// числа и обязана прийти к тому же ответу. Блокирующее.
fn short(space: Space, modules: &Path, c: &Catalog, todo: &[Todo], held: u64) -> Option<(u64, u64)> {
    let put: Vec<&Archive> = todo.iter().filter(|(_, gone)| gone.is_none()).filter_map(|(n, _)| archive(c, n)).collect();
    // Архив удаляется сразу после распаковки: разом лежит один.
    let largest = put.iter().map(|a| a.size).max()?;
    let (free, ubifs) = space(modules)?;
    let unpacked = put.iter().fold(0, |s: u64, a| s.saturating_add(disk::packed(a.unpacked_size, ubifs)));
    let freed = todo.iter().filter_map(|(n, gone)| {
        let d = disk::current_dir(&modules.join(n.as_str()))?;
        Some(if gone.is_some() { disk::occupied(&d, ubifs) } else { disk::freed(&d, ubifs) })
    });
    let have = freed.fold(free.saturating_add(disk::packed(held, ubifs)), u64::saturating_add);
    let need = disk::need(largest, unpacked, false);
    (have < need).then_some((need, have))
}

/// Ход установки (B17) — только зрителям; у шага без меры `done` и `total` — 0. `name` — `None` до
/// разбора стороннего архива.
fn progress(bus: &Bus, name: Option<&ModuleName>, step: &str, done: u64, total: u64) {
    if bus.viewers() {
        let data = serde_json::json!({ "name": name, "step": step, "done": done, "total": total });
        bus.publish(Event::Stream { name: "modules:progress".to_owned(), data });
    }
}

/// Скачать, сверить и распаковать (B7). Ядро закрывает stdin после запроса: помощник читает его
/// до конца. Звать из задачи рантайма, а не из `spawn_blocking`: сигнал смерти родителя привязан к
/// потоку, запустившему процесс. `stop` закрыт — ядро останавливается. Возврат — строка `done`.
async fn download(ctx: &Ctx, name: Option<&ModuleName>, req: &fetch::Request, stop: &mut watch::Receiver<()>) -> Result<Option<Progress>, OpError> {
    let bin = &ctx.cfg.fetch;
    let internal = |e: io::Error| OpError::new(Code::Internal, format!("{}: {e}", bin.display()));
    let body = serde_json::to_vec(req).map_err(|e| internal(e.into()))?;
    let mut cmd = Command::new(bin);
    cmd.arg("module").process_group(0).stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped());
    let core = std::process::id() as libc::pid_t;
    let orphaned = move || {
        // SAFETY: между `fork` и `exec` — только системные вызовы без указателей.
        unsafe {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGKILL as libc::c_ulong) != 0 {
                return Err(io::Error::last_os_error());
            }
            // Ядро умерло раньше `prctl`: сигнала уже не будет.
            if libc::getppid() != core {
                libc::_exit(1);
            }
        }
        Ok(())
    };
    // SAFETY: замыкание пригодно между `fork` и `exec` (см. выше).
    unsafe { cmd.pre_exec(orphaned) };
    let mut child = cmd.spawn().map_err(internal)?;
    let pipes = (child.id(), child.stdin.take(), child.stdout.take(), child.stderr.take());
    let (Some(pid), Some(mut stdin), Some(stdout), Some(mut stderr)) = pipes else { unreachable!("трубы заданы, процесс не подобран") };
    let feed = async move {
        // Не дочитал запрос — скажет кодом выхода.
        let _ = stdin.write_all(&body).await;
    };
    let steps = async {
        let (mut lines, mut end) = (BufReader::new(stdout).lines(), None);
        while let Ok(Some(l)) = lines.next_line().await {
            match l.parse() {
                Ok(Progress::Download { done, total }) => progress(&ctx.bus, name, "download", done, total),
                Ok(Progress::Verify) => progress(&ctx.bus, name, "verify", 0, 0),
                Ok(Progress::Unpack { done, total }) => progress(&ctx.bus, name, "unpack", done, total),
                Ok(d @ Progress::Done { .. }) => end = Some(d),
                Ok(Progress::Saved { .. }) | Err(_) => {}
            }
        }
        end
    };
    let why = async {
        let mut buf = Vec::new();
        let _ = (&mut stderr).take(STDERR_LINE_MAX as u64).read_to_end(&mut buf).await;
        // Остальное — мимо, но до конца: полная труба остановила бы процесс.
        let _ = tokio::io::copy(&mut stderr, &mut tokio::io::sink()).await;
        buf
    };
    // Трубы читаются вместе: помощник пишет в обе.
    let work = async {
        let ((), end, why) = tokio::join!(feed, steps, why);
        (child.wait().await, end, why)
    };
    let cut = tokio::select! {
        biased;
        _ = stop.changed() => action_error("", ActionError::Closed).into(),
        r = tokio::time::timeout(FETCH_BOUND, work) => match r {
            Ok((status, end, why)) => return exit(status.map_err(internal)?, why).map(|()| end),
            Err(_) => OpError::new(Code::DownloadFailed, format!("загрузка не закончилась за {} мин", FETCH_BOUND.as_secs() / 60)),
        },
    };
    // Процесс ещё не подобран — номер его.
    sup::kill(-(pid as i32), libc::SIGKILL);
    let _ = child.wait().await;
    Err(cut)
}

/// Код выхода помощника (B17); причина — его stderr.
fn exit(status: std::process::ExitStatus, why: Vec<u8>) -> Result<(), OpError> {
    if status.success() {
        return Ok(());
    }
    let code = match status.code().and_then(|c| u8::try_from(c).ok()) {
        Some(fetch::exit::DOWNLOAD | fetch::exit::TLS) => Code::DownloadFailed,
        Some(fetch::exit::HASH) => Code::HashMismatch,
        Some(fetch::exit::ARCHIVE) => Code::BadArchive,
        Some(fetch::exit::NO_SPACE) => Code::NoSpace,
        _ => Code::Internal,
    };
    let why = sup::text(why);
    let why = match why.trim_end() {
        "" => format!("awgm-fetch: {}", sup::ended(Some(status))),
        w => w.to_owned(),
    };
    Err(OpError::new(code, why))
}

/// Занять модуль; его нет — занимать нечего.
async fn hold(ctx: &Ctx, name: &ModuleName) -> Result<Option<Claim>, OpError> {
    match ctx.modules.claim(name.as_str()).await {
        Ok(c) => Ok(Some(c)),
        Err(ActionError::NotFound) => Ok(None),
        Err(e) => Err(action_error(name.as_str(), e).into()),
    }
}

/// Откуда качать. Со ссылкой `file:///` сюда доходит только dev-сборка (П3).
fn source(url: &str) -> fetch::Source {
    match url.strip_prefix("file://") {
        Some(p) if cfg!(feature = "dev") => fetch::Source::File(p.into()),
        _ => fetch::Source::Url(url.to_owned()),
    }
}

/// Скачать, проверить и поставить модуль каталога (B6, В7). `claim` — занятый модуль: процесса нет
/// с этой минуты, и при отказе. До неё модуль работает на прежних файлах. Места мало —
/// неподтверждённое стороннее удаляется раньше, чем срезается работающая версия (В2).
async fn lay(ctx: &Ctx, view: &Mutex<View>, name: &ModuleName, stop: &mut watch::Receiver<()>, claim: &mut Option<Claim>) -> Result<(), OpError> {
    let cfg = &ctx.cfg;
    let a = archive(&cfg.catalog, name).ok_or_else(|| action_error(name.as_str(), ActionError::NotFound))?;
    let home = cfg.modules.join(name.as_str());
    let (space, modules, n, ar, h) = (cfg.space, cfg.modules.clone(), name.clone(), a.clone(), home.clone());
    let fits = files(move || {
        // Раньше среза и остановки: `rename` ссылки на настоящий каталог откажет слишком поздно.
        disk::check_layout(&h)?;
        // Остаток, который `sweep` не удалил: помощник на него наткнётся.
        disk::discard(&h);
        let (staging, mut fits) = (modules.join(disk::STAGING), fit(space, &modules, &n, &ar));
        let short = fits != Ok(false) && std::fs::symlink_metadata(&staging).is_ok();
        if short {
            disk::remove(&staging);
            fits = fit(space, &modules, &n, &ar);
        }
        Ok((fits, short))
    });
    let (fits, dropped) = fits.await?;
    if dropped {
        lock(view).pending = None;
    }
    if fits.map_err(|(need, have)| no_space(need, have))? {
        *claim = hold(ctx, name).await?;
        let h = home.clone();
        files(move || disk::current_dir(&h).map_or(Ok(()), |d| disk::strip(&d))).await?;
    }
    let (modules, h) = (cfg.modules.clone(), home.clone());
    files(move || disk::make_home(&modules, &h)).await?;
    let req = fetch::Request {
        source: source(&a.url),
        archive: home.join(disk::ARCHIVE),
        dir: home.join(disk::NEW),
        sha256: Some(a.sha256.clone()),
        size: Some(a.size),
        max_archive: a.size,
        max_unpacked: a.unpacked_size,
    };
    download(ctx, Some(name), &req, stop).await?;
    let (n, dir) = (name.clone(), req.dir.clone());
    let m = files(move || Ok(disk::accept(&dir, Some(&n), disk::ARCH))).await?.map_err(|u| OpError::new(u.code, u.why))?;
    if m.version != crate::VERSION {
        return Err(OpError::new(Code::BadArchive, format!("манифест: версия {}, ядро {}", m.version, crate::VERSION)));
    }
    settle(ctx, &m, req.dir, claim).await
}

/// Проверенный каталог `new` — на место: модуль остановлен и занят, затем файлы (В7).
async fn settle(ctx: &Ctx, m: &Manifest, new: PathBuf, claim: &mut Option<Claim>) -> Result<(), OpError> {
    let name = &m.name;
    progress(&ctx.bus, Some(name), "start", 0, 0);
    if claim.is_none() {
        *claim = hold(ctx, name).await?;
    }
    // Право на группу, которой новая версия не объявляет, держать нечем. До файлов: не стёрлось —
    // прежняя версия цела.
    if ctx.exclusive.holds_other(name, m.exclusive.as_ref().map(|x| x.group.as_str())) {
        ctx.exclusive.forget(name).await.map_err(|e| OpError::new(Code::Internal, e.text()))?;
    }
    let (modules, n, version) = (ctx.cfg.modules.clone(), name.clone(), m.version.clone());
    files(move || disk::place(&modules, &n, &version, &new)).await?;
    // Заявки версии без права отзываются сразу, до её запуска.
    // `forget`, не `purge`: тот снял бы и доступ с интерфейса — его право другое.
    if Granted::<grant::Ports>::from_manifest(m).is_none()
        && let Err(left) = ctx.ports.forget(name).await
    {
        log::warn(format_args!("модуль {name}: порты не закрыты: {}", escape(&OpError::from(port_refused(left)).message)));
        // Порт модулю без права открыт не будет: заявки закрываются, строки снимет сверка.
        if let Err(e) = ctx.ports.shut(name).await {
            log::error(format_args!("модуль {name}: {}", escape(&e)));
        }
    }
    if Granted::<grant::Publications>::from_manifest(m).is_none()
        && let Err(left) = ctx.publications.purge(Some(name)).await
    {
        log::warn(format_args!("модуль {name}: записи публикаций не сняты: {}", escape(&unremoved(left).message)));
        // Вход таким заявкам служить не должен: они стираются, записи снимет следующее сведение.
        if let Err(e) = ctx.publications.shut(name).await {
            log::error(format_args!("модуль {name}: {}", escape(&e)));
        }
    }
    Ok(())
}

/// Установить или переустановить один модуль и запустить его (B12). Файл данных и право на группу
/// не трогаются (B13). После отказа занятый модуль получает запись по тому, что осталось на диске:
/// прежняя версия цела — работает снова, срезана — «файлы повреждены» или `outdated` (П9).
async fn install(ctx: &Ctx, view: &Mutex<View>, name: &ModuleName, stop: &mut watch::Receiver<()>) -> Result<(), OpError> {
    let mut claim = None;
    let res = lay(ctx, view, name, stop, &mut claim).await;
    finish(ctx, name, res, claim).await
}

/// Запись реестра — по тому, что вышло из установки (`res`) и что теперь на диске.
async fn finish(ctx: &Ctx, name: &ModuleName, res: Result<(), OpError>, claim: Option<Claim>) -> Result<(), OpError> {
    let (home, n, known) = (ctx.cfg.modules.join(name.as_str()), name.clone(), res.is_ok() || claim.is_some());
    let found = files(move || {
        disk::discard(&home);
        Ok(known.then(|| disk::inspect(&home, n, std::fs::read_link(home.join("current")))))
    });
    let put = match (found.await?, claim) {
        (Some(f), Some(c)) => c.replace(f).await,
        (Some(f), None) => ctx.modules.adopt(f),
        (None, _) => Ok(()),
    };
    match put {
        // Ядро останавливается: файлы на месте, модуль запустит следующий старт.
        Ok(()) | Err(ActionError::Closed) => {}
        Err(e) => return Err(action_error(name.as_str(), e).into()),
    }
    res?;
    log::info(format_args!("модуль {name} установлен"));
    ctx.bus.publish(changed("installed"));
    Ok(())
}

/// Скачать сторонний архив в `.staging` и разобрать (Q13): ничего не запущено и не установлено.
/// Места заранее не считает — размер неизвестен; `ENOSPC` работающего не касается (В3), а запас (B9)
/// сверяется после загрузки. Отказ называет имя из манифеста, если оно прочитано, и `.staging` не
/// оставляет. `stop` закрыт — ядро останавливается или загрузку отменили.
async fn probe(ctx: &Ctx, url: String, name: Option<&ModuleName>, stop: &mut watch::Receiver<()>) -> Result<Pending, ThirdFailure> {
    let res = stage(ctx, url, name, stop).await;
    if res.is_err() {
        unstage(ctx).await;
    }
    res
}

async fn stage(ctx: &Ctx, url: String, name: Option<&ModuleName>, stop: &mut watch::Receiver<()>) -> Result<Pending, ThirdFailure> {
    let read = |name, title, error| ThirdFailure { kind: "probe", name, title, error };
    let anon = |e| read(None, None, e);
    let (modules, staging) = (ctx.cfg.modules.clone(), ctx.cfg.modules.join(disk::STAGING));
    let req = fetch::Request {
        source: source(&url),
        archive: staging.join("archive"),
        dir: staging.join("tree"),
        sha256: None,
        size: None,
        max_archive: THIRD_ARCHIVE_MAX,
        max_unpacked: THIRD_UNPACKED_MAX,
    };
    // Прежнее неподтверждённое.
    files(move || disk::try_remove(&staging).and_then(|()| disk::make_home(&modules, &staging))).await.map_err(anon)?;
    let Some(Progress::Done { sha256, archive, unpacked }) = download(ctx, name, &req, stop).await.map_err(anon)? else {
        return Err(anon(OpError::new(Code::Internal, "awgm-fetch: нет строки done".to_owned())));
    };
    let m = files(move || Ok(disk::accept(&req.dir, None, disk::ARCH))).await.map_err(anon)?;
    // В причине — текст из манифеста: длина ограничена, как у строк помощника.
    let manifest = m.map_err(|u| read(u.name, u.title, OpError::new(u.code, sup::text(u.why.into_bytes()))))?;
    let (space, modules) = (ctx.cfg.space, ctx.cfg.modules.clone());
    if let Some((free, ubifs)) = files(move || Ok(space(&modules))).await.map_err(anon)?
        && free < disk::SPACE_RESERVE
    {
        let need = disk::need(archive, unpacked, ubifs);
        // Распакованное освободится вместе с отказом; архив `awgm-fetch` уже удалил, его место — в `free`.
        return Err(read(Some(manifest.name), Some(manifest.title), no_space(need, need - archive - (disk::SPACE_RESERVE - free)).into()));
    }
    let now = ctx.modules.list().into_iter().find(|m| m.name == manifest.name);
    let from = match &now {
        Some(m) => origin(&ctx.cfg.modules, &m.name).await,
        None => None,
    };
    // Повреждённый ставится заново и из того же архива (B14).
    let same = now.as_ref().is_some_and(|m| !m.broken()) && from.as_ref().is_some_and(|o| o.sha256 == sha256);
    let (installed, from) = (now.and_then(|m| m.version), from.map(|o| o.url));
    Ok(Pending { manifest: Arc::new(manifest), url, sha256, size: archive, unpacked_size: unpacked, installed, from, same })
}

/// Откуда взят установленный модуль. `name` — из реестра, не из запроса.
async fn origin(modules: &Path, name: &ModuleName) -> Option<disk::Origin> {
    let dir = modules.join(name.as_str()).join("current");
    spawn_blocking(move || disk::origin(&dir)).await.ok().flatten()
}

async fn unstage(ctx: &Ctx) {
    let staging = ctx.cfg.modules.join(disk::STAGING);
    let _ = spawn_blocking(move || disk::remove(&staging)).await;
}

/// Поставить показанное (Q13). Место не смотрится: файлы уже на диске. Чем бы ни кончилось,
/// `.staging` нет.
async fn confirm(ctx: &Ctx, p: Pending) -> Result<(), OpError> {
    let mut claim = None;
    let m = p.manifest.clone();
    let res = lay_pending(ctx, p, &mut claim).await;
    let res = finish(ctx, &m.name, res, claim).await;
    unstage(ctx).await;
    res
}

async fn lay_pending(ctx: &Ctx, p: Pending, claim: &mut Option<Claim>) -> Result<(), OpError> {
    let (modules, home) = (ctx.cfg.modules.clone(), ctx.cfg.modules.join(p.manifest.name.as_str()));
    let tree = modules.join(disk::STAGING).join("tree");
    let (new, origin) = (tree.clone(), disk::Origin { url: p.url, sha256: p.sha256 });
    files(move || {
        disk::check_layout(&home)?;
        disk::discard(&home);
        disk::write_origin(&tree, &origin)?;
        disk::make_home(&modules, &home)
    })
    .await?;
    settle(ctx, &p.manifest, new, claim).await
}

/// `root` и то, чего ему не хватает (B11). Отказ останавливает цепочку, поставленное остаётся;
/// отказ — под именем того модуля, на котором встали.
async fn install_all(ctx: &Ctx, view: &Mutex<View>, root: &ModuleName, stop: &mut watch::Receiver<()>) -> Result<(), (ModuleName, OpError)> {
    for name in plan(&ctx.cfg.catalog, &ctx.modules.list(), std::slice::from_ref(root)) {
        lock(view).begin(&name, "install");
        ctx.bus.publish(changed("install"));
        install(ctx, view, &name, stop).await.map_err(|e| (name, e))?;
    }
    Ok(())
}

/// Проход обновления (B18): каждому модулю — одна попытка. Отказ держит только тех, кому модуль
/// нужен, и лежит под его именем. Ядро останавливается — следующий модуль не начинается, а
/// прерванный — не отказ: своё доделает следующий старт.
async fn update_all(ctx: &Ctx, view: &Mutex<View>, todo: Vec<ModuleName>, stop: &mut watch::Receiver<()>) {
    let mut failed = Vec::new();
    for name in todo {
        if stop.has_changed().is_err() {
            return;
        }
        if ctx.cfg.catalog.get(name.as_str()).is_some_and(|e| e.requires.iter().any(|n| failed.contains(n))) {
            failed.push(name);
            continue;
        }
        lock(view).begin(&name, "install");
        ctx.bus.publish(changed("install"));
        match install(ctx, view, &name, stop).await {
            Ok(()) => {}
            // `Closed`: другого источника у этого кода здесь нет.
            Err(e) if e.code == Code::Unavailable => return,
            Err(e) => {
                fail(view, None, "обновление", name.clone(), e);
                failed.push(name);
            }
        }
    }
}

/// Набор (П3, П5): каждому шагу — одна попытка, отказ держит только тех, кому модуль нужен. Отказы — только
/// этого набора: принятие стёрло прежние. `own` закрыт (набор прервали или ядро останавливается) — следующий
/// шаг не начинается, а прерванное скачивание — не отказ. `core` закрывает только остановка ядра: удаление
/// отмена не прерывает, и его отказ после неё — отказ (П6).
async fn apply_all(ctx: &Ctx, view: &Mutex<View>, todo: Vec<Todo>, own: &mut watch::Receiver<()>, core: &watch::Receiver<()>) {
    for (i, (name, gone)) in todo.into_iter().enumerate() {
        if own.has_changed().is_err() {
            return;
        }
        let set = |s: StepState| lock(view).steps[i].state = s;
        if gone.is_none() && let Some(e) = lacking(&ctx.cfg.catalog, view, &name) {
            set(StepState::Skipped);
            fail(view, gone, "установка", name, e);
            continue;
        }
        lock(view).begin(&name, kind(gone));
        set(StepState::Running);
        ctx.bus.publish(changed(kind(gone)));
        let (what, res, stop) = match gone {
            Some(settings) => ("удаление", uninstall_step(ctx, view, &name, settings).await, core),
            None => ("установка", install(ctx, view, &name, own).await, &*own),
        };
        match res {
            Ok(()) => set(StepState::Done),
            Err(e) if cut(&e, stop) => return,
            Err(e) => {
                set(StepState::Failed);
                fail(view, gone, what, name, e);
            }
        }
    }
}

/// Нужный модулю `name` в этом наборе не встал: ставить `name` незачем, причина — та же (П5).
fn lacking(c: &Catalog, view: &Mutex<View>, name: &ModuleName) -> Option<OpError> {
    let v = lock(view);
    let (n, e) = c.get(name.as_str())?.requires.iter().find_map(|n| Some((n, &v.errors.get(n)?.error)))?;
    Some(OpError {
        code: e.code,
        message: format!("нужный компонент {n} не установлен: {}", e.message),
        details: Some(serde_json::json!({ "dependency": n })),
        forcible: false,
    })
}

/// Зависящий, чьё удаление только что не вышло, остался: без нужного он не встал бы, и тот тоже остаётся
/// (Q6).
async fn uninstall_step(ctx: &Ctx, view: &Mutex<View>, name: &ModuleName, settings: Settings) -> Result<(), OpError> {
    let stay = |o: &ModuleInfo| needs(o, name) && lock(view).errors.contains_key(&o.name);
    let left: Vec<ModuleName> = ctx.modules.list().into_iter().filter(stay).map(|o| o.name).collect();
    if !left.is_empty() {
        return Err(dependents(&format!("компонент {name} нужен"), &left).into());
    }
    uninstall(ctx, view, name, settings, false).await
}

/// Удаление по просьбе пользователя. Показанный сторонний ждёт дальше, но обновлять ему уже нечего.
async fn uninstall(ctx: &Ctx, view: &Mutex<View>, name: &ModuleName, settings: Settings, force: bool) -> Result<(), OpError> {
    remove(ctx, name, settings, force).await?;
    if let Some(p) = lock(view).pending.as_mut().filter(|p| p.manifest.name == *name) {
        (p.installed, p.from, p.same) = (None, None, false);
    }
    Ok(())
}

/// Отказ операции над модулем: в журнал (`what`) и в `View`; `gone` — как у `Todo`.
fn fail(view: &Mutex<View>, gone: Option<Settings>, what: &str, name: ModuleName, error: OpError) {
    log_failure(what, &name, &error);
    let f = Failure { kind: kind(gone), force: gone.map(|_| error.forcible), settings: gone, error };
    lock(view).errors.insert(name, f);
}

/// То же о стороннем, который к списку модулей не отнести: загрузка по ссылке или установка нового.
fn fail_third(view: &Mutex<View>, f: ThirdFailure) {
    log::error(format_args!("сторонний модуль: {}", escape(&f.error.message)));
    lock(view).probe_error = Some(f);
}

/// Операцию прервала остановка ядра: не отказ. `Unavailable` без неё — NDMS недоступна.
fn cut(e: &OpError, stop: &watch::Receiver<()>) -> bool {
    e.code == Code::Unavailable && stop.has_changed().is_err()
}

fn log_failure(what: &str, name: &ModuleName, e: &OpError) {
    // Отказ хука в журнал уже написал владелец модуля.
    if e.code != Code::HookFailed {
        log::error(format_args!("модуль {name}: {what}: {}", escape(&e.message)));
    }
}

/// Модулю `m` нужен `name`.
fn needs(m: &ModuleInfo, name: &ModuleName) -> bool {
    m.manifest.as_ref().is_some_and(|m| m.requires.modules.contains(name))
}

/// Удаление модуля (B22) — общее для ручки и `cleanup`. Отказ до удаления `current` оставляет
/// модуль установленным и свободным: его запускают или удаляют снова. `force` пропускает хук, а
/// отказ снятия по меткам сводит к `W` (В6); прочие отказы останавливают и его.
pub async fn remove(ctx: &Ctx, name: &ModuleName, settings: Settings, force: bool) -> Result<(), OpError> {
    let home = ctx.cfg.modules.join(name.as_str());
    // Раньше остановки: такой модуль не удалить, и право его стирать незачем.
    let h = home.clone();
    files(move || disk::check_layout(&h)).await?;
    let claim = ctx.modules.claim(name.as_str()).await.map_err(|e| action_error(name.as_str(), e))?;
    if !force {
        claim.hook().await.map_err(|e| match e {
            HookError::Failed(why) => OpError { forcible: true, ..OpError::new(Code::HookFailed, why) },
            HookError::Closed => action_error(name.as_str(), ActionError::Closed).into(),
        })?;
    }
    unmark(ctx, name, force).await?;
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

/// Снять то, что узнаётся по метке модуля (Q3): интерфейсы NDMS, порты и файлы хуков NDM, — и его публикации. С `force` отказ —
/// `W` (В6).
async fn unmark(ctx: &Ctx, name: &ModuleName, force: bool) -> Result<(), OpError> {
    let unless_forced = |r: Result<(), OpError>| match r {
        Err(e) if force => {
            log::warn(format_args!("модуль {name}: удаление продолжено: {}", escape(&e.message)));
            Ok(())
        }
        r => r.map_err(|e| OpError { forcible: true, ..e }),
    };
    unless_forced(ctx.ndms.remove_labeled(Some(name)).await.map(drop).map_err(unremoved))?;
    unless_forced(ctx.ports.purge(Some(name)).await.map_err(unremoved))?;
    if force {
        unless_forced(ctx.ports.shut(name).await.map_err(|e| OpError::new(Code::Internal, e)))?;
    }
    unless_forced(ctx.publications.purge(Some(name)).await.map_err(unremoved))?;
    if force {
        unless_forced(ctx.publications.shut(name).await.map_err(|e| OpError::new(Code::Internal, e)))?;
    }
    let (ndm, n) = (ctx.cfg.ndm.clone(), name.clone());
    unless_forced(files(move || disk::remove_hook_files(&ndm, Some(&n)).map(drop)).await)
}

/// Код — первого отказа, в тексте — все, с именами интерфейсов и списков.
pub(super) fn unremoved(left: Vec<Unremoved>) -> OpError {
    let one = |u: Unremoved| {
        let mut e = OpError::from(guest_error(u.why));
        if let Some(id) = u.id {
            e.message = format!("{id}: {}", e.message);
        }
        e
    };
    let mut all = left.into_iter().map(one);
    let mut first = all.next().unwrap_or_else(|| OpError::new(Code::Internal, String::new()));
    for e in all {
        first.message = format!("{}; {}", first.message, e.message);
    }
    first
}

/// Снять всё с меткой модуля, есть он на диске или нет (`cleanup`): интерфейс, в сносе которого NDMS
/// прежде отказала, следы модуля, чьих файлов не прочитать. Отказ NDMS — в журнал, как и отказ
/// модуля (П14); возврат — отказ по файлам.
pub async fn unmark_all(ctx: &Ctx) -> Result<(), OpError> {
    if let Err(left) = ctx.ndms.remove_labeled(None).await {
        log::error(format_args!("интерфейсы модулей не сняты: {}", escape(&unremoved(left).message)));
    }
    if let Err(left) = ctx.ports.purge(None).await {
        log::error(format_args!("порты модулей не закрыты: {}", escape(&unremoved(left).message)));
    }
    if let Err(left) = ctx.publications.purge(None).await {
        log::error(format_args!("публикации не сняты: {}", escape(&unremoved(left).message)));
    }
    let ndm = ctx.cfg.ndm.clone();
    files(move || disk::remove_hook_files(&ndm, None).map(drop)).await
}

/// Порядок удаления: зависящий раньше нужного; нужны друг другу — любой.
fn dependents_first(mut left: Vec<ModuleInfo>) -> Vec<ModuleInfo> {
    let mut out = Vec::with_capacity(left.len());
    while !left.is_empty() {
        let next = left.iter().position(|m| !left.iter().any(|o| needs(o, &m.name))).unwrap_or(0);
        out.push(left.remove(next));
    }
    out
}

/// Все модули каталога (B26): зависимые раньше тех, кто им нужен. Отказ — в журнал и в возврат;
/// остальное от такого модуля (метки, файлы, право) снимает вызвавший — сразу у всех. `force` здесь
/// не нужен: он пропустил бы хук. К возврату процесс прежнего ядра снят или назван в отказе — у
/// каждого модуля.
pub async fn remove_all(ctx: &Ctx) -> Vec<(ModuleName, OpError)> {
    let all = ctx.modules.list().into_iter().filter(|m| m.source == Source::Disk).collect();
    let mut failed = Vec::new();
    for ModuleInfo { name, .. } in dependents_first(all) {
        let Err(e) = remove(ctx, &name, Settings::Keep, false).await else { continue };
        // `remove` мог отказать раньше занятия, а оно и ждёт снятия прежнего процесса.
        let prior = ctx.modules.claim(name.as_str()).await.err().map(|p| OpError::from(action_error(name.as_str(), p)));
        let prior = prior.filter(|p| *p != e);
        for e in std::iter::once(e).chain(prior) {
            log_failure("удаление", &name, &e);
            failed.push((name.clone(), e));
        }
    }
    failed
}

enum Op {
    Install(ModuleName),
    Uninstall { name: ModuleName, settings: Settings, force: bool },
    /// `name` — обновление установленного по его ссылке (Q15).
    Probe { url: String, name: Option<ModuleName>, stop: watch::Receiver<()> },
    Confirm(Pending),
    /// Набор: удаления, затем установки (П3); `stop` закрыт — его прервали или ядро останавливается.
    Apply { todo: Vec<Todo>, stop: watch::Receiver<()> },
    /// Стереть файлы неподтверждённого: в `View` его уже нет. Через очередь, чтобы не задеть файлы
    /// следующего `probe`; операцией не считается. Ответ — когда файлов нет.
    Cancel(oneshot::Sender<()>),
    /// Повод обновить модули: заявка или подъём WAN. В очередь не ставится.
    Update,
}

/// Очередь задачи и снимок `View`.
#[derive(Clone)]
pub struct Installer(Arc<Inner>);

struct Inner {
    modules: Modules,
    bus: Bus,
    catalog: Arc<Catalog>,
    /// Каталог модулей.
    root: PathBuf,
    space: Space,
    /// Заявка обновления (`update`).
    want: watch::Sender<()>,
    view: Arc<Mutex<View>>,
    /// `None` — `shutdown` вызван. Берётся раньше `view`.
    hand: Mutex<Option<Hand>>,
}

struct Hand {
    tx: mpsc::UnboundedSender<Op>,
    /// Брошен — `awgm-fetch` снят.
    _stop: watch::Sender<()>,
    /// То же для последнего `probe`: его снимает и `cancel`.
    probe: Option<watch::Sender<()>>,
    /// То же для последнего набора: брошен (`abort`) — скачивание снято, следующие шаги не начинаются.
    apply: Option<watch::Sender<()>>,
    task: JoinHandle<()>,
}

fn changed(reason: &str) -> Event {
    Event::Invalidated { resource: Resource::Modules.into(), reason: reason.to_owned() }
}

/// Установщик. Старт ядра — первый повод обновить модули (B18); `wan_ups` — `Tunnels::wan_ups`.
pub fn spawn(ctx: Ctx, wan_ups: watch::Receiver<u64>) -> Installer {
    let i = launch(ctx, wan_ups);
    i.update();
    i
}

fn launch(ctx: Ctx, wan_ups: watch::Receiver<u64>) -> Installer {
    let view = Arc::new(Mutex::new(View { id: first_id(), ..View::default() }));
    let (tx, rx) = mpsc::unbounded_channel();
    let (_stop, stop) = watch::channel(());
    let (want, wanted) = watch::channel(());
    let (modules, bus, catalog) = (ctx.modules.clone(), ctx.bus.clone(), ctx.cfg.catalog.clone());
    let (root, space) = (ctx.cfg.modules.clone(), ctx.cfg.space);
    let task = tokio::spawn(run(ctx, view.clone(), rx, stop, wanted, wan_ups));
    Installer(Arc::new(Inner { modules, bus, catalog, root, space, want, view, hand: Mutex::new(Some(Hand { tx, _stop, probe: None, apply: None, task })) }))
}

/// Очередь закрыта (`shutdown`) — задача кончается после начатой операции. `want` и `wan_ups` —
/// поводы обновить модули: пришедшие во время операции ждут её конца и дают один проход (П15).
/// Операция пользователя — раньше прохода: она уже принята.
async fn run(
    ctx: Ctx,
    view: Arc<Mutex<View>>,
    mut rx: mpsc::UnboundedReceiver<Op>,
    mut stop: watch::Receiver<()>,
    mut want: watch::Receiver<()>,
    mut wan_ups: watch::Receiver<u64>,
) {
    loop {
        let op = tokio::select! {
            biased;
            op = rx.recv() => op,
            Ok(()) = want.changed() => Some(Op::Update),
            Ok(()) = wan_ups.changed() => Some(Op::Update),
        };
        let Some(op) = op else { return };
        match op {
            Op::Install(name) => {
                if let Err((name, e)) = install_all(&ctx, &view, &name, &mut stop).await
                    && !cut(&e, &stop)
                {
                    fail(&view, None, "установка", name, e);
                }
            }
            Op::Uninstall { name, settings, force } => {
                if let Err(e) = uninstall(&ctx, &view, &name, settings, force).await
                    && !cut(&e, &stop)
                {
                    fail(&view, Some(settings), "удаление", name, e);
                }
            }
            Op::Apply { todo, stop: mut own } => apply_all(&ctx, &view, todo, &mut own, &stop).await,
            Op::Probe { url, name, mut stop } => {
                ctx.bus.publish(changed("probe"));
                match probe(&ctx, url, name.as_ref(), &mut stop).await {
                    Ok(p) => {
                        // Под этим замком снимает и `cancel`. Файлы сотрёт `Cancel` или старт ядра.
                        let mut v = lock(&view);
                        if stop.has_changed().is_ok() {
                            v.errors.remove(&p.manifest.name);
                            v.pending = Some(p);
                        }
                    }
                    // Не отказ: отменили или ядро останавливается.
                    Err(_) if stop.has_changed().is_err() => {}
                    // «Обновить» у установленного — отказ его самого; загрузка по ссылке — нет, чьё бы имя
                    // в архиве ни оказалось: окно ссылки ждёт её итог в `probe_error`.
                    Err(f) => match name {
                        Some(n) => fail(&view, None, "загрузка", n, f.error),
                        None => fail_third(&view, f),
                    },
                }
            }
            Op::Confirm(p) => {
                ctx.bus.publish(changed("install"));
                let m = p.manifest.clone();
                if let Err(error) = confirm(&ctx, p).await
                    && !cut(&error, &stop)
                {
                    let name = m.name.clone();
                    if ctx.modules.state(name.as_str()).is_some() {
                        fail(&view, None, "установка", name, error);
                    } else {
                        fail_third(&view, ThirdFailure { kind: "install", name: Some(name), title: Some(m.title.clone()), error });
                    }
                }
            }
            Op::Cancel(done) => {
                unstage(&ctx).await;
                let _ = done.send(());
                continue;
            }
            Op::Update => {
                // Этот проход — на все поводы до него; пришедшие позже дадут следующий.
                want.mark_unchanged();
                wan_ups.mark_unchanged();
                let todo = outdated(&ctx).await;
                let Some(first) = todo.first() else { continue };
                {
                    let mut v = lock(&view);
                    if v.operation.is_some() {
                        // Принята, пока читался диск, и уже в очереди: сначала она.
                        want.mark_changed();
                        continue;
                    }
                    v.begin(first, "install");
                }
                update_all(&ctx, &view, todo, &mut stop).await;
            }
        }
        {
            let mut v = lock(&view);
            (v.operation, v.title) = (None, None);
            v.id += 1;
            v.steps.clear();
            v.cancellable = false;
        }
        ctx.bus.publish(changed("finished"));
    }
}

impl Installer {
    /// Установка, обновление или переустановка модуля каталога. Место смотрится здесь — ради
    /// ответа — и ещё раз перед каждым скачиванием: зависимость могла его занять. Сторонний, который
    /// есть в реестре, — `probe` по его же ссылке (Q15).
    pub async fn install(&self, name: &str) -> Result<(), Refused> {
        let x = &self.0;
        let list = x.modules.list();
        #[cfg(feature = "dev")]
        if list.iter().any(|m| m.name.as_str() == name && m.source == Source::Flag) {
            return Err(FLAG);
        }
        if let Some(m) = list.iter().find(|m| m.name.as_str() == name && m.name.is_third_party()) {
            let from = if m.broken() { None } else { origin(&x.root, &m.name).await };
            let from = from.ok_or(Refused::NoOrigin)?;
            return self.look(from.url, Some(m.name.clone()));
        }
        let name = &x.catalog.get(name).ok_or(Refused::NotFound)?.name;
        let todo = plan(&x.catalog, &list, std::slice::from_ref(name)).into_iter().map(|n| Some((archive(&x.catalog, &n)?.clone(), n)));
        // Нет архива под это ядро — модуля для него нет.
        let todo: Vec<_> = todo.collect::<Option<_>>().ok_or(Refused::NotFound)?;
        let (space, root) = (x.space, x.root.clone());
        let fits = spawn_blocking(move || todo.iter().try_for_each(|(a, n)| fit(space, &root, n, a).map(drop))).await;
        let hand = lock(&x.hand);
        let Some(h) = &*hand else { return Err(Refused::Closed) };
        let mut v = lock(&x.view);
        if v.operation.is_some() {
            return Err(Refused::Busy);
        }
        // Есть неподтверждённое — операция сначала удалит его, а место смотрит сама (В2).
        if let Ok(Err((need, have))) = fits
            && v.pending.is_none()
        {
            return Err(Refused::NoSpace { need, have });
        }
        v.begin(name, "install");
        // Приёмник жив, пока отправитель в `hand`; о начале панели скажет сама операция.
        let _ = h.tx.send(Op::Install(name.clone()));
        Ok(())
    }

    /// Проверки — в ответе, операция — в задаче. Имя ищется только в реестре: диск не читается.
    pub async fn uninstall(&self, name: &str, settings: Settings, force: bool) -> Result<(), Refused> {
        let x = &self.0;
        let list = x.modules.list();
        let m = list.iter().find(|m| m.name.as_str() == name).ok_or(Refused::NotFound)?;
        #[cfg(feature = "dev")]
        if m.source == Source::Flag {
            return Err(FLAG);
        }
        {
            let hand = lock(&x.hand);
            let Some(h) = &*hand else { return Err(Refused::Closed) };
            let mut v = lock(&x.view);
            if v.operation.is_some() {
                return Err(Refused::Busy);
            }
            let dependents: Vec<ModuleName> = list.iter().filter(|o| needs(o, &m.name)).map(|o| o.name.clone()).collect();
            if !dependents.is_empty() {
                return Err(Refused::Dependents(dependents));
            }
            v.begin(&m.name, "uninstall");
            // Приёмник жив, пока отправитель в `hand`.
            let _ = h.tx.send(Op::Uninstall { name: m.name.clone(), settings, force });
        }
        x.bus.publish(changed("uninstall"));
        Ok(())
    }

    /// Скачать и показать сторонний модуль (Q13); прежний неподтверждённый забыт.
    pub async fn probe(&self, url: &str) -> Result<(), Refused> {
        self.look(url.to_owned(), None)
    }

    fn look(&self, url: String, name: Option<ModuleName>) -> Result<(), Refused> {
        if !url_ok(&url) {
            return Err(Refused::BadUrl);
        }
        self.begin(|v, h| {
            if let Some(n) = &name {
                v.errors.remove(n);
            }
            (v.operation, v.pending, v.probe_error) = (Some((name.clone(), "probe")), None, None);
            let (tx, stop) = watch::channel(());
            h.probe = Some(tx);
            Ok(Op::Probe { url, name, stop })
        })
    }

    /// Установить показанное; `sha256` — тот, что видел пользователь.
    pub async fn confirm(&self, sha256: &str) -> Result<(), Refused> {
        self.begin(|v, _| {
            let p = v.pending.as_ref().ok_or(Refused::NotFound)?;
            if p.sha256 != sha256 {
                return Err(Refused::Conflict("скачан другой архив: проверьте компонент ещё раз"));
            }
            if p.same {
                return Err(Refused::Conflict("обновлений нет: этот архив уже установлен"));
            }
            #[cfg(feature = "dev")]
            if self.0.modules.list().iter().any(|m| m.name == p.manifest.name && m.source == Source::Flag) {
                return Err(FLAG);
            }
            let p = p.clone();
            v.pending = None;
            v.begin(&p.manifest.name, "install");
            v.title = Some(p.manifest.title.clone());
            Ok(Op::Confirm(p))
        })
    }

    /// Стереть только отказ загрузки или установки стороннего («Скрыть»). Скачанное и идущую загрузку не
    /// трогает: их могли начать с другого устройства, пока плашка отказа ещё на экране.
    pub fn dismiss(&self) {
        if lock(&self.0.view).probe_error.take().is_some() {
            self.0.bus.publish(changed("dismissed"));
        }
    }

    /// Отказаться от показанного, от идущей загрузки и от их отказа; отказываться не от чего — успех. Загрузку
    /// снимает и ждёт её конца: чужой сервер держал бы операцию до `FETCH_BOUND`. Файлы стирает
    /// задача после идущей операции.
    pub async fn cancel(&self) {
        self.dismiss();
        let x = &self.0;
        let (tx, done) = oneshot::channel();
        let probing = {
            let mut hand = lock(&x.hand);
            let Some(h) = &mut *hand else { return };
            let mut v = lock(&x.view);
            let probing = v.operation.as_ref().is_some_and(|(_, kind)| *kind == "probe");
            if v.pending.take().is_none() && !probing {
                return;
            }
            h.probe = None;
            let _ = h.tx.send(Op::Cancel(tx));
            probing
        };
        x.bus.publish(changed("cancelled"));
        if probing {
            let _ = done.await;
        }
    }

    /// Применить набор одной операцией (П2–П5); возврат — её номер. Отказ до начала — целиком: ни один шаг
    /// не сделан.
    pub async fn apply(&self, install: &[String], uninstall: &[Removal]) -> Result<u64, Refused> {
        let x = &self.0;
        let todo = self.todo(install, uninstall)?;
        let (space, root, c) = (x.space, x.root.clone(), x.catalog.clone());
        let held = self.view().pending.map_or(0, |p| p.unpacked_size);
        let lack = spawn_blocking(move || short(space, &root, &c, &todo, held)).await;
        let mut id = 0;
        self.begin(|v, h| {
            // Пока читался диск, другая операция могла начаться и кончиться: набор — по нынешнему реестру.
            let todo = self.todo(install, uninstall)?;
            if let Ok(Some((need, have))) = lack {
                return Err(Refused::NoSpace { need, have });
            }
            v.errors.clear();
            v.steps = todo.iter().map(|(n, gone)| Step { name: n.clone(), kind: kind(*gone), state: StepState::Pending }).collect();
            v.operation = todo.first().map(|(n, gone)| (Some(n.clone()), kind(*gone)));
            v.cancellable = true;
            id = v.id;
            let (tx, stop) = watch::channel(());
            h.apply = Some(tx);
            Ok(Op::Apply { todo, stop })
        })?;
        x.bus.publish(changed("apply"));
        Ok(id)
    }

    /// Прервать набор (П6): скачивание снято, неначатые шаги не начинаются, сделанное остаётся; удаление и
    /// замена файлов доходят до конца. Возврат сразу; о конце операции — `finished`. `id` — номер набора:
    /// опоздавшая отмена не прерывает следующий. Уже прерван — успех.
    pub fn abort(&self, id: u64) -> Result<(), Refused> {
        {
            let mut hand = lock(&self.0.hand);
            let Some(h) = &mut *hand else { return Err(Refused::Closed) };
            let mut v = lock(&self.0.view);
            if v.operation.is_none() {
                return Err(Refused::NotFound);
            }
            if v.id != id {
                return Err(Refused::Conflict("та операция уже кончилась, идёт другая"));
            }
            if v.steps.is_empty() {
                return Err(Refused::Conflict("эту операцию прервать нельзя"));
            }
            if !v.cancellable {
                return Ok(());
            }
            v.cancellable = false;
            h.apply = None;
        }
        log::info("набор компонентов прерван");
        self.0.bus.publish(changed("aborted"));
        Ok(())
    }

    /// Проверенный набор по порядку исполнения (П3). Имена ищутся только в каталоге и в реестре: диск не
    /// читается.
    fn todo(&self, install: &[String], uninstall: &[Removal]) -> Result<Vec<Todo>, Refused> {
        let (c, list) = (&self.0.catalog, self.0.modules.list());
        let mut names = BTreeSet::new();
        if !install.iter().chain(uninstall.iter().map(|r| &r.name)).all(|n| names.insert(n.as_str())) {
            return Err(Refused::Invalid("компонент назван дважды"));
        }
        if names.is_empty() {
            return Err(Refused::Invalid("набор пуст: нечего ни ставить, ни снимать"));
        }
        #[cfg(feature = "dev")]
        if list.iter().any(|m| m.source == Source::Flag && names.contains(m.name.as_str())) {
            return Err(FLAG);
        }
        let at = |n: &str| list.iter().find(|m| m.name.as_str() == n);
        let mut roots = Vec::new();
        for n in install {
            let e = c.get(n).ok_or_else(|| Refused::Unknown(n.clone()))?;
            if at(n).is_some() {
                return Err(Refused::Installed(e.name.clone()));
            }
            roots.push(e.name.clone());
        }
        let gone: Vec<ModuleInfo> = uninstall.iter().map(|r| at(&r.name).cloned().ok_or_else(|| Refused::Unknown(r.name.clone()))).collect::<Result<_, _>>()?;
        let going = |n: &ModuleName| gone.iter().any(|m| m.name == *n);
        let stay: Vec<ModuleName> = list.iter().filter(|o| !going(&o.name) && gone.iter().any(|m| needs(o, &m.name))).map(|o| o.name.clone()).collect();
        if !stay.is_empty() {
            return Err(Refused::Dependents(stay));
        }
        // Снимаемый сам никого не держит: называется тот, кому нужен первый снимаемый на пути.
        for by in c.order(&roots).into_iter().filter(|n| !going(n)) {
            if let Some(n) = c.get(by.as_str()).and_then(|e| e.requires.iter().find(|n| going(n))) {
                return Err(Refused::Needed { name: n.clone(), by });
            }
        }
        let settings = |n: &ModuleName| uninstall.iter().find(|r| r.name == n.as_str()).map(|r| r.settings);
        let mut todo: Vec<Todo> = dependents_first(gone).into_iter().map(|m| (m.name.clone(), settings(&m.name))).collect();
        for n in plan(c, &list, &roots) {
            // Нет архива под это ядро — модуля для него нет.
            if archive(c, &n).is_none() {
                return Err(Refused::Unknown(n.to_string()));
            }
            todo.push((n, None));
        }
        Ok(todo)
    }

    /// Принять операцию, если нет другой (B5). О её начале панели скажет она сама.
    fn begin(&self, op: impl FnOnce(&mut View, &mut Hand) -> Result<Op, Refused>) -> Result<(), Refused> {
        let mut hand = lock(&self.0.hand);
        let Some(h) = &mut *hand else { return Err(Refused::Closed) };
        let mut v = lock(&self.0.view);
        if v.operation.is_some() {
            return Err(Refused::Busy);
        }
        // Приёмник жив, пока отправитель в `hand`.
        let op = op(&mut v, h)?;
        let _ = h.tx.send(op);
        Ok(())
    }

    /// Поставить свои версии всем модулям прежних (B18). Идёт операция — заявка запоминается, одна
    /// на все поводы за это время (П15).
    pub fn update(&self) {
        self.0.want.send_replace(());
    }

    pub fn view(&self) -> View {
        lock(&self.0.view).clone()
    }

    /// Читает диск при каждом вызове: файлов у модуля десятки, кэша нет.
    pub async fn usage(&self) -> Usage {
        let x = &self.0;
        let names: Vec<_> = x.modules.list().into_iter().filter(|m| m.source == Source::Disk).map(|m| m.name).collect();
        let (space, root) = (x.space, x.root.clone());
        let read = move || {
            let free = space(&root);
            let ubifs = free.is_some_and(|(_, u)| u);
            let bytes = |n: &ModuleName| disk::current_dir(&root.join(n.as_str())).map_or((0, 0), |d| (disk::occupied(&d, ubifs), disk::freed(&d, ubifs)));
            Usage { free: free.map(|(n, _)| n), ubifs, installed: names.into_iter().map(|n| (n.clone(), bytes(&n))).collect() }
        };
        spawn_blocking(read).await.unwrap_or_default()
    }

    pub fn catalog(&self) -> &Catalog {
        &self.0.catalog
    }

    /// Новых операций нет с момента вызова, идущее скачивание снято; будущее ждёт конца начатой.
    /// Её хук прерывает остановка модулей, поэтому `Modules::shutdown` вызывают, не дожидаясь этого
    /// будущего.
    pub fn shutdown(self) -> impl Future<Output = ()> {
        let task = lock(&self.0.hand).take().map(|h| h.task);
        async move {
            if let Some(task) = task {
                let _ = task.await;
            }
        }
    }

    /// Без задачи: каталог для чтения, операции — `Closed`.
    #[cfg(test)]
    pub(crate) fn idle(catalog: Catalog) -> Installer {
        let (modules, bus) = (Modules::fixed(Vec::new()), Bus::new("idle".into()));
        let (catalog, root) = (Arc::new(catalog), PathBuf::new());
        Installer(Arc::new(Inner { modules, bus, catalog, root, space: |_| None, want: watch::channel(()).0, view: Arc::default(), hand: Mutex::new(None) }))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::bus::SubKind;
    use crate::http::{self, App};
    use crate::module::sup::STOP_BOUND;
    use crate::module::exclusive::{Refusal, tests::service_at};
    use crate::module::sup::tests::{alive, edit, hold, mkfifo, module, wait_dead, with_hook};
    use crate::module::{Boot, Found, Installed, Paths, Registry};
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
    use std::os::unix::fs::PermissionsExt;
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
        /// Счёт подъёмов WAN.
        wan: watch::Sender<u64>,
        /// FIFO открыты на чтение и запись до конца теста (см. `sup::tests::Mx`).
        _fifos: Vec<File>,
        _hooks: mpsc::Sender<Hook>,
    }

    /// Ожидание с потолком: след, которого не будет, — отказ теста, а не зависание.
    async fn within<T>(f: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(120), f).await.expect("не дождались")
    }

    fn name(s: &str) -> ModuleName {
        s.parse().unwrap()
    }

    /// Модуль группы `routing` в раскладке установленного: `<d>/mods/<имя>/{current → 1.0, 1.0/}`.
    fn put(d: &Path, n: &str, body: &str, f: impl FnOnce(&mut Manifest)) -> Installed {
        put_at(d, n, "1.0", body, f)
    }

    /// То же с каталогом версии `v`; манифест — на диске.
    fn put_at(d: &Path, n: &str, v: &str, body: &str, f: impl FnOnce(&mut Manifest)) -> Installed {
        let i = module(&d.join("stage"), n, &format!("D='{}'\n{body}", d.display()));
        let home = d.join("mods").join(n);
        std::fs::create_dir_all(&home).unwrap();
        std::fs::rename(&i.dir, home.join(v)).unwrap();
        std::os::unix::fs::symlink(v, home.join("current")).unwrap();
        let i = edit(i, |m| {
            m.exclusive = Some(Decl { group: "routing".into(), locks: vec![] });
            f(m);
        });
        std::fs::write(home.join(v).join("manifest.json"), serde_json::to_vec(&*i.manifest).unwrap()).unwrap();
        Installed { dir: home.join("current"), ..i }
    }

    /// Модуль версии ядра, как его ставит установщик.
    fn own(d: &Path, n: &str, body: &str) -> Vec<Found> {
        vec![Found::Ok(put_at(d, n, crate::VERSION, body, |_| {}))]
    }

    /// Содержимое архива `n`, которое распакует помощник: `<d>/tree/<n>/`, `bin` — копия
    /// `/bin/true` без права на запуск, группа — `routing`.
    fn tree(d: &Path, n: &str, f: impl FnOnce(&mut Manifest)) {
        let t = d.join("tree").join(n);
        std::fs::create_dir_all(&t).unwrap();
        let mut m = crate::grant::manifest(&[]);
        m.name = name(n);
        m.bin = "awgm-mod".into();
        m.exclusive = Some(Decl { group: "routing".into(), locks: vec![] });
        f(&mut m);
        std::fs::write(t.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        std::fs::copy("/bin/true", t.join("awgm-mod")).unwrap();
        std::fs::set_permissions(t.join("awgm-mod"), std::fs::Permissions::from_mode(0o644)).unwrap();
    }

    /// Фейк `awgm-fetch`: `<d>/argv`, `<d>/reqs` — чем и с каким запросом звали; дальше —
    /// `<d>/fetch.sh`, где `$dir` — куда распаковать, `$n` — имя модуля, `$V` — версия ядра.
    fn fake_fetch(d: &Path) {
        let src = d.join("fetch.src");
        std::fs::write(&src, format!(
            "#!/bin/sh\nD='{}'\nV='{}'\n{}",
            d.display(),
            crate::VERSION,
            r#"echo "$*" >> "$D/argv"
req=$(cat)
printf '%s\n' "$req" >> "$D/reqs"
dir=${req##*\"dir\":\"}
dir=${dir%%\"*}
n=${dir%/.new}
n=${n##*/}
. "$D/fetch.sh"
"#
        )).unwrap();
        assert!(std::process::Command::new("install").arg("-m755").arg(&src).arg(d.join("awgm-fetch")).status().unwrap().success());
        std::fs::write(d.join("fetch.sh"), GOT).unwrap();
    }

    /// Удачный запуск помощника.
    const GOT: &str = r#"cp -r "$D/tree/$n" "$dir"
echo "download 7 7"; echo verify; echo "unpack 9 9"
echo "done 0000000000000000000000000000000000000000000000000000000000000000 7 9"
"#;

    /// Свободное место — число в `<d>/space`, а пока есть `.staging` — в `<d>/space.staged`; файла
    /// нет — неизвестно. Накопитель — ubifs, если есть `<d>/ubifs`.
    fn space(modules: &Path) -> Option<(u64, bool)> {
        let d = modules.parent()?;
        let f = if modules.join(".staging").exists() { "space.staged" } else { "space" };
        Some((std::fs::read_to_string(d.join(f)).ok()?.parse().unwrap(), d.join("ubifs").exists()))
    }

    fn catalog() -> Catalog {
        let other = if disk::ARCH == "mipsel" { "mips" } else { "mipsel" };
        catalog_of(&[("aa", disk::ARCH, &[]), ("bb", disk::ARCH, &["aa"]), ("cc", other, &[])])
    }

    /// Каталог выпуска: имя, архитектура архива, `requires`.
    fn catalog_of(mods: &[(&str, &str, &[&str])]) -> Catalog {
        let ar = json!({"url": "https://h/a?key=SECRET", "size": 7, "unpackedSize": 9, "sha256": "0".repeat(64)});
        let entry = |(n, arch, req): &(&str, &str, &[&str])| {
            json!({"name": n, "title": {"ru": format!("М {n}"), "en": n}, "description": {"ru": "о", "en": "d"}, "group": "rules", "requires": req, "archives": {*arch: ar}})
        };
        let c = json!({"version": crate::VERSION, "modules": mods.iter().map(entry).collect::<Vec<_>>()});
        Catalog::parse(c.to_string().as_bytes()).unwrap()
    }

    /// Установщик без обновления на старте.
    async fn ix(mods: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
        ix_of(catalog(), launch, mods).await
    }

    /// Старт ядра с каталогом `mods` (имя и `requires`): `spawn` уже подал заявку обновления, но
    /// до первого ожидания теста она не исполняется — `fetch` и `space` ещё можно задать.
    async fn ux(mods: &[(&str, &[&str])], found: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
        let mods: Vec<_> = mods.iter().map(|(n, req)| (*n, disk::ARCH, *req)).collect();
        ix_of(catalog_of(&mods), spawn, found).await
    }

    /// Модуль прежней версии `0.9` и архив новой.
    fn stale(d: &Path, n: &str) -> Found {
        tree(d, n, |_| {});
        Found::Ok(put_at(d, n, "0.9", "exit 0", |m| m.version = "0.9".into()))
    }

    /// Помощник отказывает модулю `n`, прочим — удача.
    fn refuse(n: &str) -> String {
        format!("[ $n = {n} ] && {{ echo 'E сеть' >&2; exit 10; }}\n{GOT}")
    }

    async fn ix_of(catalog: Catalog, start: fn(Ctx, watch::Receiver<u64>) -> Installer, mods: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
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
        fake_fetch(&d);
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("Wireguard1", json!({"description": "[awgm:aa/s1]"}));
        let (w, _rec, _dns, _wg) = test_world(&f, &d).await;
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        let t = supervisor::spawn(w.clone(), rx, Box::new(File::open("/dev/urandom").unwrap()), || 1);
        let tap = w.bus.tap();
        let reg = Registry::new(mods).unwrap();
        let ex = Exclusive::new(w.store.clone(), w.bus.clone(), d.join("root"), reg.clone());
        let p = Paths { run: d.join("run"), data: d.join("data"), fetch: d.join("awgm-fetch") };
        let m = crate::module::spawn(reg, p, w.bus.clone(), Some(t.clone()), Boot::Run);
        let cfg = Cfg { modules: d.join("mods"), ndm: d.join("ndm"), data: d.join("data"), catalog: Arc::new(catalog), fetch: d.join("awgm-fetch"), space };
        let ports = crate::testutil::ports(&w, m.clone());
        let publications = crate::testutil::publications(&w, m.clone());
        let wan = watch::channel(0).0;
        let inst = start(Ctx { cfg, modules: m.clone(), exclusive: ex.clone(), ports: ports.clone(), publications: publications.clone(), ndms: w.ndms.clone(), bus: w.bus.clone() }, wan.subscribe());
        let app = http::router(App { system: Default::default(), tunnels: t, modules: m.clone(), exclusive: ex.clone(), ports, publications, bus: w.bus.clone(), installer: inst.clone(), access: crate::testutil::access(&w, &d) });
        crate::log::take_lines();
        Ix { f, d, w, m, ex, inst, app, tap, wan, _fifos: fifos, _hooks: hooks }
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
            within(tokio::task::spawn_blocking(move || {
                std::io::BufRead::read_line(&mut std::io::BufReader::new(File::open(p).unwrap()), &mut s).unwrap();
                s.trim().to_owned()
            }))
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
            self.m.ready(&name(n), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
            self.until(n, ModuleState::Running).await;
            self.ex.take(&name(n)).await.unwrap();
            self.m.pid(n).unwrap()
        }

        fn right(&self) -> Option<String> {
            self.w.store.get().exclusive.get("routing").map(|n| n.as_str().to_owned())
        }

        /// Сколько операций начато, судя по ещё не прочитанным событиям.
        fn begun(&mut self) -> usize {
            std::iter::from_fn(|| self.tap.try_recv().ok()).filter(|e| **e == changed("install")).count()
        }

        /// Час без повода после `finished`: установщик ничего не начал. Часы сами идут, только когда рантайму нечего
        /// делать; `h` — их удержание.
        async fn quiet(&mut self, h: std::sync::mpsc::Sender<()>) -> std::sync::mpsc::Sender<()> {
            drop(h);
            tokio::time::sleep(Duration::from_secs(3600)).await;
            assert_eq!(self.begun(), 0);
            hold()
        }

        fn wan_up(&self) {
            self.wan.send_modify(|n| *n += 1);
        }

        /// Модуль остался прежним.
        fn old(&self, n: &str) {
            assert_eq!((self.link(n).as_deref(), self.has(&format!("mods/{n}/0.9/run.sh"))), (Some("0.9"), true));
        }

        /// Конец операции; следом уже могла начаться другая.
        async fn finished(&mut self) {
            while *self.tap.recv().await.unwrap() != changed("finished") {}
        }

        /// Конец операции, за которой другой нет; возврат — её отказ.
        async fn done(&mut self, n: &str) -> Option<OpError> {
            self.finished().await;
            assert!(self.inst.view().operation.is_none());
            self.inst.view().errors.get(&name(n)).map(|f| f.error.clone())
        }

        async fn uninstall(&mut self, n: &str, settings: Settings, force: bool) -> Option<OpError> {
            self.inst.uninstall(n, settings, force).await.unwrap();
            self.done(n).await
        }

        async fn install(&mut self, n: &str) -> Option<OpError> {
            self.inst.install(n).await.unwrap();
            self.done(n).await
        }

        /// Запросы, полученные помощником, по порядку.
        fn reqs(&self) -> Vec<Value> {
            let s = std::fs::read_to_string(self.d.join("reqs")).unwrap_or_default();
            s.lines().map(|l| serde_json::from_str(l).unwrap()).collect()
        }

        /// Модули, за которыми звали помощника.
        fn fetched(&self) -> Vec<String> {
            let of = |r: Value| Path::new(r["dir"].as_str().unwrap()).parent().unwrap().file_name().unwrap().to_str().unwrap().to_owned();
            self.reqs().into_iter().map(of).collect()
        }

        fn fetch(&self, body: &str) {
            std::fs::write(self.d.join("fetch.sh"), body).unwrap();
        }

        fn link(&self, n: &str) -> Option<String> {
            Some(std::fs::read_link(self.d.join("mods").join(n).join("current")).ok()?.to_str().unwrap().to_owned())
        }

        /// Имена в `<d>/<dir>`, по алфавиту.
        fn ls(&self, dir: &str) -> Vec<String> {
            let mut v: Vec<String> = std::fs::read_dir(self.d.join(dir)).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect();
            v.sort();
            v
        }

        /// Установлена версия ядра и ничего кроме неё; прежних файлов нет.
        fn fresh(&self, n: &str) {
            assert_eq!(self.link(n).as_deref(), Some(crate::VERSION));
            assert_eq!(self.ls(&format!("mods/{n}")), [crate::VERSION, "current"]);
            assert_eq!(self.ls(&format!("mods/{n}/current")), ["awgm-mod", "manifest.json"]);
        }

        fn code(&self, n: &str) -> Option<Code> {
            self.inst.view().errors.get(&name(n)).map(|f| f.error.code)
        }

        /// Имена отказов каталога и `kind` каждого — как в ответе ручки.
        async fn kinds(&self) -> Value {
            let c = self.call("GET", "/api/modules/catalog", "").await.1;
            c["errors"].as_object().unwrap().iter().map(|(n, e)| (n.clone(), e["kind"].clone())).collect()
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

    // B26. Хук `aa` отказал, модули нужны друг другу: `bb` удалён, `aa` стоит без процесса — его следы
    // снимает `unmark_all`, есть модуль на диске или нет. Мутации: выход на первом отказе → `bb`
    // остался; `unwrap_or(0)` → паника; отказ не в возврате; настройки удаляются — красный.
    #[tokio::test]
    async fn remove_all_goes_past_refusal_b26() {
        let needs = |n: &'static str| move |m: &mut Manifest| m.requires.modules = vec![name(n)];
        let x = ix(|d| vec![
            Found::Ok(put(d, "aa", &with_hook("exit 0", "exit 1"), needs("bb"))),
            Found::Ok(put(d, "bb", &with_hook("exit 0", NO_HOOK), needs("aa"))),
        ]).await;
        let cfg = Cfg { modules: x.d.join("mods"), ndm: x.d.join("ndm"), data: x.d.join("data"), catalog: Arc::new(disk::empty_catalog()), fetch: PathBuf::new(), space };
        let ctx = Ctx { cfg, modules: x.m.clone(), exclusive: x.ex.clone(), ports: crate::testutil::ports(&x.w, x.m.clone()), publications: crate::testutil::publications(&x.w, x.m.clone()), ndms: x.w.ndms.clone(), bus: x.w.bus.clone() };
        let failed = remove_all(&ctx).await;
        assert_eq!(failed.iter().map(|(n, e)| (n.as_str(), e.code)).collect::<Vec<_>>(), [("aa", Code::HookFailed)]);
        assert!(x.m.pid("aa").is_none() && x.has("mods/aa/current") && !x.has("mods/bb"));
        assert_eq!((x.log(), x.removals(), x.has(HOOK_FILE)), (vec!["хук".to_owned()], 0, true));
        unmark_all(&ctx).await.unwrap();
        assert_eq!((x.removals(), x.has(HOOK_FILE)), (1, false));
        assert!(x.has("data/aa.json") && x.has("data/bb.json"));
        x.fin().await;
    }

    fn port_line(module: &str, n: u16) -> Value {
        awgm_devkit::port_line("USER", module, n)
    }

    impl Ix {
        /// Порты `aa`: заявка со строкой и строка без заявки; рядом — порт `bb` и правило человека.
        async fn ports(&self) {
            for (who, n) in [("aa", 2053), ("bb", 2055)] {
                let c = crate::module::ports::PortClaim { module: name(who), on: ["PPPoE0".to_owned()].into(), closed: BTreeSet::new(), off: false };
                self.w.store.update(move |d| { d.ports.insert(format!("tcp/{n}").parse().unwrap(), c); Ok::<(), ()>(()) }).await.unwrap();
            }
            let mut ssh = port_line("x", 22);
            ssh["description"] = "ssh".into();
            self.f.acl(|l, _| *l = vec![ssh, port_line("aa", 2053), port_line("aa", 2054), port_line("bb", 2055)]);
        }

        /// Порты из описаний строк и порты заявок.
        fn open(&self) -> (Vec<String>, Vec<String>) {
            let lines = self.f.acl(|l, _| l.iter().map(|l| l["destination-port"].as_str().unwrap().to_owned()).collect());
            (lines, self.w.store.get().ports.keys().map(ToString::to_string).collect())
        }
    }

    fn strs<const N: usize>(a: [&str; N]) -> Vec<String> {
        a.map(str::to_owned).into()
    }

    // B6. Правило, исправленное человеком, остаётся и удалению не мешает. Мутации: `unmark` порты не снимает;
    // снимаются и чужие; правленая — отказ → красный.
    #[tokio::test]
    async fn uninstall_closes_ports() {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
        x.ports().await;
        x.f.acl(|l, _| {
            let mut edited = port_line("aa", 2056);
            edited["source"] = "203.0.113.5".into();
            edited["source-mask"] = "255.255.255.255".into();
            l.push(edited);
        });
        assert_eq!(x.uninstall("aa", Settings::Keep, false).await, None);
        assert_eq!(x.open(), (strs(["22", "2055", "2056"]), strs(["tcp/2055"])));
        assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("tcp/2056") && l.contains("оставлена")));
        x.gone().await;
        x.fin().await;
    }

    // Review Focus 5: NDMS отказала или молчит. Без `force` модуль остаётся; с ним — удалён, а порт закрывает
    // следующий старт ядра. Мутации: отказ — лишь `W`; отказ останавливает и `force`; заявка при отказе
    // стёрта (закрыть порт больше некому) → красный.
    #[tokio::test]
    async fn uninstall_ports_refused_by_ndms() {
        for (reply, code) in [(Reply::Status("boom"), Code::NdmsRejected), (Reply::Transport, Code::NdmsTimeout)] {
            let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
            x.ports().await;
            x.f.rule("access-list", reply);
            x.running_holder("aa").await;
            let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
            assert_eq!((e.code, e.forcible), (code, true), "{e:?}");
            assert!(e.message.contains("список USER"), "{e:?}");
            assert_eq!(x.open(), (strs(["22", "2053", "2054", "2055"]), strs(["tcp/2053", "tcp/2055"])));
            assert_eq!(x.right().as_deref(), Some("aa"));
            x.intact("aa").await;
            assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
            assert_eq!(x.open().1, strs(["tcp/2053", "tcp/2055"]));
            // M3: модулю, поставленному заново, порт не достанется. Мутация: без `shut` → красный.
            assert_eq!(x.w.store.get().ports.values().map(|c| c.off).collect::<Vec<_>>(), [true, false]);
            assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("удаление продолжено") && l.contains("список USER")));
            x.gone().await;
            x.f.clear_rules();
            let mods = Modules::fixed(vec![(edit(module(&x.d.join("left"), "bb", "exit 0"), |m| m.capabilities = vec![awgm_proto::manifest::Capability::Ports]), None)]);
            let task = crate::testutil::ports(&x.w, mods).start(true);
            let mut snap = x.w.store.subscribe();
            within(snap.wait_for(|c| c.ports.len() == 1)).await.unwrap();
            task.abort();
            assert_eq!(x.open(), (strs(["22", "2055"]), strs(["tcp/2055"])));
            x.fin().await;
        }
    }

    impl Ix {
        /// Публикация `cloud` модуля `aa`: заявка и запись.
        async fn publication(&self) {
            let p = json!({"owned": ["cloud"], "claims": {"cloud": {"aa": [{"pathPrefix": "/", "target": {"port": 8080}}]}}});
            let p: crate::module::publications::Published = serde_json::from_value(p).unwrap();
            self.w.store.update(move |d| { d.publications = p; Ok::<(), ()>(()) }).await.unwrap();
            self.f.proxies(|p| drop(p.insert("cloud".into(), json!({}))));
        }

        /// Имена записей роутера и раздел `core.json`.
        fn published(&self) -> (Vec<String>, Value) {
            let records = self.f.proxies(|p| p.keys().cloned().collect());
            (records, serde_json::to_value(&self.w.store.get().publications).unwrap())
        }
    }

    // B9, Review Focus 3: NDMS отказала или молчит. Без `force` модуль и заявка на месте; с ним модуля и заявок
    // нет, запись снимет следующий старт. Мутации: отказ — лишь `W`; отказ останавливает и `force`; `force`
    // стирает `owned`; `unmark` без `shut` → красный.
    #[tokio::test]
    async fn uninstall_publication_refusal_stops_unless_forced() {
        for (reply, code) in [(Reply::Status("boom"), Code::NdmsRejected), (Reply::Transport, Code::NdmsTimeout)] {
            let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
            x.publication().await;
            let was = x.published();
            x.f.rule("proxy", reply);
            x.running_holder("aa").await;
            let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
            assert_eq!((e.code, e.forcible), (code, true), "{e:?}");
            assert!(e.message.contains("публикация cloud"), "{e:?}");
            assert_eq!((x.published(), x.right().as_deref()), (was, Some("aa")));
            x.intact("aa").await;
            assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
            assert_eq!(x.published(), (strs(["cloud"]), json!({"owned": ["cloud"]})));
            assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("удаление продолжено") && l.contains("публикация cloud")));
            x.gone().await;
            x.f.clear_rules();
            crate::testutil::publications(&x.w, Modules::fixed(Vec::new())).start(true).await.unwrap();
            assert_eq!(x.published(), (vec![], json!({})));
            x.fin().await;
        }
    }

    // Решение контроллера: версия без права `publications` — заявки отзываются сразу. Мутации: без отзыва; отзыв
    // и у версии с правом; отказ роутера оставляет заявку → красный.
    #[tokio::test]
    async fn update_without_right_revokes_publications() {
        for (keeps, refused) in [(true, false), (false, false), (false, true)] {
            let mut x = ix(|d| {
                tree(d, "aa", |m| if keeps { m.capabilities = vec![awgm_proto::manifest::Capability::Publications] });
                own(d, "aa", RUN)
            })
            .await;
            x.publication().await;
            let was = x.published();
            if refused {
                x.f.rule("proxy", Reply::Status("boom"));
            }
            x.fetch(GOT);
            assert_eq!(x.install("aa").await, None);
            let want = match (keeps, refused) {
                (true, _) => was,
                (false, false) => (vec![], json!({})),
                (false, true) => (strs(["cloud"]), json!({"owned": ["cloud"]})),
            };
            assert_eq!(x.published(), want, "{keeps} {refused}");
            if refused {
                assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("публикаций не сняты")));
            }
            x.fin().await;
        }
    }

    // Версия без права `ports` закрывает порты сразу. Мутации: без отзыва; отзыв и у версии с правом; отказ
    // роутера без `shut`; `purge` вместо `forget` — уходит и доступ с интерфейса → красный.
    #[tokio::test]
    async fn update_without_right_closes_ports() {
        for (keeps, refused) in [(true, false), (false, false), (false, true)] {
            let mut x = ix(|d| {
                tree(d, "aa", |m| if keeps { m.capabilities = vec![awgm_proto::manifest::Capability::Ports] });
                own(d, "aa", RUN)
            })
            .await;
            x.ports().await;
            // Строка `aa`, но не порта.
            x.f.acl(|l, _| {
                let mut access = port_line("aa", 2060);
                access["description"] = "aa: доступ [awgm:aa/s1]".into();
                l.push(access);
            });
            if refused {
                x.f.rule("access-list", Reply::Status("boom"));
            }
            x.fetch(GOT);
            assert_eq!(x.install("aa").await, None);
            let all = (strs(["22", "2053", "2054", "2055", "2060"]), strs(["tcp/2053", "tcp/2055"]));
            let want = if keeps || refused { all } else { (strs(["22", "2054", "2055", "2060"]), strs(["tcp/2055"])) };
            assert_eq!(x.open(), want, "{keeps} {refused}");
            assert_eq!(x.w.store.get().ports.values().map(|c| c.off).filter(|off| *off).count(), usize::from(refused), "{keeps} {refused}");
            if refused {
                assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("порты не закрыты")));
            }
            x.fin().await;
        }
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
        assert_eq!(x.inst.view().errors.get(&name("aa")).map(|f| &f.error), Some(&e));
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

    // B14, R018. Мутации: без `force` — отказ хука; право остаётся → красный.
    #[tokio::test]
    async fn uninstall_broken_skips_hook() {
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
        assert_eq!(x.row("aa").await.unwrap()["actions"], json!(["install", "uninstall"]));
        assert_eq!(x.uninstall("aa", Settings::Keep, false).await, None);
        assert_eq!((x.right(), x.removals(), x.has(HOOK_FILE), x.has("data/aa.json")), (None, 1, false, true));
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
        assert_eq!(v["operation"], json!({"id": x.inst.view().id, "name": "aa", "kind": "uninstall", "cancellable": false, "steps": []}));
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

    // П12. Мутация: `FLAG` не возвращается → 202, красный.
    #[cfg(feature = "dev")]
    #[tokio::test]
    async fn uninstall_flag_module_409() {
        let x = ix(|d| vec![Found::Ok(Installed { source: Source::Flag, ..put(d, "aa", "exit 0", |_| {}) })]).await;
        let (s, v) = x.call("POST", "/api/modules/aa/uninstall", r#"{"settings":"keep","force":true}"#).await;
        assert_eq!((s, &v["code"], &v["message"]), (409, &json!("conflict"), &json!("компонент задан флагом --module: не ставится и не снимается")));
        assert!(x.has("mods/aa/current/run.sh") && x.inst.view().operation.is_none());
        assert!(!x.row("aa").await.unwrap()["actions"].as_array().unwrap().contains(&json!("uninstall")));
        x.fin().await;
    }

    // `<имя>` — ссылка: удаление за неё не ходит и с `force`. Мутация: не смотреть, что это каталог
    // → процесс снят, `current` за ссылкой удалён, красный.
    #[tokio::test]
    async fn uninstall_symlinked_home_untouched() {
        let mut x = ix(|d| own(d, "aa", RUN)).await;
        let pid = x.running_holder("aa").await;
        away(&x);
        let e = x.uninstall("aa", Settings::Delete, true).await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("mods/aa — не каталог"), "{e:?}");
        assert_eq!((x.m.pid("aa"), alive(pid), x.right().as_deref()), (Some(pid), true, Some("aa")));
        assert_eq!(x.ls("mods/out"), [".keep", crate::VERSION, "current"]);
        assert!(x.has("data/aa.json") && x.has(HOOK_FILE));
        x.fin().await;
    }

    // `current` — настоящий каталог: не наша раскладка. Не тронуто ничего, модуль работает.
    // Мутация: без `check_layout` → процесс снят, право стёрто, красный.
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
            let want = if io { (Code::Internal, "mod-aa.lock") } else { (Code::Conflict, "прежний процесс компонента (pid -1) не завершился") };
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

    // Ядро не останавливается: `Unavailable` — отказ. Мутация: смотреть только код → отказа нет, красный.
    #[tokio::test]
    async fn uninstall_unavailable_without_stop_is_failure() {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", "exit 0", |_| {}))]).await;
        x.m.clone().shutdown().await;
        assert_eq!(x.uninstall("aa", Settings::Keep, false).await.map(|e| e.code), Some(Code::Unavailable));
        assert!(matches!(&x.errors()[..], [l] if l.contains("модуль aa: удаление: ")));
        x.fin().await;
    }

    fn server() -> crate::Server {
        crate::Server::spawn(|rx| async move {
            let _ = rx.await;
            Ok(())
        })
    }

    // Хук и модуль по SIGTERM не выходят: команда — обоим сразу, SIGKILL обоих — через один `STOP_BOUND`.
    // Часы — после SIGTERM обоим: к нему владелец уже взвёл границу. Одного `yield_now` мало: чужой поток
    // (SIGCHLD соседнего теста) отмечает владельца разбуженным раньше, чем ставит в очередь.
    // Мутации: ждать установщик, потом звать `modules.shutdown()` → модули не закрыты, висит;
    // наоборот → установщик не закрыт; прерванное удаление — отказ → красный.
    #[tokio::test(start_paused = true)]
    async fn halt_stops_installer_and_modules_together() {
        let h = hold();
        let deaf = |f: &str| format!("trap 'echo TERM > \"$D/{f}\"' TERM; echo $$ > \"$D/{f}\"; while :; do sleep 1000 & wait; done");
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
            for f in ["at", "mods/bb/current/up"] {
                assert_eq!(x.line(f).await, "TERM");
            }
            tokio::time::advance(STOP_BOUND).await;
        });
        assert_eq!((r, t0.elapsed()), (Ok(()), STOP_BOUND));
        assert_eq!(pids.map(alive), [false, false]);
        assert_eq!((x.code("aa"), x.errors()), (None, Vec::new()));
        assert!(x.has("mods/aa/current/run.sh"));
        drop(h);
    }

    // Не кончаются ни операция, ни модуль: окно одно на обоих, предупреждение — о каждом.
    // Мутация: два `timeout` по очереди → два окна, красный.
    #[tokio::test(start_paused = true)]
    async fn halt_waits_installer_and_modules_in_one_window() {
        let inst = Installer::idle(disk::empty_catalog());
        *lock(&inst.0.hand) = Some(Hand { tx: mpsc::unbounded_channel().0, _stop: watch::channel(()).0, probe: None, apply: None, task: tokio::spawn(std::future::pending()) });
        crate::log::take_lines();
        let t0 = Instant::now();
        let r = crate::halt(&Bus::new("x".into()), (server(), "HTTP"), inst, Modules::stuck(), server(), Path::new("/nonexistent/core.sock")).await;
        assert_eq!((r, t0.elapsed()), (Ok(()), crate::MODULES_DOWN_BOUND));
        let warns: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ")).collect();
        assert!(matches!(&warns[..], [a, b] if a.contains("операция над модулем") && b.contains("модули не вышли")), "{warns:?}");
    }

    /// Модуль прежней версии `0.9`: не запускается, и файлы его не растут.
    fn asleep(d: &Path, n: &str, hook: &str) -> Found {
        Found::Ok(put_at(d, n, "0.9", &with_hook("exit 0", hook), |m| m.version = "0.9".into()))
    }

    /// Байты файлов каталога, без вложенных; FIFO — 0.
    fn bytes(dir: PathBuf) -> u64 {
        std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().metadata().unwrap()).filter(|m| m.is_file()).map(|m| m.len()).sum()
    }

    // В1, П8. Мутации: без отбора по `ARCH` → `cc` в ответе; `installed` всегда `true`; `errors` не
    // отдаётся; без операции `operation` нет в ответе; группа — константа; `diskBytes` — `size`; сторонний
    // не посчитан; место установленного — из каталога выпуска; `replacedBytes` с манифестом → красный.
    #[tokio::test]
    async fn catalog_route_shape() {
        let mut x = ix(|d| {
            let foo = put_at(d, "x-foo", "0.4.1", "exit 0", |m| {
                third(m, "0.4.1");
                m.contract = Some(awgm_proto::CONTRACT - 1);
            });
            vec![asleep(d, "aa", "exit 1"), Found::Ok(foo)]
        })
        .await;
        std::fs::write(x.d.join("space"), "5000").unwrap();
        let row = |n: &str, req: Value, installed: bool| {
            json!({"name": n, "title": {"ru": format!("М {n}"), "en": n}, "description": {"ru": "о", "en": "d"}, "group": "rules", "requires": req,
                "size": 7, "unpackedSize": 9, "diskBytes": 9, "installed": installed})
        };
        let modules = |aa: bool| json!([row("aa", json!([]), aa), row("bb", json!(["aa"]), false)]);
        let mods = x.d.join("mods");
        let disk = |v: &str| {
            let (all, own) = (bytes(mods.join(v)), std::fs::metadata(mods.join(v).join("manifest.json")).unwrap().len());
            assert!(own > 0 && own < all);
            json!({"diskBytes": all, "replacedBytes": all - own})
        };
        let both = || json!({"aa": disk("aa/0.9"), "x-foo": disk("x-foo/0.4.1")});
        let before = both();
        assert_ne!(before["aa"], before["x-foo"]);
        let want = |aa: bool, errors: Value, disk: Value| json!({"modules": modules(aa), "operation": null, "errors": errors, "pending": null, "probeError": null, "freeBytes": 5000, "reserveBytes": 4 << 20, "installed": disk});
        assert_eq!(x.call("GET", "/api/modules/catalog", "").await, (200, want(true, json!({}), before)));
        let e = x.uninstall("aa", Settings::Keep, false).await.unwrap();
        assert_eq!(x.call("GET", "/api/modules/catalog", "").await, (200, want(true, json!({"aa": {"kind": "uninstall", "force": true, "settings": "keep", "code": "hook_failed", "message": e.message}}), both())));
        assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
        assert_eq!(x.call("GET", "/api/modules/catalog", "").await, (200, want(false, json!({}), json!({"x-foo": disk("x-foo/0.4.1")}))));
        x.fin().await;
    }

    // П8. Место неизвестно — это не «места нет», и накопитель считается не ubifs. Мутации: 0 вместо `null`;
    // неизвестное — ubifs; ubifs не делится у каталога, у установленного или у ждущего → красный.
    #[tokio::test]
    async fn catalog_free_unknown_is_null() {
        let mut x = ix(|d| vec![asleep(d, "aa", "exit 0")]).await;
        x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
        assert_eq!(x.probe(URL).await, None);
        let all = bytes(x.d.join("mods/aa/0.9"));
        let replaced = all - std::fs::metadata(x.d.join("mods/aa/0.9/manifest.json")).unwrap().len();
        let seen = |v: Value| (v["freeBytes"].clone(), v["modules"][0]["diskBytes"].clone(), v["installed"]["aa"].clone(), v["pending"]["diskBytes"].clone());
        File::create(x.d.join("ubifs")).unwrap();
        assert_eq!(seen(x.catalog().await), (Value::Null, json!(9), json!({"diskBytes": all, "replacedBytes": replaced}), json!(900)));
        // Место, пока скачанное ждёт.
        std::fs::write(x.d.join("space.staged"), "5000").unwrap();
        assert_eq!(seen(x.catalog().await), (json!(5000), json!(4), json!({"diskBytes": all / 2, "replacedBytes": replaced / 2}), json!(450)));
        x.fin().await;
    }

    // B6, B17. Мутации: запуск помощника с адресом в argv; stdin не закрыт → висит; шаги без
    // зрителей или не в порядке; без инвалидации `installed`; `bin` остаётся 0644 → модуль не
    // запустился — красный.
    #[tokio::test]
    async fn install_b6_lays_out_and_starts() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            Vec::new()
        })
        .await;
        let panel = x.w.bus.subscribe(SubKind::Panel);
        assert_eq!(x.call("POST", "/api/modules/aa/install", "").await, (202, Value::Null));
        assert_eq!(x.inst.view().operation, Some((Some(name("aa")), "install")));
        let (mut steps, mut installed, mut starts, mut end) = (Vec::new(), 0, 0, 0);
        while end < 2 {
            match &*x.tap.recv().await.unwrap() {
                Event::Stream { name, data } => {
                    assert_eq!((name.as_str(), &data["name"]), ("modules:progress", &json!("aa")));
                    steps.push(json!([data["step"], data["done"], data["total"]]));
                }
                Event::Core(CoreEvent::ModuleChanged { state: ModuleState::Starting, .. }) => starts += 1,
                Event::Core(CoreEvent::ModuleChanged { state, .. }) => {
                    // Код выхода `/bin/true` под чужим именем — дело системы: в Alpine это общий бинарь.
                    assert!(matches!(state, ModuleState::Stopped | ModuleState::Failed), "{state:?}");
                    end += 1;
                }
                e if *e == changed("installed") => installed += 1,
                e if *e == changed("finished") => end += 1,
                _ => {}
            }
        }
        assert_eq!(steps, [json!(["download", 7, 7]), json!(["verify", 0, 0]), json!(["unpack", 9, 9]), json!(["start", 0, 0])]);
        assert_eq!((installed, starts, x.inst.view().errors.len()), (1, 1, 0));
        x.fresh("aa");
        let mode = |f: &str| x.d.join(f).metadata().unwrap().permissions().mode() & 0o7777;
        assert_eq!([mode("mods"), mode("mods/aa"), mode("mods/aa/current/awgm-mod")], [0o755; 3]);
        let home = x.d.join("mods/aa");
        let want = json!({"source": {"url": "https://h/a?key=SECRET"}, "archive": home.join(".archive"), "dir": home.join(".new"),
            "sha256": "0".repeat(64), "size": 7, "maxArchive": 7, "maxUnpacked": 9});
        assert_eq!(x.reqs(), [want]);
        assert_eq!(std::fs::read_to_string(x.d.join("argv")).unwrap(), "module\n");
        assert_eq!(x.row("aa").await.unwrap()["version"], crate::VERSION);
        assert!(crate::log::take_lines().iter().any(|l| l.contains("модуль aa установлен")));
        // Без зрителей хода нет.
        drop(panel);
        x.inst.install("aa").await.unwrap();
        loop {
            match &*x.tap.recv().await.unwrap() {
                Event::Stream { data, .. } => panic!("ход без зрителей: {data}"),
                e if *e == changed("finished") => break,
                _ => {}
            }
        }
        assert_eq!(x.code("aa"), None);
        x.fin().await;
    }

    // B6. Мутация: `swap_current` до `rename` → висячая ссылка на диске, красный.
    #[tokio::test]
    async fn install_rename_failure_leaves_no_current() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            std::fs::create_dir_all(d.join("mods/aa")).unwrap();
            std::fs::write(d.join("mods/aa").join(crate::VERSION), "").unwrap();
            Vec::new()
        })
        .await;
        let e = x.install("aa").await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains(crate::VERSION), "{e:?}");
        assert_eq!((x.ls("mods/aa"), x.m.state("aa")), (vec![crate::VERSION.to_owned()], None));
        x.fin().await;
    }

    // Отказ между `rename` и заменой ссылки: у нового модуля и у прежней версии; та же версия
    // ссылку не меняет, и отказать нечему. Мутации: не удалять каталог версии → он на месте;
    // менять ссылку всегда → отказ при той же версии — красный.
    #[tokio::test]
    async fn install_retry_after_swap_failure() {
        // Помеха — при скачивании: прежние остатки установка убирает сама.
        let block = format!("mkdir -p \"${{dir%.new}}.current/x\"\n{GOT}");
        for old in [false, true] {
            let mut x = ix(|d| {
                tree(d, "aa", |_| {});
                if old { vec![Found::Ok(put_at(d, "aa", "0.9", "exit 0", |m| m.version = "0.9".into()))] } else { Vec::new() }
            })
            .await;
            x.fetch(&block);
            let e = x.install("aa").await.unwrap();
            assert!(e.code == Code::Internal && e.message.contains(".current"), "{e:?}");
            assert!(!x.has(&format!("mods/aa/{}", crate::VERSION)));
            assert_eq!(x.link("aa").as_deref(), old.then_some("0.9"));
            assert_eq!(x.has("mods/aa/0.9/run.sh"), old);
            // Помеха убрана вместе с остатками.
            assert!(!x.has("mods/aa/.current") && !x.has("mods/aa/.new"));
            x.fetch(GOT);
            assert_eq!(x.install("aa").await, None);
            x.fresh("aa");
            x.fin().await;
        }
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            own(d, "aa", "exit 0")
        })
        .await;
        x.fetch(&block);
        assert_eq!(x.install("aa").await, None);
        x.fresh("aa");
        x.fin().await;
    }

    /// Каталог работающего `aa` унесён в `mods/out`, на его месте — ссылка; рядом с файлами
    /// версии — чужой файл с точкой.
    fn away(x: &Ix) {
        std::fs::rename(x.d.join("mods/aa"), x.d.join("mods/out")).unwrap();
        std::os::unix::fs::symlink("out", x.d.join("mods/aa")).unwrap();
        std::fs::write(x.d.join("mods/out/.keep"), "k").unwrap();
    }

    // `<имя>` — ссылка: ядро по ней не ходит ни ставить, ни убирать, ни срезать; модуль работает.
    // Мутации: не смотреть, что это каталог → срез: `run.sh` нет, процесс снят; смотреть позже
    // `claim` и среза → то же; `discard` по ссылке → `.keep` нет — красный.
    #[tokio::test]
    async fn install_symlinked_home_refused() {
        for short in [false, true] {
            let mut x = ix(|d| {
                tree(d, "aa", |_| {});
                own(d, "aa", RUN)
            })
            .await;
            let pid = x.running_holder("aa").await;
            away(&x);
            let ver = format!("mods/out/{}", crate::VERSION);
            let before = (x.ls("mods/out"), x.ls(&ver));
            if short {
                std::fs::write(x.d.join("space"), (15 + disk::SPACE_RESERVE).to_string()).unwrap();
            }
            let e = x.install("aa").await.unwrap();
            assert!(e.code == Code::Internal && e.message.contains("mods/aa — не каталог"), "{e:?}");
            assert_eq!(((x.ls("mods/out"), x.ls(&ver)), x.reqs().len()), (before, 0), "short: {short}");
            assert_eq!((x.m.pid("aa"), alive(pid), x.right().as_deref()), (Some(pid), true, Some("aa")));
            x.fin().await;
        }
    }

    // Остаток, который старт ядра не убрал (отказ удаления). Мутация: не убирать до скачивания →
    // распаковка попадает в остаток, `bad_archive`, красный.
    #[tokio::test]
    async fn install_clears_leftover_before_fetch() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            let home = d.join("mods/aa");
            std::fs::create_dir_all(&home).unwrap();
            std::os::unix::fs::symlink("1.0-real", home.join("1.0")).unwrap();
            std::os::unix::fs::symlink("1.0", home.join("current")).unwrap();
            disk::sweep(&d.join("mods"));
            std::fs::create_dir_all(home.join(".new/half")).unwrap();
            std::fs::write(home.join(".archive"), "half").unwrap();
            disk::find(&d.join("mods")).unwrap()
        })
        .await;
        x.fetch(&format!("ls -A \"${{dir%/.new}}\" >> \"$D/log\"\n{GOT}"));
        assert_eq!(x.install("aa").await, None);
        assert_eq!(x.log(), ["1.0", "current"]);
        assert_eq!((x.link("aa").as_deref(), x.m.manifest("aa").is_some()), (Some(crate::VERSION), true));
        x.fin().await;
    }

    // Ядро останавливается, когда новая версия уже на месте: установка доходит до конца, модуль
    // запустит следующий старт. Мутация: `Closed` от `replace` — отказ → красный.
    #[tokio::test]
    async fn install_finishes_while_core_stops() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            own(d, "aa", RUN)
        })
        .await;
        let pid = x.running_holder("aa").await;
        x.fetch(&format!("{GOT}: > \"$D/got\""));
        x.inst.install("aa").await.unwrap();
        // До `replace` ещё уборка в своём потоке.
        while !x.has("got") || x.has("mods/aa/.new") {
            tokio::task::yield_now().await;
        }
        let (i, m) = (x.inst.clone().shutdown(), x.m.clone().shutdown());
        tokio::join!(i, m);
        assert_eq!((x.inst.view().errors.len(), alive(pid), x.m.pid("aa")), (0, false, None));
        x.fresh("aa");
    }

    // B17. Мутации: любой код → `download_failed`; `.new` не убирается; журнал без `escape` —
    // красный.
    #[tokio::test]
    async fn install_fetch_exit_codes_map_b17() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            Vec::new()
        })
        .await;
        for (exit, code) in [(10, Code::DownloadFailed), (11, Code::HashMismatch), (12, Code::BadArchive), (13, Code::NoSpace), (14, Code::DownloadFailed), (1, Code::Internal)] {
            x.fetch(&format!("mkdir \"$dir\"; : > \"${{dir%.new}}.archive.part\"; printf 'h: причина {exit}\\033\\n' >&2; exit {exit}"));
            let e = x.install("aa").await.unwrap();
            assert_eq!((e.code, e.message.as_str()), (code, format!("h: причина {exit}\u{1b}").as_str()));
            assert_eq!(x.ls("mods/aa"), Vec::<String>::new());
            let log = x.errors();
            assert!(matches!(&log[..], [l] if l.contains(&format!("модуль aa: установка: h: причина {exit}\\u{{1b}}"))), "{log:?}");
        }
        // Причины нет — код или сигнал.
        for (sh, why) in [("exit 3", "код 3"), ("kill -9 $$", "сигнал 9")] {
            x.fetch(sh);
            let e = x.install("aa").await.unwrap();
            assert!(e.code == Code::Internal && e.message.contains(why), "{e:?}");
        }
        x.fetch(GOT);
        std::fs::rename(x.d.join("awgm-fetch"), x.d.join("away")).unwrap();
        let e = x.install("aa").await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("awgm-fetch"), "{e:?}");
        std::fs::rename(x.d.join("away"), x.d.join("awgm-fetch")).unwrap();
        assert_eq!(x.install("aa").await, None);
        x.fresh("aa");
        x.fin().await;
    }

    // Мутации: читать stderr после stdout → висит; не дочитывать сверх предела → висит; без
    // предела → длиннее 4 КиБ, красный.
    #[tokio::test]
    async fn install_stderr_flood_does_not_block() {
        let mut x = ix(|_| Vec::new()).await;
        x.fetch("head -c 1048576 /dev/zero | tr '\\0' '\\377' >&2 || exit 9\necho 'download 1 7'; exit 10");
        let e = x.install("aa").await.unwrap();
        assert!(e.code == Code::DownloadFailed && (1..=4096).contains(&e.message.len()), "{:?} {}", e.code, e.message.len());
        x.fin().await;
    }

    // B8. Мутации: имя, версия или `origin.json` не проверяются → модуль установлен, красный.
    #[tokio::test]
    async fn install_manifest_mismatch_is_bad_archive_b8() {
        let mut x = ix(|_| Vec::new()).await;
        let bad: [fn(&Path); 3] = [
            |d| tree(d, "aa", |m| m.name = name("bb")),
            |d| tree(d, "aa", |m| m.version = "0.0.1".into()),
            |d| {
                tree(d, "aa", |_| {});
                std::fs::write(d.join("tree/aa/origin.json"), "{}").unwrap();
            },
        ];
        for (f, why) in bad.into_iter().zip(["имя bb", "0.0.1", "origin.json"]) {
            f(&x.d);
            let e = x.install("aa").await.unwrap();
            assert!(e.code == Code::BadArchive && e.message.contains(why), "{e:?}");
            assert_eq!((x.ls("mods/aa"), x.m.state("aa")), (vec![], None));
        }
        x.fin().await;
    }

    // B9, Review Focus 4. Мутации: проверка после скачивания → помощник звали; `None` — «места
    // нет» → красный.
    #[tokio::test]
    async fn space_checked_before_download_b9() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            Vec::new()
        })
        .await;
        let need = 16 + disk::SPACE_RESERVE;
        let at = x.d.join("space");
        let have = |n: u64| std::fs::write(&at, n.to_string()).unwrap();
        have(need - 1);
        assert_eq!(x.inst.install("aa").await, Err(Refused::NoSpace { need, have: need - 1 }));
        let (s, v) = x.call("POST", "/api/modules/aa/install", "").await;
        assert_eq!((s, &v["code"], &v["details"]), (409, &json!("no_space"), &json!({"need": need, "have": need - 1})), "{v}");
        assert!(x.inst.view().operation.is_none() && !x.has("mods") && x.reqs().is_empty());
        have(need);
        assert_eq!(x.install("aa").await, None);
        std::fs::remove_file(x.d.join("space")).unwrap();
        assert_eq!(x.install("aa").await, None);
        assert_eq!(x.reqs().len(), 2);
        x.fin().await;
    }

    // Место кончилось между проверкой и операцией (зависимость его заняла): `no_space` с числами,
    // прежнее цело. Мутация: место смотреть только до начала → `bb` скачан, красный.
    #[tokio::test]
    async fn space_rechecked_for_each_module() {
        let mut x = ix(|d| {
            for n in ["aa", "bb"] {
                tree(d, n, |_| {});
            }
            Vec::new()
        })
        .await;
        let need = 16 + disk::SPACE_RESERVE;
        std::fs::write(x.d.join("space"), need.to_string()).unwrap();
        x.fetch(&format!("printf 5 > \"$D/space\"\n{GOT}"));
        x.inst.install("bb").await.unwrap();
        let e = x.done("bb").await.unwrap();
        assert_eq!((e.code, e.details), (Code::NoSpace, Some(json!({"need": need, "have": 5}))));
        assert_eq!((x.fetched(), x.has("mods/bb")), (vec!["aa".to_owned()], false));
        x.fresh("aa");
        x.fin().await;
    }

    /// Старый модуль: пишет свой pid в `$D/pid`, на SIGTERM — есть ли уже распакованный новый.
    const OLD: &str = r#"trap '[ -e "$D/mods/aa/.new/manifest.json" ] && c=есть || c=нет; echo "TERM: новый $c" >> "$D/log"; exit 0' TERM
echo $$ > "$D/pid"
echo up > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;

    // В7, B13, B15. Мутации: `claim` до запуска помощника → «нет»; `forget` и при той же группе →
    // права нет — красный.
    #[tokio::test]
    async fn reinstall_downloads_before_stop_v7() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            own(d, "aa", OLD)
        })
        .await;
        let pid = x.running_holder("aa").await;
        let dir = format!("mods/aa/{}", crate::VERSION);
        let before = x.ls(&dir);
        std::fs::write(x.d.join("data/aa.json"), "настройки").unwrap();
        for (sh, code) in [("echo e >&2; exit 10", Code::DownloadFailed), ("mkdir \"$dir\"", Code::BadArchive)] {
            x.fetch(sh);
            assert_eq!(x.install("aa").await.map(|e| e.code), Some(code));
            assert_eq!((x.m.pid("aa"), alive(pid), x.m.state("aa")), (Some(pid), true, Some(ModuleState::Running)));
            assert_eq!((x.ls(&dir), x.ls("mods/aa"), x.log()), (before.clone(), vec![crate::VERSION.to_owned(), "current".into()], vec![]));
        }
        x.fetch(GOT);
        assert_eq!(x.install("aa").await, None);
        assert_eq!((x.log(), alive(pid)), (vec!["TERM: новый есть".to_owned()], false));
        x.fresh("aa");
        assert_eq!(std::fs::read_to_string(x.d.join("data/aa.json")).unwrap(), "настройки");
        assert_eq!(x.right().as_deref(), Some("aa"));
        assert_eq!(x.code("aa"), None);
        x.fin().await;
    }

    // П9. Мутации: срез без `claim` → «жив»; без среза → файлы на месте; после отказа запись
    // прежняя → `stopped`; место — без учёта среза → 409; `have` в отказе — с
    // учётом среза → красный.
    #[tokio::test]
    async fn reinstall_strips_when_short_p9() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            own(d, "aa", OLD)
        })
        .await;
        let pid = x.running_holder("aa").await;
        let old = x.d.join("mods/aa").join(crate::VERSION);
        let need = 16 + disk::SPACE_RESERVE;
        let at = x.d.join("space");
        let have = |n: u64| std::fs::write(&at, n.to_string()).unwrap();
        // И со срезом не хватает: ничего не тронуто.
        let short = need - disk::freed(&old, false) - 1;
        have(short);
        assert_eq!(x.inst.install("aa").await, Err(Refused::NoSpace { need, have: short }));
        assert_eq!((x.m.pid("aa"), old.join("run.sh").exists()), (Some(pid), true));
        have(short + 1);
        x.fetch(r#"ls -A "$D/mods/aa/$V" >> "$D/log"; kill -0 "$(cat "$D/pid")" && echo жив >> "$D/log"; echo сеть >&2; exit 10"#);
        let e = x.install("aa").await.unwrap();
        assert_eq!(e.code, Code::DownloadFailed);
        assert_eq!(x.log(), ["TERM: новый нет", "manifest.json"]);
        let row = x.row("aa").await.unwrap();
        assert_eq!((&row["state"], &row["version"], &row["actions"]), (&json!("failed"), &json!(crate::VERSION), &json!(["install", "uninstall"])), "{row}");
        assert!(row["reason"].as_str().unwrap().starts_with("файлы компонента повреждены"), "{row}");
        assert_eq!(x.right().as_deref(), Some("aa"));
        // Без перезапуска ядра.
        have(need);
        x.fetch(GOT);
        assert_eq!(x.install("aa").await, None);
        x.fresh("aa");
        assert_eq!((x.right().as_deref(), x.m.manifest("aa").is_some()), (Some("aa"), true));
        x.fin().await;
    }

    // B18, П9: прежняя версия срезана, новая не скачалась — модуль `outdated`, не «повреждён».
    // Мутация: после отказа — всегда `Broken` → `failed`, красный.
    #[tokio::test]
    async fn install_strip_failure_keeps_outdated() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            vec![Found::Ok(put_at(d, "aa", "0.9", "exit 0", |m| m.version = "0.9".into()))]
        })
        .await;
        x.until("aa", ModuleState::Outdated).await;
        let need = 16 + disk::SPACE_RESERVE;
        std::fs::write(x.d.join("space"), (need - 1).to_string()).unwrap();
        x.fetch("ls -A \"$D/mods/aa/0.9\" >> \"$D/log\"; exit 10");
        assert_eq!(x.install("aa").await.map(|e| e.code), Some(Code::DownloadFailed));
        assert_eq!(x.log(), ["manifest.json"]);
        x.until("aa", ModuleState::Outdated).await;
        let row = x.row("aa").await.unwrap();
        assert_eq!((&row["version"], &row["actions"]), (&json!("0.9"), &json!(["reset", "install", "uninstall"])), "{row}");
        assert_eq!(row["hookless"], true);
        std::fs::remove_file(x.d.join("space")).unwrap();
        x.fetch(GOT);
        assert_eq!(x.install("aa").await, None);
        x.fresh("aa");
        x.fin().await;
    }

    // Каталог новой версии остался от неудачного удаления или установки, `current` — на прежней:
    // он убран, прежняя версия — тоже. Мутации: остаток не убирать → `ENOTEMPTY`; прежнюю не
    // удалять → `0.9` на месте — красный.
    #[tokio::test]
    async fn install_replaces_leftover_version_dir() {
        for old in [false, true] {
            let mut x = ix(|d| {
                tree(d, "aa", |_| {});
                let left = d.join("mods/aa").join(crate::VERSION).join("junk");
                let v = if old { vec![Found::Ok(put_at(d, "aa", "0.9", "exit 0", |m| m.version = "0.9".into()))] } else { Vec::new() };
                std::fs::create_dir_all(left).unwrap();
                v
            })
            .await;
            assert_eq!(x.install("aa").await, None);
            x.fresh("aa");
            x.fin().await;
        }
    }

    // B14: повреждённый ставится так же, право остаётся у него. Мутация: занимать только
    // исправного → `Conflict` у `adopt`, красный.
    #[tokio::test]
    async fn install_repairs_broken() {
        for to in ["2.0", crate::VERSION, "../out"] {
            let mut x = ix(|d| {
                tree(d, "aa", |_| {});
                std::fs::create_dir_all(d.join("mods/aa")).unwrap();
                std::fs::create_dir_all(d.join("mods/out/keep")).unwrap();
                std::os::unix::fs::symlink(to, d.join("mods/aa/current")).unwrap();
                disk::find(&d.join("mods")).unwrap()
            })
            .await;
            x.w.store.update(|c| {
                c.exclusive.insert("routing".into(), name("aa"));
                Ok::<(), ()>(())
            }).await.unwrap();
            assert_eq!(x.m.state("aa"), Some(ModuleState::Failed));
            assert_eq!(x.install("aa").await, None);
            x.fresh("aa");
            assert_eq!((x.right().as_deref(), x.m.manifest("aa").is_some(), x.has("mods/out/keep")), (Some("aa"), true, true));
            x.fin().await;
        }
    }

    // `current` — настоящий каталог: отказ до скачивания и остановки. Мутация: без
    // `check_layout` → помощник звали, красный.
    #[tokio::test]
    async fn install_real_directory_current_untouched() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            let i = put(d, "aa", RUN, |_| {});
            std::fs::remove_file(d.join("mods/aa/current")).unwrap();
            std::fs::rename(d.join("mods/aa/1.0"), d.join("mods/aa/current")).unwrap();
            vec![Found::Ok(i)]
        })
        .await;
        let pid = x.running_holder("aa").await;
        let e = x.install("aa").await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("mods/aa/current — каталог, а не ссылка"), "{e:?}");
        assert_eq!((x.m.pid("aa"), alive(pid), x.reqs().len()), (Some(pid), true, 0));
        assert!(x.has("mods/aa/current/run.sh"));
        x.fin().await;
    }

    // Модуль не занять (прежний процесс не снялся): скачанное убрано, файлы версии целы. Мутация:
    // отказ `claim` проглочен → установлено, красный.
    #[tokio::test]
    async fn install_claim_refused_touches_nothing() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            own(d, "aa", "exit 0")
        })
        .await;
        x.until("aa", ModuleState::Stopped).await;
        let lock = x.d.join("run/mod-aa.lock");
        std::os::unix::fs::symlink(&lock, &lock).unwrap();
        let e = x.install("aa").await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("mod-aa.lock"), "{e:?}");
        assert!(x.has("mods/aa/current/run.sh"));
        assert_eq!(x.ls("mods/aa"), [crate::VERSION, "current"]);
        std::fs::remove_file(&lock).unwrap();
        assert_eq!(x.install("aa").await, None);
        x.fresh("aa");
        x.fin().await;
    }

    // Review Focus 5. Мутации: `retire` + `adopt` вместо `replace` → панели сказано `removed`; и
    // ожидание между ними → модуля в списке нет — красный.
    #[tokio::test]
    async fn replace_keeps_right_without_gap() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            let mut v = own(d, "aa", OLD);
            v.extend(own(d, "bb", "exit 0"));
            v
        })
        .await;
        x.running_holder("aa").await;
        let (ex, m, inst) = (x.ex.clone(), x.m.clone(), x.inst.clone());
        inst.install("aa").await.unwrap();
        let busy = inst.clone();
        let rights = tokio::spawn(async move {
            let mut n = 0;
            while busy.view().operation.is_some() {
                assert_eq!(ex.take(&name("bb")).await, Err(Refusal::Held(name("aa"))));
                n += 1;
            }
            n
        });
        // Без других ожиданий: список виден на каждом обороте рантайма.
        let list = tokio::spawn(async move {
            while inst.view().operation.is_some() {
                assert_eq!(m.list().len(), 2);
                tokio::task::yield_now().await;
            }
        });
        loop {
            match &*x.tap.recv().await.unwrap() {
                e if *e == changed("removed") => panic!("запись убиралась"),
                e if *e == changed("finished") => break,
                _ => {}
            }
        }
        assert_eq!(x.code("aa"), None);
        assert!(rights.await.unwrap() > 1);
        list.await.unwrap();
        x.fresh("aa");
        assert_eq!(x.ex.take(&name("bb")).await, Err(Refusal::Held(name("aa"))));
        x.fin().await;
    }

    // Группу новый манифест сменил или не назвал — прежнее право и замок стёрты до запуска новой
    // версии. Мутации: без `forget` → право у `aa`, чужой замок занят; `forget` после запуска →
    // запуск раньше — красный.
    #[tokio::test]
    async fn reinstall_dropped_group_forgets_right() {
        for group in [None, Some("other")] {
            let locks = vec![awgm_proto::manifest::LockFile { path: "/tmp/x.lock".into(), title: "X".into() }];
            let decl = Decl { group: "routing".into(), locks };
            let (a, b) = (decl.clone(), decl);
            let mut x = ix(|d| {
                tree(d, "aa", |m| m.exclusive = group.map(|g| Decl { group: g.into(), locks: vec![] }));
                let i = put_at(d, "aa", crate::VERSION, RUN, |m| m.exclusive = Some(a));
                vec![Found::Ok(i), Found::Ok(put(d, "bb", "exit 0", |m| m.exclusive = Some(b)))]
            })
            .await;
            x.running_holder("aa").await;
            x.inst.install("aa").await.unwrap();
            loop {
                match &*x.tap.recv().await.unwrap() {
                    Event::Core(CoreEvent::ModuleChanged { name, state: ModuleState::Starting }) if name.as_str() == "aa" => break,
                    _ => {}
                }
            }
            assert_eq!(x.right(), None, "{group:?}");
            assert_eq!(x.ex.take(&name("bb")).await, Ok(()), "{group:?}");
            x.fresh("aa");
            x.fin().await;
        }
    }

    // Группа та же, замки другие: после `get` новой версии держатель держит ровно новый набор, без
    // перезапуска ядра. Новый занят чужим — отказ с его названием, право остаётся, не держится
    // ничего; освободился — следующий `get` берёт все. Мутации: `Taken` не пересматривать → новый
    // замок свободен; совпавший открыть заново → `Busy` на своём же; лишние не отпускать → прежний
    // занят — красный.
    #[tokio::test]
    async fn reinstall_changed_locks_are_retaken() {
        for busy in [false, true] {
            let decl = |f: [&str; 2]| Decl {
                group: "routing".into(),
                locks: f.map(|f| awgm_proto::manifest::LockFile { path: format!("/tmp/{f}.lock"), title: f.to_uppercase() }).into(),
            };
            let mut x = ix(|d| {
                tree(d, "aa", |m| m.exclusive = Some(decl(["keep", "new"])));
                vec![Found::Ok(put_at(d, "aa", crate::VERSION, RUN, |m| m.exclusive = Some(decl(["old", "keep"]))))]
            })
            .await;
            let root = x.d.join("root");
            // Свободны для службы вне AWGM.
            let free = || ["old", "keep", "new"].map(|f| service_at(&root, &format!("/tmp/{f}.lock")).is_some());
            x.running_holder("aa").await;
            assert_eq!(free(), [false, false, true]);
            assert_eq!(x.install("aa").await, None);
            if busy {
                let foreign = service_at(&root, "/tmp/new.lock").unwrap();
                for _ in 0..2 {
                    assert_eq!(x.ex.get(&name("aa")).await, Err(Refusal::Busy("NEW".into())));
                }
                assert_eq!((x.right().as_deref(), free()), (Some("aa"), [true, true, false]));
                assert_eq!(x.ex.view(&name("aa")).await.unwrap().lock.as_deref(), Some("NEW"));
                drop(foreign);
            }
            assert_eq!(x.ex.get(&name("aa")).await.map(|s| s.holder), Ok(Some(name("aa"))), "busy: {busy}");
            assert_eq!((x.right().as_deref(), free()), (Some("aa"), [true, false, false]));
            x.fin().await;
        }
    }

    // Право не стёрлось: прежняя версия цела и снова работает. Мутация: `forget` после замены
    // файлов → прежних файлов нет, красный.
    #[tokio::test]
    async fn reinstall_forget_failure_restarts_old() {
        let mut x = ix(|d| {
            tree(d, "aa", |m| m.exclusive = None);
            own(d, "aa", RUN)
        })
        .await;
        let pid = x.running_holder("aa").await;
        x.fetch(&format!("mv \"$D/core.json\" \"$D/core.bak\"; mkdir \"$D/core.json\"\n{GOT}"));
        let e = x.install("aa").await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("core.json"), "{e:?}");
        x.line("mods/aa/current/up").await;
        assert!(!alive(pid) && x.m.pid("aa").is_some_and(|p| p != pid));
        assert_eq!((x.right().as_deref(), x.ls("mods/aa")), (Some("aa"), vec![crate::VERSION.to_owned(), "current".into()]));
        std::fs::remove_dir(x.d.join("core.json")).unwrap();
        std::fs::rename(x.d.join("core.bak"), x.d.join("core.json")).unwrap();
        x.fetch(GOT);
        assert_eq!(x.install("aa").await, None);
        x.fresh("aa");
        assert_eq!(x.right(), None);
        x.fin().await;
    }

    // B11: `bb` требует `aa`. Мутации: без зависимостей → только `bb`; после отказа дальше →
    // `bb` скачан; установленную той же версии — снова → `aa` в третьем заходе — красный.
    #[tokio::test]
    async fn install_requires_first_b11() {
        let mut x = ix(|d| {
            for n in ["aa", "bb"] {
                tree(d, n, |_| {});
            }
            Vec::new()
        })
        .await;
        let refuse = |n: &str| format!("[ $n = {n} ] && exit 10\n{GOT}");
        x.fetch(&refuse("aa"));
        assert_eq!(x.install("bb").await, None);
        assert_eq!((x.fetched(), x.code("aa"), x.has("mods/bb")), (vec!["aa".to_owned()], Some(Code::DownloadFailed), false));
        x.fetch(&refuse("bb"));
        assert_eq!(x.install("bb").await.map(|e| e.code), Some(Code::DownloadFailed));
        assert_eq!((x.fetched()[1..].to_vec(), x.code("aa")), (vec!["aa".to_owned(), "bb".into()], None));
        x.fresh("aa");
        x.fetch(GOT);
        assert_eq!(x.install("bb").await, None);
        assert_eq!(x.fetched()[3..], ["bb"]);
        x.fresh("bb");
        x.fin().await;
    }

    // Review Focus 3, П7. Мутации: `shutdown` не прерывает помощника → висит; прерван, но жив →
    // `alive`; прерванное остановкой — отказ → красный.
    #[tokio::test]
    async fn install_shutdown_kills_fetch() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            own(d, "aa", RUN)
        })
        .await;
        let old = x.running_holder("aa").await;
        x.fetch("mkdir \"$dir\"; sleep 1000 & echo $$ $! > \"$D/at\"; wait");
        x.inst.install("aa").await.unwrap();
        let pids: Vec<i32> = x.line("at").await.split(' ').map(|p| p.parse().unwrap()).collect();
        x.inst.clone().shutdown().await;
        assert!(!alive(pids[0]));
        wait_dead(pids[1]).await;
        assert_eq!((x.m.pid("aa"), alive(old)), (Some(old), true));
        assert_eq!((x.link("aa").as_deref(), x.ls("mods/aa")), (Some(crate::VERSION), vec![crate::VERSION.to_owned(), "current".into()]));
        assert_eq!((x.code("aa"), x.errors()), (None, Vec::new()));
        assert_eq!(x.inst.install("aa").await, Err(Refused::Closed));
        x.m.shutdown().await;
    }

    // Граница одна и без повтора. Мутация: без `timeout` → висит.
    #[tokio::test(start_paused = true)]
    async fn install_fetch_bound() {
        let h = hold();
        let mut x = ix(|_| Vec::new()).await;
        x.fetch("echo $$ > \"$D/at\"; exec sleep 100000");
        x.inst.install("aa").await.unwrap();
        let pid = x.line("at").await.parse().unwrap();
        tokio::time::advance(FETCH_BOUND).await;
        let e = x.done("aa").await.unwrap();
        assert!(e.code == Code::DownloadFailed && e.message.contains("20 мин"), "{e:?}");
        assert_eq!((alive(pid), x.reqs().len(), x.ls("mods/aa").len()), (false, 1, 0));
        drop(h);
        x.fin().await;
    }

    // П7: ядро умерло — помощник получает SIGKILL; группа у него своя. Мутации: без
    // `PR_SET_PDEATHSIG` → 0; без `process_group` → чужая группа — красный.
    #[tokio::test]
    async fn fetch_dies_with_core_p7() {
        let mut x = ix(|_| Vec::new()).await;
        x.fetch(&format!(
            r#"exec perl -e 'my $s = pack("i", 0); syscall({}, {}, $s); print STDERR unpack("i", $s), " ", getpgrp(0) == $$ ? "своя" : "чужая"; exit 1'"#,
            libc::SYS_prctl,
            libc::PR_GET_PDEATHSIG
        ));
        assert_eq!(x.install("aa").await.unwrap().message, "9 своя");
        x.fin().await;
    }

    // `ENOSPC` у самого ядра — тоже `no_space` (B9). Мутации: всё — `internal`; текст
    // системы → красный.
    #[tokio::test]
    async fn install_enospc_is_no_space_b9() {
        let e = files(|| Err::<(), _>(io::Error::from_raw_os_error(libc::ENOSPC))).await.unwrap_err();
        assert_eq!((e.code, e.message.as_str()), (Code::NoSpace, "закончилось место"));
        let e = files(|| Err::<(), _>(io::Error::from_raw_os_error(libc::EACCES))).await.unwrap_err();
        assert_eq!((e.code, e.message), (Code::Internal, io::Error::from_raw_os_error(libc::EACCES).to_string()));
    }

    // Мутации: модуль без архива под это ядро → 202; занятость не проверяется → 202; `mods`
    // создаётся до проверок — красный.
    #[tokio::test]
    async fn install_route_statuses() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            Vec::new()
        })
        .await;
        for n in ["zz", "cc", "..%2fx", "%2e%2e", "AA"] {
            let (s, v) = x.call("POST", &format!("/api/modules/{n}/install"), "").await;
            assert_eq!((s, &v["code"]), (404, &json!("not_found")), "{n}");
        }
        assert!(!x.has("mods") && x.inst.view().operation.is_none());
        x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{GOT}"));
        assert_eq!(x.call("POST", "/api/modules/aa/install", "").await, (202, Value::Null));
        x.line("at").await;
        for n in ["aa", "bb"] {
            let (s, v) = x.call("POST", &format!("/api/modules/{n}/install"), "").await;
            assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
        }
        let (_, v) = x.call("GET", "/api/modules/catalog", "").await;
        assert_eq!(v["operation"], json!({"id": x.inst.view().id, "name": "aa", "kind": "install", "cancellable": false, "steps": []}));
        assert!(!v.to_string().contains("SECRET"));
        x.gate();
        assert_eq!(x.done("aa").await, None);
        x.fresh("aa");
        assert!(crate::log::take_lines().iter().all(|l| !l.contains("SECRET")));
        x.fin().await;
    }

    // П12: и сам модуль из `--module`, и он же — чужой зависимостью. Мутации: без отказа → 202;
    // зависимость из флага ставится → запрос `aa` — красный.
    #[cfg(feature = "dev")]
    #[tokio::test]
    async fn install_flag_module_409() {
        let mut x = ix(|d| {
            for n in ["aa", "bb"] {
                tree(d, n, |_| {});
            }
            vec![Found::Ok(Installed { source: Source::Flag, ..put(d, "aa", "exit 0", |m| m.version = "0.1".into()) })]
        })
        .await;
        let (s, v) = x.call("POST", "/api/modules/aa/install", "").await;
        assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
        assert!(!x.row("aa").await.unwrap()["actions"].as_array().unwrap().contains(&json!("install")));
        // Файлы не наши: места они не занимают.
        assert_eq!(x.catalog().await["installed"], json!({}));
        assert_eq!(x.install("bb").await, None);
        assert_eq!(x.fetched(), ["bb"]);
        x.fin().await;
    }

    // B18. Мутации: `spawn` без заявки → висит; прежний каталог не удаляется → `0.9` на месте,
    // красный.
    #[tokio::test]
    async fn update_on_start_installs_own_version_b18() {
        let mut x = ux(&[("aa", &[])], |d| vec![stale(d, "aa")]).await;
        assert_eq!(x.done("aa").await, None);
        assert_eq!(x.fetched(), ["aa"]);
        x.fresh("aa");
        assert_eq!(x.row("aa").await.unwrap()["version"], crate::VERSION);
        x.fin().await;
    }

    // Q2: на событие — одна попытка, без события — ни одной. Мутации: повтор по таймеру; `wan_ups`
    // или ручка ни к чему не ведут → висит, красный.
    #[tokio::test(start_paused = true)]
    async fn update_one_attempt_per_event_q2() {
        let mut h = hold();
        let mut x = ux(&[("aa", &[])], |d| vec![stale(d, "aa")]).await;
        x.fetch(&refuse("aa"));
        for n in 1..=3 {
            match n {
                1 => {}
                2 => x.wan_up(),
                _ => assert_eq!(x.call("POST", "/api/modules/update", "").await, (202, Value::Null)),
            }
            assert_eq!(x.done("aa").await.map(|e| e.code), Some(Code::DownloadFailed));
            h = x.quiet(h).await;
            assert_eq!(x.reqs().len(), n);
            x.old("aa");
        }
        x.fin().await;
    }

    // П15: сколько бы поводов ни пришло во время операции — чужой или самого прохода, — следом
    // один проход. Мутации: заявка при занятом теряется → висит; каждый повод — свой проход →
    // `quiet` красный.
    #[tokio::test(start_paused = true)]
    async fn update_remembered_while_busy_p15() {
        let mut h = hold();
        let mut x = ux(&[("aa", &[]), ("bb", &[])], |d| {
            tree(d, "bb", |_| {});
            vec![stale(d, "aa")]
        })
        .await;
        x.fetch(&format!("echo $n > \"$D/at\"; read g < \"$D/gate\"\n{}", refuse("aa")));
        // Проход старта; за ним — чужая установка; за ней — проход.
        for n in ["aa", "bb", "aa"] {
            assert_eq!(x.line("at").await, n);
            assert_eq!(x.inst.install("bb").await, Err(Refused::Busy));
            if n == "bb" {
                x.wan_up();
                x.wan_up();
                x.inst.update();
            }
            x.gate();
            x.finished().await;
            if n == "aa" {
                h = x.quiet(h).await;
            }
            if x.reqs().len() == 1 {
                x.inst.install("bb").await.unwrap();
            }
        }
        assert_eq!(x.fetched(), ["aa", "bb", "aa"]);
        // Поводы посреди самого прохода.
        x.inst.update();
        x.line("at").await;
        x.wan_up();
        x.wan_up();
        x.inst.update();
        x.gate();
        x.finished().await;
        assert_eq!(x.line("at").await, "aa");
        x.gate();
        x.done("aa").await;
        x.quiet(h).await;
        assert_eq!(x.reqs().len(), 5);
        x.fin().await;
    }

    // B5: операцию пользователя приняли, пока проход читал диск: она первая, заявка остаётся.
    // Мутации: занятость не смотреть → первым идёт проход; заявку не вернуть → висит — красный.
    #[test]
    fn update_yields_to_accepted_operation_b5() {
        // Один поток на файловые шаги: пока он занят, проход стоит на чтении диска.
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        rt.block_on(async {
            let mut x = ux(&[("aa", &[]), ("bb", &[])], |d| vec![stale(d, "aa"), stale(d, "bb")]).await;
            let h = hold();
            for _ in 0..100 {
                tokio::task::yield_now().await;
            }
            x.inst.uninstall("aa", Settings::Keep, true).await.unwrap();
            drop(h);
            x.finished().await;
            assert_eq!((x.has("mods/aa"), x.link("bb").as_deref()), (false, Some("0.9")));
            x.done("bb").await;
            assert_eq!(x.fetched(), ["bb"]);
            x.fresh("bb");
            x.fin().await;
        });
    }

    // Заявка во время удаления: удалённый не возвращается. Мутация: обновлять всё из каталога →
    // `aa` скачан, красный.
    #[tokio::test]
    async fn update_during_uninstall_skips_removed() {
        let hook = with_hook("exit 0", "echo hook > \"$D/at\"; read x < \"$D/gate\"");
        let mut x = ux(&[("aa", &[]), ("bb", &[])], |d| {
            tree(d, "aa", |_| {});
            vec![Found::Ok(put_at(d, "aa", "0.9", &hook, |m| m.version = "0.9".into())), stale(d, "bb")]
        })
        .await;
        x.fetch("exit 10");
        x.done("aa").await;
        x.fetch(GOT);
        x.inst.uninstall("aa", Settings::Keep, false).await.unwrap();
        x.line("at").await;
        x.inst.update();
        x.gate();
        x.finished().await;
        x.done("bb").await;
        assert_eq!((x.fetched(), x.has("mods/aa")), (vec!["aa".to_owned(), "bb".into(), "bb".into()], false));
        x.fresh("bb");
        x.fin().await;
    }

    // Противоречие 11. Мутации: стирать ошибки началом любой операции; остановиться на первом
    // отказе → одно имя; журнал без `escape` — красный.
    #[tokio::test]
    async fn update_errors_kept_per_module() {
        let mut x = ux(&[("aa", &[]), ("cc", &[])], |d| vec![stale(d, "aa"), stale(d, "cc")]).await;
        x.fetch("printf 'h: сеть %s\\033\\n' $n >&2; exit 10");
        x.done("aa").await;
        let v = x.inst.view();
        let got: Vec<_> = v.errors.iter().map(|(n, f)| (n.as_str(), f.error.code, f.error.message.as_str())).collect();
        assert_eq!(got, [("aa", Code::DownloadFailed, "h: сеть aa\u{1b}"), ("cc", Code::DownloadFailed, "h: сеть cc\u{1b}")]);
        assert_eq!(x.kinds().await, json!({"aa": "install", "cc": "install"}));
        let want = ["aa", "cc"].map(|n| format!("E модуль {n}: обновление: h: сеть {n}\\u{{1b}}"));
        assert_eq!(x.errors(), want);
        for n in ["aa", "cc"] {
            x.old(n);
        }
        x.fin().await;
    }

    // B11: `aa` требует `bb`, `ee` — `aa`; `dd` нужен `bb`, но ещё не установлен. Мутации: порядок
    // имён → `aa` раньше `bb`; отказ держит только прямых зависимых → `ee` скачан; отказ
    // останавливает проход → `cc` прежний; недостающее не ставить → без `dd` — красный.
    #[tokio::test]
    async fn update_dependency_order_and_isolation() {
        let mut x = ux(&[("aa", &["bb"]), ("bb", &["dd"]), ("cc", &[]), ("dd", &[]), ("ee", &["aa"])], |d| {
            tree(d, "dd", |_| {});
            ["aa", "bb", "cc", "ee"].map(|n| stale(d, n)).into()
        })
        .await;
        x.fetch(&refuse("bb"));
        assert_eq!(x.done("bb").await.map(|e| e.code), Some(Code::DownloadFailed));
        assert_eq!(x.fetched(), ["dd", "bb", "cc"]);
        assert_eq!(x.inst.view().errors.len(), 1);
        x.fresh("cc");
        x.fresh("dd");
        for n in ["aa", "bb", "ee"] {
            x.old(n);
        }
        x.fetch(GOT);
        x.inst.update();
        assert_eq!(x.done("bb").await, None);
        assert_eq!(x.fetched()[3..], ["bb", "aa", "ee"]);
        x.fresh("ee");
        x.fin().await;
    }

    // Q9. Мутации: без среза → в `0.9` всё; срез и когда места нет и с ним → `run.sh` нет — красный.
    #[tokio::test]
    async fn update_strips_old_dir_when_short_q9() {
        let mut x = ux(&[("aa", &[])], |d| vec![stale(d, "aa")]).await;
        let need = 16 + disk::SPACE_RESERVE;
        let short = need - disk::freed(&x.d.join("mods/aa/0.9"), false) - 1;
        let at = x.d.join("space");
        let have = |n: u64| std::fs::write(&at, n.to_string()).unwrap();
        have(short);
        let e = x.done("aa").await.unwrap();
        assert_eq!((e.code, e.details), (Code::NoSpace, Some(json!({"need": need, "have": short}))));
        assert_eq!(x.reqs().len(), 0);
        x.old("aa");
        have(short + 1);
        x.fetch("ls -A \"$D/mods/aa/0.9\" >> \"$D/log\"; exit 10");
        x.inst.update();
        assert_eq!(x.done("aa").await.map(|e| e.code), Some(Code::DownloadFailed));
        assert_eq!(x.log(), ["manifest.json"]);
        x.until("aa", ModuleState::Outdated).await;
        assert_eq!(x.row("aa").await.unwrap()["state"], "outdated");
        // От прежней версии один манифест — обновляется и так.
        have(need);
        x.fetch(GOT);
        x.inst.update();
        assert_eq!(x.done("aa").await, None);
        x.fresh("aa");
        x.fin().await;
    }

    // B19. Мутации: `forget` при каждой установке → права нет; удалять файл данных → красный.
    #[tokio::test]
    async fn update_keeps_right_and_data_b19() {
        let mut x = ux(&[("aa", &[])], |d| vec![stale(d, "aa")]).await;
        x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{GOT}"));
        x.line("at").await;
        std::fs::write(x.d.join("data/aa.json"), "настройки").unwrap();
        x.w.store.update(|c| {
            c.exclusive.insert("routing".into(), name("aa"));
            Ok::<(), ()>(())
        }).await.unwrap();
        x.gate();
        assert_eq!(x.done("aa").await, None);
        x.fresh("aa");
        assert_eq!(x.right().as_deref(), Some("aa"));
        assert_eq!(std::fs::read_to_string(x.d.join("data/aa.json")).unwrap(), "настройки");
        x.fin().await;
    }

    // B20: вне каталога, без архива под это ядро и из `--module` — не тронуты и без ошибки. Мутации:
    // пробовать и их → ошибка под их именем; `--module` — как обычный → `ff` скачан — красный.
    #[tokio::test]
    async fn update_skips_absent_and_flag_b20() {
        let old = |d: &Path, n: &str| put_at(d, n, "0.9", "exit 0", |m| m.version = "0.9".into());
        let other = if disk::ARCH == "mipsel" { "mips" } else { "mipsel" };
        let cat = catalog_of(&[("bb", disk::ARCH, &[]), ("cc", other, &[]), ("ff", disk::ARCH, &[])]);
        let mut x = ix_of(cat, spawn, |d| {
            tree(d, "ff", |_| {});
            let v = vec![Found::Ok(old(d, "aa")), stale(d, "bb"), Found::Ok(old(d, "cc"))];
            #[cfg(feature = "dev")]
            let v = v.into_iter().chain([Found::Ok(Installed { source: Source::Flag, ..old(d, "ff") })]).collect();
            v
        })
        .await;
        x.done("bb").await;
        assert_eq!((x.fetched(), x.inst.view().errors.len()), (vec!["bb".to_owned()], 0));
        x.fresh("bb");
        x.old("aa");
        x.old("cc");
        assert_eq!(x.has("mods/ff/0.9/run.sh"), cfg!(feature = "dev"));
        x.fin().await;
    }

    // Манифест прежней версии новое ядро может не разобрать, а цель `current` может пропасть:
    // версию называет ссылка. Повреждённый модуль версии ядра чинит пользователь — и если он нужен
    // обновляемому. Мутации: только разобранные → `aa` прежний; любой повреждённый → `bb` скачан —
    // красный.
    #[tokio::test]
    async fn update_takes_version_from_link_when_manifest_unread() {
        let mut x = ux(&[("aa", &["bb"]), ("bb", &[]), ("cc", &[])], |d| {
            let break_at = |n: &str, v: &str| {
                tree(d, n, |_| {});
                put_at(d, n, v, "exit 0", |_| {});
                std::fs::write(d.join("mods").join(n).join(v).join("manifest.json"), r#"{"novel":1}"#).unwrap();
            };
            break_at("aa", "0.9");
            break_at("bb", crate::VERSION);
            tree(d, "cc", |_| {});
            std::fs::create_dir_all(d.join("mods/cc")).unwrap();
            std::os::unix::fs::symlink("2.0", d.join("mods/cc/current")).unwrap();
            let v = disk::find(&d.join("mods")).unwrap();
            assert!(v.len() == 3 && v.iter().all(|f| matches!(f, Found::Broken(_))));
            v
        })
        .await;
        x.done("aa").await;
        assert_eq!((x.fetched(), x.inst.view().errors.len()), (vec!["aa".to_owned(), "cc".into()], 0));
        x.fresh("aa");
        x.fresh("cc");
        assert_eq!(x.m.state("bb"), Some(ModuleState::Failed));
        x.fin().await;
    }

    // Не наша раскладка: `<имя>` — ссылка (`aa`), `current` — настоящий каталог (`bb`). Отказ под
    // своим именем, файлы целы, `cc` обновлён. Мутации: без `check_layout`; `current`-не-ссылку
    // пропускать молча → красный.
    #[tokio::test]
    async fn update_refuses_unfit_layout() {
        let mut x = ux(&[("aa", &[]), ("bb", &[]), ("cc", &[])], |d| {
            tree(d, "bb", |_| {});
            std::fs::create_dir_all(d.join("mods/bb/current")).unwrap();
            std::fs::write(d.join("mods/bb/current/keep"), "k").unwrap();
            let mut v = disk::find(&d.join("mods")).unwrap();
            v.extend([stale(d, "aa"), stale(d, "cc")]);
            v
        })
        .await;
        away(&x);
        x.done("cc").await;
        let v = x.inst.view().errors;
        let why = |n: &str| v.get(&name(n)).map(|f| (f.error.code, f.error.message.split(" — ").nth(1).unwrap_or_default()));
        assert_eq!(why("aa"), Some((Code::Internal, "не каталог")));
        assert_eq!(why("bb"), Some((Code::Internal, "каталог, а не ссылка: ядро его не удаляет")));
        assert_eq!((x.fetched(), v.len()), (vec!["cc".to_owned()], 2));
        assert_eq!((x.ls("mods/out"), x.ls("mods/bb"), x.has("mods/bb/current/keep")), (vec![".keep".into(), "0.9".into(), "current".into()], vec!["current".to_owned()], true));
        x.fresh("cc");
        x.fin().await;
    }

    // Остановка ядра посреди скачивания: помощник снят, следующий модуль не начат, ни ошибки, ни
    // строки `E`. Мутация: `Closed` — обычный отказ → ошибка под `aa`, красный.
    #[tokio::test]
    async fn update_shutdown_ends_pass() {
        let mut x = ux(&[("aa", &[]), ("cc", &[])], |d| vec![stale(d, "aa"), stale(d, "cc")]).await;
        x.fetch("echo $$ > \"$D/at\"; exec sleep 1000");
        let pid = x.line("at").await.parse().unwrap();
        x.wan_up();
        x.inst.clone().shutdown().await;
        assert_eq!((alive(pid), x.begun(), x.reqs().len()), (false, 1, 1));
        let v = x.inst.view();
        assert_eq!((v.operation, v.errors.len(), x.errors().len()), (None, 0, 0));
        x.old("aa");
        x.old("cc");
        x.fin().await;
    }

    // Остановка застала конец установки: она доведена, следующий модуль не начат. Мутация: без
    // проверки перед следующим → начато два, красный.
    #[tokio::test]
    async fn update_shutdown_between_modules() {
        let mut x = ux(&[("aa", &[]), ("cc", &[])], |d| vec![stale(d, "aa"), stale(d, "cc")]).await;
        let _panel = x.w.bus.subscribe(SubKind::Panel);
        // Скачано и проверено, а занять модуль владелец ещё не дал.
        let owner = x.m.hold("aa");
        let mut begun = 0;
        loop {
            match &*x.tap.recv().await.unwrap() {
                Event::Stream { data, .. } if data["step"] == "start" => break,
                e => begun += usize::from(*e == changed("install")),
            }
        }
        let i = x.inst.clone().shutdown();
        drop(owner);
        i.await;
        assert_eq!((begun + x.begun(), x.inst.view().errors.len()), (1, 0));
        x.fresh("aa");
        x.old("cc");
        x.fin().await;
    }

    // `Closed` от самого модуля. Мутация: продолжать после него → начат `cc`, висит.
    #[tokio::test]
    async fn update_claim_closed_ends_pass() {
        let mut x = ux(&[("aa", &[]), ("cc", &[])], |d| vec![stale(d, "aa"), stale(d, "cc")]).await;
        x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{GOT}"));
        x.line("at").await;
        x.m.clone().shutdown().await;
        x.gate();
        x.done("aa").await;
        assert_eq!((x.fetched(), x.inst.view().errors.len(), x.errors().len()), (vec!["aa".to_owned()], 0, 0));
        x.old("aa");
        x.fin().await;
    }

    /// Установщик с каталогом выпуска для набора: `bb` нужен `aa`, `ee` — `bb`, `gg` — `cc`; у `hh` нет
    /// архива под это ядро, и он нужен `ii`. Архивы `aa`…`gg` готовы.
    async fn set(mods: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
        let other = if disk::ARCH == "mipsel" { "mips" } else { "mipsel" };
        let a = disk::ARCH;
        let c = catalog_of(&[("aa", a, &[]), ("bb", a, &["aa"]), ("cc", a, &[]), ("dd", a, &[]), ("ee", a, &["bb"]), ("gg", a, &["cc"]), ("hh", other, &[]), ("ii", a, &["hh"])]);
        let x = ix_of(c, launch, mods).await;
        for n in ["aa", "bb", "cc", "dd", "ee", "gg"] {
            tree(&x.d, n, |_| {});
        }
        x
    }

    /// Установленный модуль, который пишет в журнал, что его снимают; `req` — кто ему нужен.
    fn logged(d: &Path, n: &str, req: &[&str]) -> Found {
        Found::Ok(put(d, n, &with_hook("exit 0", &format!("echo 'снят {n}' >> \"$D/log\"")), |m| m.requires.modules = req.iter().map(|n| name(n)).collect()))
    }

    /// Помощник пишет в журнал, кого ставят, ждёт `gate` на модуле `n` и отказывает модулю `bad`.
    fn traced(n: &str, bad: &str) -> String {
        format!("echo \"ставится $n\" >> \"$D/log\"\n[ $n = {n} ] && {{ echo $n > \"$D/at\"; read g < \"$D/gate\"; }}\n{}", refuse(bad))
    }

    impl Ix {
        /// `POST /api/modules/apply`; `gone` — имя и что с настройками.
        async fn apply(&self, put: &[&str], gone: &[(&str, &str)]) -> (u16, Value) {
            let gone: Vec<_> = gone.iter().map(|(n, s)| json!({"name": n, "settings": s})).collect();
            self.call("POST", "/api/modules/apply", &json!({"install": put, "uninstall": gone}).to_string()).await
        }

        /// Набор принят и дошёл до конца.
        async fn applied(&mut self, put: &[&str], gone: &[(&str, &str)]) {
            assert_eq!(self.apply(put, gone).await.0, 202);
            self.finished().await;
            let v = self.inst.view();
            assert!(v.operation.is_none() && v.steps.is_empty());
        }

        /// Набор принят; возврат — его номер.
        async fn started(&self, put: &[&str], gone: &[(&str, &str)]) -> u64 {
            let (s, v) = self.apply(put, gone).await;
            assert_eq!(s, 202, "{v}");
            v["id"].as_u64().unwrap()
        }

        /// `DELETE /api/modules/operation/{id}`.
        async fn abort(&self, id: u64) -> (u16, Value) {
            self.call("DELETE", &format!("/api/modules/operation/{id}"), "").await
        }

        /// Шаги набора: имя, вид, состояние.
        async fn steps(&self) -> Vec<String> {
            let c = self.catalog().await;
            let s = |v: &Value| v.as_str().unwrap().to_owned();
            c["operation"]["steps"].as_array().unwrap().iter().map(|v| format!("{}/{}/{}", s(&v["name"]), s(&v["kind"]), s(&v["state"]))).collect()
        }
    }

    // П3, B11: место освобождается раньше, чем занимается, недостающее ставится само. Мутации: установки
    // первыми; без зависимостей; о принятом наборе панели не сказано → висит — красный.
    #[tokio::test]
    async fn apply_removes_then_installs_in_order() {
        let mut x = set(|d| vec![logged(d, "cc", &[])]).await;
        x.fetch(&format!("[ -L \"$D/mods/cc/current\" ] && c=есть || c=нет\necho \"$n: cc $c\" >> \"$D/log\"\n{GOT}"));
        assert_eq!(x.apply(&["bb"], &[("cc", "keep")]).await.0, 202);
        while *x.tap.recv().await.unwrap() != changed("apply") {}
        x.finished().await;
        assert_eq!(x.log(), ["снят cc", "aa: cc нет", "bb: cc нет"]);
        assert!(!x.has("mods/cc") && x.inst.view().errors.is_empty());
        x.fresh("aa");
        x.fresh("bb");
        x.fin().await;
    }

    // П4: отказ — раньше любого действия, и прежние отказы целы. Мутация на строку: снять проверку → её
    // строка красная.
    #[tokio::test]
    async fn apply_refusals_change_nothing() {
        let mut x = set(|d| vec![logged(d, "aa", &[]), logged(d, "bb", &["aa"]), logged(d, "cc", &[])]).await;
        x.fetch(&refuse("dd"));
        assert!(x.install("dd").await.is_some());
        let before = x.reqs().len();
        x.fetch(GOT);
        type Case<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)], u16, &'a str, Value);
        let cases: [Case; 13] = [
            (&[], &[], 400, "invalid_body", Value::Null),
            (&["dd", "dd"], &[], 400, "invalid_body", Value::Null),
            (&[], &[("cc", "keep"), ("cc", "delete")], 400, "invalid_body", Value::Null),
            (&["cc"], &[("cc", "keep")], 400, "invalid_body", Value::Null),
            (&["dd", "zz"], &[], 404, "not_found", json!({"name": "zz"})),
            (&["../x"], &[], 404, "not_found", json!({"name": "../x"})),
            (&["hh"], &[], 404, "not_found", json!({"name": "hh"})),
            (&["dd", "ii"], &[], 404, "not_found", json!({"name": "hh"})),
            (&["dd"], &[("cc", "keep"), ("ee", "keep")], 404, "not_found", json!({"name": "ee"})),
            (&["dd", "cc"], &[], 409, "conflict", json!({"name": "cc"})),
            (&["dd"], &[("aa", "keep")], 409, "conflict", json!({"dependents": ["bb"]})),
            (&["dd", "gg"], &[("cc", "keep")], 409, "conflict", json!({"name": "cc"})),
            // По цепочке `ee` → `bb` → `aa` установке мешает снятие `bb`: `aa` нужен только ему.
            (&["ee"], &[("aa", "keep"), ("bb", "keep")], 409, "conflict", json!({"name": "bb"})),
        ];
        for (put, gone, status, code, details) in cases {
            let (s, v) = x.apply(put, gone).await;
            assert_eq!((s, &v["code"], &v["details"]), (status, &json!(code), &details), "{put:?} {gone:?}: {v}");
        }
        for b in [r#"{"install":["dd"]}"#, r#"{"uninstall":[]}"#, r#"{"install":["dd"],"uninstall":[],"force":true}"#,
            r#"{"install":[],"uninstall":[{"name":"cc"}]}"#, r#"{"install":[],"uninstall":[{"name":"cc","settings":"keep","force":true}]}"#] {
            let (s, v) = x.call("POST", "/api/modules/apply", b).await;
            assert_eq!((s, &v["code"]), (400, &json!("invalid_body")), "{b}: {v}");
        }
        let need = 16 + disk::SPACE_RESERVE;
        std::fs::write(x.d.join("space"), (need - 1).to_string()).unwrap();
        let (s, v) = x.apply(&["dd"], &[]).await;
        assert_eq!((s, &v["code"], &v["details"]), (409, &json!("no_space"), &json!({"need": need, "have": need - 1})), "{v}");
        std::fs::remove_file(x.d.join("space")).unwrap();
        let v = x.inst.view();
        assert!(v.operation.is_none() && v.steps.is_empty() && v.errors.contains_key(&name("dd")));
        assert_eq!((x.reqs().len(), x.log()), (before, vec![]));
        // Идёт другая операция.
        x.fetch(&traced("dd", "-"));
        x.inst.install("dd").await.unwrap();
        x.line("at").await;
        let (s, v) = x.apply(&[], &[("cc", "keep")]).await;
        assert_eq!((s, &v["code"], &v["details"]), (409, &json!("conflict"), &Value::Null), "{v}");
        x.gate();
        assert_eq!(x.done("dd").await, None);
        assert_eq!(x.log(), ["ставится dd"]);
        x.fin().await;
    }

    // B5: автообновление — такая же операция. Мутация: занятость не смотреть → 202, красный.
    #[tokio::test]
    async fn apply_during_update_409() {
        let mut x = ux(&[("aa", &[]), ("dd", &[])], |d| vec![stale(d, "aa")]).await;
        x.fetch(&traced("aa", "-"));
        x.line("at").await;
        let (s, v) = x.apply(&["dd"], &[]).await;
        assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
        x.gate();
        assert_eq!(x.done("aa").await, None);
        assert_eq!(x.fetched(), ["aa"]);
        x.fin().await;
    }

    // Пока читался диск, реестр сменился: решает нынешний. Мутация: принять проверенное раньше → `Ok`, красный.
    #[test]
    fn apply_checks_registry_at_acceptance() {
        // Один поток на файловые шаги: пока он занят, проверка места стоит.
        let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
        rt.block_on(async {
            let x = set(|_| Vec::new()).await;
            let h = hold();
            let (inst, put_dd) = (x.inst.clone(), ["dd".to_owned()]);
            let mut a = std::pin::pin!(inst.apply(&put_dd, &[]));
            assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(a.as_mut().poll(cx).is_pending())).await);
            x.m.adopt(Found::Ok(put(&x.d, "dd", "exit 0", |_| {}))).unwrap();
            drop(h);
            assert_eq!(a.await, Err(Refused::Installed(name("dd"))));
            assert!(x.inst.view().operation.is_none());
            x.fin().await;
        });
    }

    // П12. Мутация: без отказа → 202, красный.
    #[cfg(feature = "dev")]
    #[tokio::test]
    async fn apply_flag_module_409() {
        let x = set(|d| vec![Found::Ok(Installed { source: Source::Flag, ..put(d, "aa", "exit 0", |_| {}) })]).await;
        for (s, v) in [x.apply(&["aa"], &[]).await, x.apply(&["dd"], &[("aa", "keep")]).await] {
            assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
        }
        assert!(x.has("mods/aa/current/run.sh") && x.inst.view().operation.is_none());
        x.fin().await;
    }

    // П3. Мутация: порядок запроса → `aa` первым, красный.
    #[tokio::test]
    async fn apply_removes_dependent_before_needed() {
        let mut x = set(|d| vec![logged(d, "aa", &[]), logged(d, "bb", &["aa"])]).await;
        x.applied(&[], &[("aa", "keep"), ("bb", "keep")]).await;
        assert_eq!((x.log(), x.inst.view().errors.len()), (vec!["снят bb".to_owned(), "снят aa".into()], 0));
        assert!(!x.has("mods/aa") && !x.has("mods/bb"));
        x.fin().await;
    }

    // Q6 посреди набора: зависящий не снялся — нужный ему остаётся. Мутация: снимать дальше → `aa` удалён,
    // красный.
    #[tokio::test]
    async fn apply_keeps_what_unremoved_needs() {
        let mut x = set(|d| {
            let stuck = put(d, "bb", &with_hook("exit 0", "exit 1"), |m| m.requires.modules = vec![name("aa")]);
            vec![logged(d, "aa", &[]), Found::Ok(stuck), logged(d, "cc", &[])]
        })
        .await;
        x.applied(&[], &[("aa", "keep"), ("bb", "keep"), ("cc", "keep")]).await;
        let e = x.inst.view().errors;
        assert_eq!(e.iter().map(|(n, f)| (n.as_str(), f.error.code)).collect::<Vec<_>>(), [("aa", Code::Conflict), ("bb", Code::HookFailed)]);
        assert_eq!(x.kinds().await, json!({"aa": "uninstall", "bb": "uninstall"}));
        assert_eq!(e[&name("aa")].error.details, Some(json!({"dependents": ["bb"]})));
        assert_eq!((x.log(), x.has("mods/aa/current"), x.has("mods/bb/current")), (vec!["снят cc".to_owned()], true, true));
        x.fin().await;
    }

    // П4, П8. Мутации: каждый сам по себе → 202 без места; снимаемое не считается → 409 со снятием; сумма
    // архивов вместо большего; без правила ubifs → красный.
    #[tokio::test]
    async fn apply_space_counts_sum_and_freed() {
        // Место освобождается, когда `cc` снят.
        let mut x = set(|d| vec![asleep(d, "cc", "mv \"$D/space.after\" \"$D/space\"")]).await;
        let set = |f: &str, n: u64| std::fs::write(x.d.join(f), n.to_string()).unwrap();
        let (need, freed) = (7 + 9 + 9 + disk::SPACE_RESERVE, bytes(x.d.join("mods/cc/0.9")));
        let refused = |need: u64, have: u64| (409, json!("no_space"), json!({"need": need, "have": have}));
        let short = |(s, v): (u16, Value)| (s, v["code"].clone(), v["details"].clone());
        // Каждому по отдельности хватило бы.
        assert!(need > 16 + disk::SPACE_RESERVE);
        set("space", need - 1);
        assert_eq!(short(x.apply(&["aa", "dd"], &[]).await), refused(need, need - 1));
        set("space", need - freed - 1);
        assert_eq!(short(x.apply(&["aa", "dd"], &[("cc", "keep")]).await), refused(need, need - 1));
        File::create(x.d.join("ubifs")).unwrap();
        assert_eq!(short(x.apply(&["aa", "dd"], &[("cc", "keep")]).await), refused(7 + 4 + 4 + disk::SPACE_RESERVE, need - freed - 1 + freed / 2));
        std::fs::remove_file(x.d.join("ubifs")).unwrap();
        assert!(x.reqs().is_empty() && x.has("mods/cc/current"));
        set("space", need - freed);
        set("space.after", need);
        x.applied(&["aa", "dd"], &[("cc", "keep")]).await;
        assert!(x.inst.view().errors.is_empty() && !x.has("mods/cc"));
        x.fresh("aa");
        x.fresh("dd");
        x.fin().await;
    }

    // Нужный прежней версии ставится заново: место его файлов, кроме манифеста, освободит замена, как у
    // одиночной установки. Мутации: не считать его; считать и манифест; без правила ubifs → красный.
    #[tokio::test]
    async fn apply_space_counts_replaced() {
        let mut x = set(|d| vec![stale(d, "aa")]).await;
        let set = |n: u64| std::fs::write(x.d.join("space"), n.to_string()).unwrap();
        let old = x.d.join("mods/aa/0.9");
        let freed = bytes(old.clone()) - std::fs::metadata(old.join("manifest.json")).unwrap().len();
        let need = 7 + 9 + 9 + disk::SPACE_RESERVE;
        let refused = |need: u64, have: u64| (409, json!({"need": need, "have": have}));
        let short = |(s, v): (u16, Value)| (s, v["details"].clone());
        assert!(freed > 1);
        set(need - freed - 1);
        assert_eq!(short(x.apply(&["bb"], &[]).await), refused(need, need - 1));
        File::create(x.d.join("ubifs")).unwrap();
        let need_ubifs = 7 + 4 + 4 + disk::SPACE_RESERVE;
        set(need_ubifs - freed / 2 - 1);
        assert_eq!(short(x.apply(&["bb"], &[]).await), refused(need_ubifs, need_ubifs - 1));
        std::fs::remove_file(x.d.join("ubifs")).unwrap();
        assert!(x.reqs().is_empty() && x.has("mods/aa/0.9/run.sh"));
        set(need - freed);
        x.fetch(&format!("printf {need} > \"$D/space\"\n{GOT}"));
        x.applied(&["bb"], &[]).await;
        assert!(x.inst.view().errors.is_empty());
        x.fresh("aa");
        x.fresh("bb");
        x.fin().await;
    }

    // Снять можно и на полном накопителе. Мутация: запас нужен и без установок → красный.
    #[tokio::test]
    async fn apply_space_not_summed() {
        let mut x = set(|d| vec![logged(d, "cc", &[])]).await;
        let set = |f: &str, n: u64| std::fs::write(x.d.join(f), n.to_string()).unwrap();
        set("space", 0);
        set("space.staged", disk::SPACE_RESERVE);
        x.applied(&[], &[("cc", "keep")]).await;
        assert!(!x.has("mods/cc") && x.inst.view().errors.is_empty());
        x.fin().await;
    }

    // Ждущий сторонний удалит установка, которой не хватит места (В2), поэтому его место — в счёт, и ровно
    // `pending.diskBytes`; мало и с ним — отказ до удалений. Мутации: не считать ждущего; считать его архив;
    // при ждущем не сверять; без правила ubifs; половина от суммы вместо суммы половин → красный.
    #[tokio::test]
    async fn apply_space_counts_pending() {
        let mut x = set(|d| vec![asleep(d, "cc", "echo снят >> \"$D/log\"; mv \"$D/space.after\" \"$D/space.staged\"")]).await;
        let d = x.d.join("");
        let set = |f: &str, n: u64| std::fs::write(d.join(f), n.to_string()).unwrap();
        let conf = x.d.join("data/cc.json");
        std::fs::create_dir_all(x.d.join("data")).unwrap();
        std::fs::write(&conf, "{}").unwrap();
        let (need, freed) = (7 + 9 + 9 + disk::SPACE_RESERVE, bytes(x.d.join("mods/cc/0.9")));
        x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
        assert_eq!(x.probe(URL).await, None);
        let kept = |x: &Ix| x.pending().is_some() && x.has("mods/.staging/tree/manifest.json") && conf.exists() && x.has("mods/cc/current") && x.log().is_empty() && x.reqs().len() == 1;
        assert!(kept(&x));
        let details = |(s, v): (u16, Value)| (s, v["code"].clone(), v["details"].clone());
        // Число ядра и то, что по каталогу сосчитает панель.
        async fn counted(x: &Ix) -> (u64, u64) {
            let v = x.catalog().await;
            let of = |n: &str| v["modules"].as_array().unwrap().iter().find(|m| m["name"] == n).unwrap()["diskBytes"].as_u64().unwrap();
            let at = |v: &Value| v.as_u64().unwrap();
            (7 + of("aa") + of("dd") + at(&v["reserveBytes"]), at(&v["freeBytes"]) + at(&v["installed"]["cc"]["diskBytes"]) + at(&v["pending"]["diskBytes"]))
        }
        for (ubifs, need, plus) in [(false, need, freed + 900), (true, 7 + 4 + 4 + disk::SPACE_RESERVE, freed / 2 + 450)] {
            if ubifs {
                File::create(x.d.join("ubifs")).unwrap();
            }
            set("space.staged", need - plus - 1);
            assert_eq!(counted(&x).await, (need, need - 1));
            assert_eq!(details(x.apply(&["aa", "dd"], &[("cc", "delete")]).await), (409, json!("no_space"), json!({"need": need, "have": need - 1})));
            assert!(kept(&x) && x.inst.view().operation.is_none());
        }
        std::fs::remove_file(x.d.join("ubifs")).unwrap();
        // Ровно хватает: `cc` снят, ждущий удалён первой же установкой.
        set("space.staged", need - freed - 900);
        set("space.after", need - 900);
        set("space", need);
        x.fetch(GOT);
        x.applied(&["aa", "dd"], &[("cc", "delete")]).await;
        assert_eq!((x.inst.view().errors.len(), x.pending(), conf.exists(), x.has("mods/cc")), (0, None, false, false));
        x.fresh("aa");
        x.fresh("dd");
        x.fin().await;
    }

    // П5. Мутации: остановка на первом отказе → `dd` нет; `bb` ставится без `aa`; `ee` смотрит только на
    // несостоявшееся скачивание → `ee` скачан; без `details` → красный.
    #[tokio::test]
    async fn apply_failure_keeps_going_and_marks_dependents() {
        let mut x = set(|_| Vec::new()).await;
        x.fetch(&traced("dd", "aa"));
        assert_eq!(x.apply(&["ee", "dd"], &[]).await.0, 202);
        x.line("at").await;
        assert_eq!(x.steps().await, ["aa/install/failed", "bb/install/skipped", "ee/install/skipped", "dd/install/running"]);
        x.gate();
        x.finished().await;
        assert_eq!(x.log(), ["ставится aa", "ставится dd"]);
        x.fresh("dd");
        let e = x.inst.view().errors;
        assert_eq!(e.keys().map(ModuleName::as_str).collect::<Vec<_>>(), ["aa", "bb", "ee"]);
        assert!(e.values().all(|f| f.error.code == Code::DownloadFailed));
        let bb = &e[&name("bb")].error;
        assert_eq!((bb.message.as_str(), &bb.details), ("нужный компонент aa не установлен: E сеть", &Some(json!({"dependency": "aa"}))));
        assert_eq!(e[&name("ee")].error.details, Some(json!({"dependency": "bb"})));
        assert!(!x.has("mods/bb") && !x.has("mods/ee"));
        x.fin().await;
    }

    // П5. Мутация: отказ удаления останавливает набор → `aa` нет, красный.
    #[tokio::test]
    async fn apply_hook_failure_recorded_rest_proceeds() {
        let mut x = set(|d| vec![Found::Ok(put(d, "cc", &with_hook("exit 0", "exit 1"), |_| {}))]).await;
        x.applied(&["aa"], &[("cc", "delete")]).await;
        assert_eq!((x.code("cc"), x.inst.view().errors.len(), x.has("mods/cc/current/run.sh")), (Some(Code::HookFailed), 1, true));
        x.fresh("aa");
        x.fin().await;
    }

    // `kind` — вид самого несделанного шага, а не набора и не того, из-за кого шаг не начат. Мутации: `kind` всегда
    // `install` или всегда `uninstall`; без `flatten` → красный.
    #[tokio::test]
    async fn error_kind_is_own_action() {
        let mut x = set(|d| vec![Found::Ok(put(d, "cc", &with_hook("exit 0", "exit 1"), |_| {}))]).await;
        x.fetch(&refuse("aa"));
        x.applied(&["bb"], &[("cc", "keep")]).await;
        assert_eq!(x.catalog().await["errors"], json!({
            "aa": {"kind": "install", "code": "download_failed", "message": "E сеть"},
            "bb": {"kind": "install", "code": "download_failed", "message": "нужный компонент aa не установлен: E сеть", "details": {"dependency": "aa"}},
            "cc": {"kind": "uninstall", "force": true, "settings": "keep", "code": "hook_failed", "message": "код 1"},
        }));
        // Одиночные: последняя операция над тем же компонентом и задаёт `kind`.
        assert!(x.install("cc").await.is_none() && x.install("aa").await.is_some());
        assert_eq!(x.kinds().await, json!({"aa": "install", "bb": "install"}));
        x.fin().await;
    }

    // B22, B23: `force` — только у отказа, который «Удалить всё равно» обойдёт, а не по коду: `internal` бывает и
    // таким, и нет; `settings` — выбор пользователя. Мутации: `force` — по коду `hook_failed`; снятие по меткам
    // не отмечено; `settings` — всегда `keep` → красный.
    #[tokio::test]
    async fn uninstall_failure_tells_force_and_settings() {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "[ -e \"$D/ok\" ] || exit 1"), |_| {}))]).await;
        let told = async |x: &mut Ix, settings, force| {
            x.uninstall("aa", settings, force).await;
            let e = x.catalog().await["errors"]["aa"].clone();
            (e["code"].as_str().unwrap_or_default().to_owned(), e["force"].clone(), e["settings"].clone())
        };
        assert_eq!(told(&mut x, Settings::Delete, false).await, ("hook_failed".into(), json!(true), json!("delete")));
        File::create(x.d.join("ok")).unwrap();
        // Файлы хуков не прочитать: `internal`.
        std::os::unix::fs::symlink("x.d", x.d.join("ndm/x.d")).unwrap();
        assert_eq!(told(&mut x, Settings::Keep, false).await, ("internal".into(), json!(true), json!("keep")));
        // Настройки не удалить: тоже `internal`, но `force` не поможет.
        std::fs::remove_file(x.d.join("data/aa.json")).unwrap();
        std::fs::create_dir(x.d.join("data/aa.json")).unwrap();
        for force in [true, false] {
            assert_eq!(told(&mut x, Settings::Delete, force).await, ("internal".into(), json!(!force), json!("delete")));
        }
        std::fs::remove_file(x.d.join("ndm/x.d")).unwrap();
        assert_eq!(told(&mut x, Settings::Delete, false).await, ("internal".into(), json!(false), json!("delete")));
        x.fin().await;
    }

    // Номер прежнего запуска не повторяется, иначе опоздавшая отмена пришлась бы на чужую операцию. Мутация: с
    // нуля → красный.
    #[tokio::test]
    async fn operation_id_differs_between_starts() {
        let (a, b) = (set(|_| Vec::new()).await, set(|_| Vec::new()).await);
        let (i, j) = (a.inst.view().id, b.inst.view().id);
        assert!(i != j && i.max(j) < 1 << 53, "{i} {j}");
        a.fin().await;
        b.fin().await;
    }

    // B14: хук запустить нечем — удаление идёт без него, а отказ снятия по меткам остаётся отказом, который
    // «Удалить всё равно» обойдёт. `aa` повреждён, `x-foo` чужого контракта, от `dd` остался один манифест; `cc` —
    // прежней версии с файлами: его хук идёт. Мутации: хук пропускать только при повреждении, у всех прежних версий или
    // всегда; `force` сразу → `aa` нет; отказ меток без `force` в ответе — красный.
    #[tokio::test]
    async fn apply_hookless_skips_only_hook() {
        let mut x = set(|d| {
            std::fs::create_dir_all(d.join("mods/aa/1.0")).unwrap();
            std::os::unix::fs::symlink("1.0", d.join("mods/aa/current")).unwrap();
            let Found::Ok(i) = third_own(d, "0.4.1", "exit 0", 'a') else { unreachable!() };
            let p = i.dir.join("manifest.json");
            let mut m: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
            (m["contract"], m["new"]) = (json!(awgm_proto::CONTRACT + 1), json!(true));
            std::fs::write(&p, m.to_string()).unwrap();
            for n in ["cc", "dd"] {
                put_at(d, n, "0.9", &with_hook("exit 0", "exit 1"), |m| m.version = "0.9".into());
            }
            std::fs::remove_file(d.join("mods/dd/0.9/run.sh")).unwrap();
            disk::find(&d.join("mods")).unwrap()
        })
        .await;
        x.f.rule(&forms::remove("Wireguard1").to_string(), Reply::Status("boom"));
        let mut hookless = Vec::new();
        for n in ["aa", "x-foo", "cc", "dd"] {
            hookless.push(x.row(n).await.unwrap()["hookless"].clone());
        }
        assert_eq!(hookless, [json!(true), json!(true), Value::Null, json!(true)]);
        x.applied(&[], &[("aa", "delete"), ("x-foo", "keep"), ("cc", "keep"), ("dd", "keep")]).await;
        let left = ["aa", "x-foo", "cc", "dd"].map(|n| x.has(&format!("mods/{n}/current")));
        assert_eq!((left, x.has("data/aa.json")), ([true, false, true, false], true));
        let v = x.catalog().await["errors"].take();
        assert_eq!(v.as_object().unwrap().len(), 2, "{v}");
        assert_eq!((&v["aa"]["code"], &v["aa"]["force"], &v["cc"]["code"]), (&json!("ndms_rejected"), &json!(true), &json!("hook_failed")), "{v}");
        assert_eq!(x.uninstall("aa", Settings::Keep, false).await.map(|e| e.code), Some(Code::NdmsRejected));
        assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
        assert!(!x.has("mods/aa"));
        x.fin().await;
    }

    // B23. Мутация: одно значение на всех → красный.
    #[tokio::test]
    async fn apply_settings_delete_removes_only_named() {
        let mut x = set(|d| vec![logged(d, "aa", &[]), logged(d, "bb", &[])]).await;
        x.applied(&[], &[("aa", "delete"), ("bb", "keep")]).await;
        assert_eq!((x.has("mods/aa"), x.has("mods/bb"), x.has("data/aa.json"), x.has("data/bb.json")), (false, false, false, true));
        x.fin().await;
    }

    // B17. Мутации: шаг не отмечается; `operation` — весь набор первым шагом; шаги остаются после конца →
    // красный.
    #[tokio::test]
    async fn apply_steps_and_operation_visible() {
        let mut x = set(|d| vec![logged(d, "cc", &[])]).await;
        x.fetch(&traced("aa", "-"));
        assert_eq!(x.apply(&["bb"], &[("cc", "keep")]).await.0, 202);
        let v = x.inst.view();
        assert_eq!((v.operation, v.steps.len()), (Some((Some(name("cc")), "uninstall")), 3));
        x.line("at").await;
        assert_eq!(x.steps().await, ["cc/uninstall/done", "aa/install/running", "bb/install/pending"]);
        let op = x.catalog().await["operation"].clone();
        assert_eq!((&op["name"], &op["kind"], &op["cancellable"], &op["steps"][1]), (&json!("aa"), &json!("install"), &json!(true), &json!({"name": "aa", "kind": "install", "state": "running"})));
        x.gate();
        x.finished().await;
        assert_eq!((&x.catalog().await["operation"], x.inst.view().steps.len()), (&Value::Null, 0));
        x.fin().await;
    }

    // П5: новый набор — новый итог. Мутация: стирать только своё → `dd` остался, красный.
    #[tokio::test]
    async fn apply_clears_previous_errors() {
        let mut x = set(|_| Vec::new()).await;
        x.fetch(&refuse("dd"));
        assert!(x.install("dd").await.is_some());
        x.applied(&["aa"], &[]).await;
        assert!(x.inst.view().errors.is_empty());
        x.fin().await;
    }

    // Мутации: прерванное — отказ → `errors`; следующий шаг после остановки → начат; красный.
    #[tokio::test]
    async fn apply_cut_by_core_stop_is_not_failure() {
        let mut x = set(|_| Vec::new()).await;
        x.fetch(STUCK);
        assert_eq!(x.apply(&["aa", "dd"], &[]).await.0, 202);
        let pid = x.line("at").await.parse().unwrap();
        x.inst.clone().shutdown().await;
        assert_eq!((alive(pid), x.begun(), x.reqs().len()), (false, 1, 1));
        assert_eq!((x.inst.view().errors.len(), x.errors(), x.ls("mods/aa").len()), (0, Vec::new(), 0));
        assert_eq!(x.apply(&["aa"], &[]).await.0, 503);
        x.m.shutdown().await;
        // Остановка застала удаление: оно доходит до конца, установка не начинается.
        let mut x = set(|d| vec![logged(d, "cc", &[])]).await;
        let flight = x.w.ndms.creation_flight().await;
        assert_eq!(x.apply(&["aa"], &[("cc", "keep")]).await.0, 202);
        within(async {
            while x.log().is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await;
        let i = x.inst.clone().shutdown();
        drop(flight);
        i.await;
        assert_eq!((x.has("mods/cc"), x.begun(), x.reqs().len(), x.inst.view().errors.len()), (false, 0, 0, 0));
        x.m.shutdown().await;
    }

    /// Помощник, который не кончит сам; его pid — в `at`.
    const STUCK: &str = "mkdir \"$dir\"; echo $$ > \"$D/at\"; exec sleep 1000";

    // П6. Мутации: `abort` бросает общий приёмник, а не свой → следующая установка сразу прервана; скачивание
    // слушает только остановку ядра → висит; отмена — отказ → `errors`; без проверки перед шагом → начат `bb`
    // — красный.
    #[tokio::test]
    async fn abort_kills_download_and_drops_rest() {
        let mut x = set(|d| vec![logged(d, "cc", &[])]).await;
        x.fetch(STUCK);
        let id = x.started(&["bb"], &[("cc", "keep")]).await;
        let pid = x.line("at").await.parse().unwrap();
        assert_eq!(x.steps().await, ["cc/uninstall/done", "aa/install/running", "bb/install/pending"]);
        for _ in 0..2 {
            // Второе нажатие, пока операция не кончилась, — тоже успех.
            assert_eq!(x.abort(id).await, (204, Value::Null));
        }
        x.finished().await;
        assert_eq!((alive(pid), x.ls("mods/aa"), x.has("mods/bb"), x.has("mods/cc")), (false, vec![], false, false));
        assert_eq!((x.reqs().len(), x.inst.view().errors.len(), x.errors()), (1, 0, Vec::new()));
        assert_eq!((x.m.state("aa"), &x.catalog().await["operation"]), (None, &Value::Null));
        // Отменён этот набор, а не установщик.
        x.fetch(GOT);
        x.applied(&["bb"], &[]).await;
        x.fresh("aa");
        x.fresh("bb");
        x.fin().await;
    }

    // П6: хук и замену файлов отмена не прерывает, но она видна сразу: и в каталоге, и в журнале. Мутации: без
    // проверки перед следующим шагом → установка начата; `cancellable` остаётся; повтор — отказ или вторая
    // строка журнала; панели не сказано → висит — красный.
    #[tokio::test]
    async fn abort_during_removal_finishes_it_then_stops() {
        let mut x = set(|d| vec![Found::Ok(put(d, "cc", &with_hook("exit 0", "echo hook > \"$D/at\"; read x < \"$D/gate\""), |_| {}))]).await;
        let id = x.started(&["aa"], &[("cc", "keep")]).await;
        assert_eq!(x.line("at").await, "hook");
        assert_eq!(x.catalog().await["operation"]["cancellable"], true);
        for _ in 0..2 {
            assert_eq!(x.abort(id).await.0, 204);
            assert_eq!(x.catalog().await["operation"]["cancellable"], false);
        }
        assert_eq!(crate::log::take_lines().iter().filter(|l| *l == "I набор компонентов прерван").count(), 1);
        while *x.tap.recv().await.unwrap() != changed("aborted") {}
        assert_eq!(x.steps().await, ["cc/uninstall/running", "aa/install/pending"]);
        assert!(x.has("mods/cc/current"));
        x.gate();
        x.finished().await;
        assert_eq!((x.has("mods/cc"), x.has("mods/aa"), x.begun(), x.inst.view().errors.len()), (false, false, 0, 0));
        x.fin().await;
    }

    // П6: удаление после отмены отказало само — это отказ, а не отмена. Мутация: удаление судить по приёмнику
    // набора → `errors` пуст, красный.
    #[tokio::test]
    async fn abort_during_removal_keeps_its_failure() {
        let mut x = set(|d| vec![Found::Ok(put(d, "cc", &with_hook("exit 0", "echo hook > \"$D/at\"; read x < \"$D/gate\""), |_| {}))]).await;
        let id = x.started(&["aa"], &[("cc", "keep")]).await;
        assert_eq!(x.line("at").await, "hook");
        x.inst.abort(id).unwrap();
        // Хук прервала остановка модулей: `Unavailable`, как у недоступной NDMS.
        x.m.clone().shutdown().await;
        x.finished().await;
        assert_eq!((x.code("cc"), x.has("mods/cc/current"), x.reqs().len()), (Some(Code::Unavailable), true, 0));
        x.fin().await;
    }

    // Мутация: нет операции — успех → 204, красный.
    #[tokio::test]
    async fn abort_without_operation_404() {
        let mut x = set(|_| Vec::new()).await;
        for _ in 0..2 {
            let (s, v) = x.abort(x.inst.view().id).await;
            assert_eq!((s, &v["code"]), (404, &json!("not_found")), "{v}");
            // И после набора, который кончился.
            x.applied(&["dd"], &[]).await;
            assert_eq!(x.uninstall("dd", Settings::Keep, true).await, None);
        }
        x.fin().await;
    }

    // Мутация: вид операции не смотреть → 204, красный.
    #[tokio::test]
    async fn abort_single_install_409() {
        let mut x = set(|_| Vec::new()).await;
        // Прежний набор приёмник оставил.
        x.applied(&["dd"], &[]).await;
        x.fetch(&traced("aa", "-"));
        x.inst.install("aa").await.unwrap();
        x.line("at").await;
        let id = x.catalog().await["operation"]["id"].as_u64().unwrap();
        let (s, v) = x.abort(id).await;
        assert_eq!((s, &v["code"], &v["message"]), (409, &json!("conflict"), &json!("эту операцию прервать нельзя")));
        x.gate();
        assert_eq!(x.done("aa").await, None);
        x.fresh("aa");
        x.fin().await;
    }

    // Отмена прежнего набора пришла, когда идёт следующий: он доходит до конца. Мутации: номер не сверять;
    // конец операции его не меняет → 204; каталог отдаёт не тот номер; отказ разбора — текстом axum → красный.
    #[tokio::test]
    async fn abort_of_ended_leaves_next() {
        let mut x = set(|_| Vec::new()).await;
        let old = x.started(&["dd"], &[]).await;
        x.finished().await;
        x.fetch(&traced("aa", "-"));
        let id = x.started(&["aa", "cc"], &[]).await;
        x.line("at").await;
        let (s, v) = x.abort(old).await;
        assert_eq!((s, &v["code"], &v["message"]), (409, &json!("conflict"), &json!("та операция уже кончилась, идёт другая")));
        for bad in ["install", "-1", "1.0", "18446744073709551616", "%FF"] {
            let (s, v) = x.call("DELETE", &format!("/api/modules/operation/{bad}"), "").await;
            assert_eq!((s, &v["code"]), (400, &json!("invalid_body")), "{bad}: {v}");
        }
        // Без номера ручки нет.
        assert_eq!(x.call("DELETE", "/api/modules/operation", "").await.0, 404);
        let op = &x.catalog().await["operation"];
        assert_eq!((&op["id"], &op["cancellable"]), (&json!(id), &json!(true)));
        x.gate();
        x.finished().await;
        assert!(x.inst.view().errors.is_empty());
        x.fresh("aa");
        x.fresh("cc");
        x.fin().await;
    }

    // Мутации: `cancellable` у любой операции; остаётся после набора → красный.
    #[tokio::test]
    async fn catalog_cancellable_only_for_apply() {
        let mut x = set(|_| Vec::new()).await;
        x.fetch(&traced("aa", "-"));
        for set in [true, false] {
            if set { assert_eq!(x.apply(&["aa"], &[]).await.0, 202) } else { x.inst.install("aa").await.unwrap() }
            x.line("at").await;
            assert_eq!(x.catalog().await["operation"]["cancellable"], set);
            x.gate();
            x.finished().await;
        }
        x.fin().await;
    }

    // Остановка ядра снимает и скачивание набора. Мутация: приёмник набора переживает `Hand` → висит.
    #[tokio::test]
    async fn shutdown_drops_apply_stop() {
        let x = set(|_| Vec::new()).await;
        x.fetch(STUCK);
        assert_eq!(x.apply(&["aa"], &[]).await.0, 202);
        let pid = x.line("at").await.parse().unwrap();
        x.inst.clone().shutdown().await;
        assert_eq!((alive(pid), x.inst.view().errors.len(), x.inst.abort(0)), (false, 0, Err(Refused::Closed)));
        x.m.shutdown().await;
    }

    const URL: &str = "https://h/p/a.tar.zst?key=SECRET#frag";

    /// Манифест стороннего модуля своей версии.
    fn third(m: &mut Manifest, v: &str) {
        (m.version, m.contract, m.author) = (v.into(), Some(awgm_proto::CONTRACT), Some("Автор".into()));
        m.exclusive = None;
    }

    fn sha(c: char) -> String {
        c.to_string().repeat(64)
    }

    /// Архив `n` версии `v` и удачный запуск помощника за ним: sha256 — 64 знака `c`.
    fn third_archive(d: &Path, n: &str, v: &str, c: char) -> String {
        tree(d, n, |m| third(m, v));
        format!("cp -r \"$D/tree/{n}\" \"$dir\"\necho \"download 70 70\"; echo verify; echo \"unpack 900 900\"\necho \"done {} 70 900\"", sha(c))
    }

    /// Установленный сторонний `x-foo` версии `v` из архива `URL` с sha256 из знаков `c`.
    fn third_own(d: &Path, v: &str, body: &str, c: char) -> Found {
        let i = put_at(d, "x-foo", v, body, |m| third(m, v));
        disk::write_origin(&i.dir, &disk::Origin { url: URL.into(), sha256: sha(c) }).unwrap();
        Found::Ok(i)
    }

    impl Ix {
        /// `probe` до конца; возврат — его отказ, не отнесённый к модулю.
        async fn probe(&mut self, url: &str) -> Option<OpError> {
            self.inst.probe(url).await.unwrap();
            self.finished().await;
            assert!(self.inst.view().operation.is_none());
            self.inst.view().probe_error.map(|f| f.error)
        }

        async fn confirm(&mut self, n: &str, c: char) -> Option<OpError> {
            self.inst.confirm(&sha(c)).await.unwrap();
            self.done(n).await
        }

        /// Имя и версия неподтверждённого.
        fn pending(&self) -> Option<(String, String)> {
            self.inst.view().pending.map(|p| (p.manifest.name.to_string(), p.manifest.version.clone()))
        }

        async fn catalog(&self) -> Value {
            self.call("GET", "/api/modules/catalog", "").await.1
        }

        fn origin(&self) -> Value {
            serde_json::from_slice(&std::fs::read(self.d.join("mods/x-foo/current/origin.json")).unwrap()).unwrap()
        }
    }

    // Q13, В5. Мутации: `adopt` в `probe` → модуль в списке; пределы или `sha256` в запросе другие;
    // поле ответа потеряно — красный.
    #[tokio::test]
    async fn probe_unpacks_without_starting_q13() {
        let mut x = ix(|_| Vec::new()).await;
        x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
        tree(&x.d, "x-foo", |m| {
            third(m, "0.4.1");
            m.capabilities = vec![awgm_proto::manifest::Capability::NdmsWrite];
            m.public = vec!["/api/m/x-foo/sub".into()];
            m.exclusive = Some(Decl { group: "routing".into(), locks: vec![] });
        });
        let panel = x.w.bus.subscribe(SubKind::Panel);
        assert_eq!(x.call("POST", "/api/modules/probe", &json!({"url": URL}).to_string()).await, (202, Value::Null));
        assert_eq!(x.catalog().await["operation"], json!({"id": x.inst.view().id, "name": null, "kind": "probe", "cancellable": false, "steps": []}));
        let mut steps = Vec::new();
        loop {
            match &*x.tap.recv().await.unwrap() {
                Event::Stream { data, .. } => steps.push(json!([data["name"], data["step"], data["done"]])),
                Event::Core(e @ CoreEvent::ModuleChanged { .. }) => panic!("{e:?}"),
                e if *e == changed("finished") => break,
                _ => {}
            }
        }
        assert_eq!(steps, [json!([null, "download", 70]), json!([null, "verify", 0]), json!([null, "unpack", 900])]);
        let c = x.catalog().await;
        let want = json!({"name": "x-foo", "author": "Автор", "version": "0.4.1", "title": {"ru": "П", "en": "H"}, "source": "https://h/p/a.tar.zst",
            "sha256": sha('a'), "capabilities": ["ndms.write"], "public": ["/api/m/x-foo/sub"], "exclusive": {"group": "routing", "locks": []},
            "requires": {"modules": [], "kmod": false}, "missing": [], "size": 70, "unpackedSize": 900, "diskBytes": 900, "same": false});
        assert_eq!((&c["pending"], &c["probeError"], &c["operation"]), (&want, &Value::Null, &Value::Null));
        assert_eq!((x.ls("mods"), x.ls("mods/.staging")), (vec![".staging".to_owned()], vec!["tree".to_owned()]));
        assert_eq!(x.call("GET", "/api/modules", "").await.1, json!([]));
        let staging = x.d.join("mods/.staging");
        assert_eq!(x.reqs(), [json!({"source": {"url": URL}, "archive": staging.join("archive"), "dir": staging.join("tree"), "maxArchive": 64 << 20, "maxUnpacked": 128 << 20})]);
        assert_eq!(std::fs::read_to_string(x.d.join("argv")).unwrap(), "module\n");
        drop(panel);
        x.fin().await;
    }

    // В4. Мутации: `Pending.url` в ответе как есть; `shown` режет только `#` → красный.
    #[tokio::test]
    async fn probe_url_query_never_shown_v4() {
        let mut x = ix(|_| Vec::new()).await;
        let mut said = Vec::new();
        let got = third_archive(&x.d, "x-foo", "0.4.1", 'a');
        let _panel = x.w.bus.subscribe(SubKind::Panel);
        // Отказ загрузки, затем удача: на каждом шаге — всё, что отдаёт ручка.
        for sh in ["echo 'h: http status 404' >&2; exit 10", "cp -r \"$D/tree\" \"$dir\"", got.as_str()] {
            x.fetch(sh);
            x.inst.probe(URL).await.unwrap();
            said.push(x.catalog().await.to_string());
            while !said.last().unwrap().contains("\"finished\"") {
                let e = x.tap.recv().await.unwrap();
                said.push(format!("{e:?}"));
            }
            said.push(x.catalog().await.to_string());
        }
        assert!(said.last().unwrap().contains("https://h/p/a.tar.zst"));
        assert_eq!(x.confirm("x-foo", 'a').await, None);
        assert_eq!(x.origin(), json!({"url": URL, "sha256": sha('a')}));
        // Обновление по сохранённой ссылке.
        assert_eq!(x.install("x-foo").await, None);
        assert_eq!(x.reqs().last().unwrap()["source"], json!({"url": URL}));
        said.extend([x.catalog().await.to_string(), x.call("GET", "/api/modules", "").await.1.to_string()]);
        // Негодное тело и негодная ссылка с ключом.
        for b in [r#""https://h/?key=SECRET""#, r#"{"url": {"SECRET": 1}}"#, r#"{"url": "http://h/?key=SECRET"}"#, r#"{"url": "https://h/", "SECRET": 1}"#] {
            let (s, v) = x.call("POST", "/api/modules/probe", b).await;
            assert_eq!((s, &v["code"]), (400, &json!("invalid_body")), "{v}");
            said.push(v.to_string());
        }
        said.extend(crate::log::take_lines());
        said.push(std::fs::read_to_string(x.d.join("argv")).unwrap());
        while let Ok(e) = x.tap.try_recv() {
            said.push(format!("{e:?}"));
        }
        for s in said {
            assert!(!s.contains("SECRET"), "{s}");
        }
        x.fin().await;
    }

    // Q13, П17, B28. Мутации: sha256 не сверяется → 202; права 0644; `origin.json` в `<имя>/`;
    // `.staging` не убирается; ничего не ждёт — не 404 → красный.
    #[tokio::test]
    async fn confirm_bound_to_shown_sha256() {
        let mut x = ix(|_| Vec::new()).await;
        let body = |c| json!({"sha256": sha(c)}).to_string();
        let (s, v) = x.call("POST", "/api/modules/confirm", &body('a')).await;
        assert_eq!((s, &v["code"]), (404, &json!("not_found")), "{v}");
        x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
        assert_eq!(x.probe(URL).await, None);
        let before = x.ls("mods/.staging/tree");
        let (s, v) = x.call("POST", "/api/modules/confirm", &body('b')).await;
        assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
        assert_eq!((x.ls("mods/.staging/tree"), x.pending().is_some(), x.has("mods/x-foo")), (before, true, false));
        assert_eq!(x.call("POST", "/api/modules/confirm", &body('a')).await, (202, Value::Null));
        // Принятое второй раз не подтвердить и не отменить.
        assert_eq!((x.pending(), x.inst.confirm(&sha('a')).await), (None, Err(Refused::Busy)));
        x.inst.cancel().await;
        // Порядок этих двух событий не задан.
        let (mut started, mut end) = (false, false);
        while !(started && end) {
            let e = x.tap.recv().await.unwrap();
            started |= *e == Event::Core(CoreEvent::ModuleChanged { name: name("x-foo"), state: ModuleState::Starting });
            end |= *e == changed("finished");
        }
        assert_eq!(x.code("x-foo"), None);
        assert_eq!((x.ls("mods"), x.ls("mods/x-foo"), x.link("x-foo").as_deref()), (vec!["x-foo".to_owned()], vec!["0.4.1".into(), "current".into()], Some("0.4.1")));
        assert_eq!(x.ls("mods/x-foo/0.4.1"), ["awgm-mod", "manifest.json", "origin.json"]);
        let mode = |f: &str| x.d.join("mods/x-foo/0.4.1").join(f).metadata().unwrap().permissions().mode() & 0o7777;
        assert_eq!((mode("origin.json"), mode("awgm-mod")), (0o600, 0o755));
        assert_eq!(x.origin(), json!({"url": URL, "sha256": sha('a')}));
        let row = x.row("x-foo").await.unwrap();
        assert_eq!((&row["source"], &row["version"]), (&json!("thirdParty"), &json!("0.4.1")));
        assert!(row["actions"].as_array().unwrap().contains(&json!("install")));
        x.fin().await;
    }

    // Q11, Q14, П17. Мутации: имя не сверяется; `compatible` не смотрится; `Foreign` — порча; свой
    // `origin.json` принят; `.staging` остаётся после отказа; текст из манифеста как есть → красный.
    #[tokio::test]
    async fn probe_refuses_catalog_name_bad_contract_own_origin() {
        let mut x = ix(|_| Vec::new()).await;
        const WRONG: &str = "нужна версия компонента для контракта 1";
        // Что из манифеста прочитано: имя и название, одно имя или ничего.
        let both = |n: &str| json!({"name": n, "title": {"ru": "П", "en": "H"}});
        let (foo, nameless) = (both("x-foo"), json!({}));
        type Case<'a> = (Code, &'static str, &'a Value, fn(&Path));
        let cases: [Case; 9] = [
            (Code::BadArchive, "компоненту нужен модуль ядра роутера: это не поддерживается", &foo, |d| tree(d, "x-foo", |m| {
                third(m, "0.4.1");
                m.requires.kmod = true;
            })),
            (Code::BadArchive, "bin = ", &nameless, |d| tree(d, "x-foo", |m| {
                third(m, "0.4.1");
                m.bin = "a\nE \u{202e}".into();
            })),
            (Code::BadArchive, "имя aa", &both("aa"), |d| tree(d, "x-foo", |m| m.name = name("aa"))),
            (Code::VersionMismatch, WRONG, &foo, |d| tree(d, "x-foo", |m| {
                third(m, "0.4.1");
                (m.contract, m.bin) = (Some(2), "нет".into());
            })),
            // Форма чужого контракта неизвестна.
            (Code::VersionMismatch, WRONG, &json!({"name": "x-foo"}), |d| std::fs::write(d.join("tree/x-foo/manifest.json"), r#"{"name": "x-foo", "contract": 2, "colour": "red"}"#).unwrap()),
            (Code::BadArchive, "origin.json", &foo, |d| std::fs::write(d.join("tree/x-foo/origin.json"), "{}").unwrap()),
            (Code::BadArchive, "\\nE \\u{202e}", &nameless, |d| std::fs::write(d.join("tree/x-foo/manifest.json"), "{\"name\": \"x-foo\", \"\\nE \u{202e}\": 1}").unwrap()),
            // Текст из манифеста длины отказа не задаёт.
            (Code::BadArchive, "unknown field", &nameless, |d| std::fs::write(d.join("tree/x-foo/manifest.json"), format!("{{\"name\": \"x-foo\", \"{}\": 1}}", "a".repeat(60_000))).unwrap()),
            (Code::BadArchive, "больше 65536 байт", &nameless, |d| std::fs::write(d.join("tree/x-foo/manifest.json"), " ".repeat(70_000)).unwrap()),
        ];
        let good = third_archive(&x.d, "x-foo", "0.4.1", 'a');
        x.fetch(&good);
        for (i, (code, why, who, spoil)) in cases.into_iter().enumerate() {
            spoil(&x.d);
            let e = x.probe(URL).await.unwrap();
            std::fs::remove_dir_all(x.d.join("tree")).unwrap();
            third_archive(&x.d, "x-foo", "0.4.1", 'a');
            assert!(e.code == code && e.message.contains(why) && e.message.len() <= STDERR_LINE_MAX, "{i}: {e:?}");
            assert!(!e.message.contains(['\n', '\u{202e}']), "{i}: {e:?}");
            assert_eq!((x.pending(), x.ls("mods"), x.inst.view().errors.len()), (None, vec![], 0), "{i}");
            let mut want = json!({"kind": "probe", "code": code, "message": e.message});
            want.as_object_mut().unwrap().extend(who.as_object().unwrap().clone());
            assert_eq!(x.catalog().await["probeError"], want, "{i}");
            assert!(matches!(&crate::log::take_lines()[..], [l] if l.starts_with("E сторонний модуль: ")), "{i}");
        }
        // Следующий `probe` прежний отказ стирает; строки `done` нет — отказ.
        assert_eq!(x.probe(URL).await, None);
        x.fetch("cp -r \"$D/tree/x-foo\" \"$dir\"");
        let e = x.probe(URL).await.unwrap();
        assert!(e.code == Code::Internal && x.pending().is_none() && x.ls("mods").is_empty(), "{e:?}");
        x.fin().await;
    }

    // Мутации: снять любую из проверок ссылки → своя строка красная.
    #[tokio::test]
    async fn probe_url_rules() {
        let x = ix(|_| Vec::new()).await;
        let long = format!("https://h/{}", "a".repeat(URL_MAX));
        for u in ["", "http://h/a", "ftp://h/a", "https://", "https:///a", "https://?a", "https://user:p@h/a", "https://u@h", "https://h\\@good/a", " https://h/a", "https://h/a\u{202e}", "https://h/a?key=ключ", "https://h/a b", "file://h/a", &long] {
            assert_eq!(x.inst.probe(u).await, Err(Refused::BadUrl), "{u}");
            let why = "ссылка на архив: нужен адрес https:// без имени и пароля, латиницей, до 2048 символов";
            assert_eq!(x.call("POST", "/api/modules/probe", &json!({"url": u}).to_string()).await, (400, json!({"code": "invalid_body", "message": why})), "{u}");
        }
        assert_eq!(url_ok("file:///a"), cfg!(feature = "dev"));
        assert!(x.inst.view().operation.is_none() && x.reqs().is_empty() && !x.has("mods"));
        // `@` вне узла — не имя с паролем.
        assert!(url_ok("https://h:8443/@scope/a?u=x@y"));
        x.fin().await;
    }

    // В2, B27. Мутации: прежнее не удаляется → «остаток» или отказ; отмена не стирает файлы; отмена
    // считается операцией → `probe` после неё не занят — красный.
    #[tokio::test]
    async fn probe_replaces_pending_and_cancel_removes_v2() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            Vec::new()
        })
        .await;
        let first = third_archive(&x.d, "x-foo", "0.4.1", 'a');
        let second = format!("ls -A \"$D/mods/.staging\" >> \"$D/log\"\n{}", third_archive(&x.d, "x-bar", "2.0", 'b'));
        x.fetch(&first);
        assert_eq!(x.probe(URL).await, None);
        assert_eq!(x.pending(), Some(("x-foo".into(), "0.4.1".into())));
        x.fetch(&second);
        assert_eq!(x.probe(URL).await, None);
        assert_eq!((x.pending(), x.log()), (Some(("x-bar".into(), "2.0".into())), vec![]));
        // Модуль каталога ставится, показанное ждёт.
        x.fetch(GOT);
        assert_eq!(x.install("aa").await, None);
        x.fresh("aa");
        assert!(x.pending().is_some() && x.has("mods/.staging/tree/manifest.json"));
        assert_eq!(x.call("DELETE", "/api/modules/pending", "").await, (204, Value::Null));
        assert_eq!((x.pending(), x.inst.confirm(&sha('b')).await), (None, Err(Refused::NotFound)));
        // Следующая операция той же очереди: отмена исполнена раньше неё.
        assert_eq!((x.install("aa").await, x.has("mods/.staging")), (None, false));
        // Нечего отменять — тоже 204. Отмена не задевает `probe`, принятый следом за ней.
        assert_eq!(x.call("DELETE", "/api/modules/pending", "").await.0, 204);
        x.fetch(&first);
        assert_eq!(x.probe(URL).await, None);
        x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{second}"));
        x.inst.cancel().await;
        x.inst.probe(URL).await.unwrap();
        x.line("at").await;
        assert_eq!((x.inst.view().operation, x.inst.probe(URL).await), (Some((None, "probe")), Err(Refused::Busy)));
        x.gate();
        x.finished().await;
        assert!(x.pending().is_some() && x.has("mods/.staging/tree/manifest.json"));
        // Перезапуск ядра.
        disk::sweep(&x.d.join("mods"));
        assert_eq!(x.ls("mods"), ["aa"]);
        x.fin().await;
    }

    // В2: место смотрится и до удаления неподтверждённого, и после. Мутации: отказать сразу → 409;
    // не мерить заново → срез: прежний процесс снят до скачивания; удалять всегда → `pending`
    // пропал при достатке; `pending` остаётся в `View` — красный.
    #[tokio::test]
    async fn catalog_install_drops_pending_when_short_v2() {
        let need = 16 + disk::SPACE_RESERVE;
        // Во втором случае хватило бы и среза.
        for (staged, after) in [(5, need), (need - 1, need), (5, 5), (need, need)] {
            let mut x = ix(|d| {
                tree(d, "aa", |_| {});
                own(d, "aa", OLD)
            })
            .await;
            x.running_holder("aa").await;
            x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
            assert_eq!(x.probe(URL).await, None);
            for (f, n) in [("space.staged", staged), ("space", after)] {
                std::fs::write(x.d.join(f), n.to_string()).unwrap();
            }
            x.fetch(GOT);
            x.inst.install("aa").await.unwrap();
            let e = x.done("aa").await;
            assert_eq!(e.map(|e| e.code), (after < need).then_some(Code::NoSpace));
            let kept = staged == need;
            assert_eq!((x.pending().is_some(), x.has("mods/.staging/tree")), (kept, kept));
            if after == need {
                x.fresh("aa");
                assert_eq!(x.log(), ["TERM: новый есть"]);
            } else {
                assert!(x.m.pid("aa").is_some() && x.fetched() == [".staging"]);
            }
            x.fin().await;
        }
    }

    /// На SIGTERM пишет, куда указывает `current`.
    const LINK: &str = r#"trap 'readlink "$D/mods/x-foo/current" >> "$D/log"; kill $!; exit 0' TERM
echo up > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;

    // Q15. Мутации: `same` не считается → 202; прежний каталог не удаляется; ссылка — из запроса — красный.
    #[tokio::test]
    async fn update_same_sha_reports_no_updates_q15() {
        let mut x = ix(|d| vec![third_own(d, "0.4.1", LINK, 'a')]).await;
        x.line("mods/x-foo/current/up").await;
        let pid = x.m.pid("x-foo").unwrap();
        x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
        assert_eq!(x.call("POST", "/api/modules/x-foo/install", "").await, (202, Value::Null));
        assert_eq!(x.inst.view().operation, Some((Some(name("x-foo")), "probe")));
        assert_eq!(x.done("x-foo").await, None);
        assert_eq!(x.reqs()[0]["source"], json!({"url": URL}));
        let p = &x.catalog().await["pending"];
        assert_eq!((&p["same"], &p["installed"]), (&json!(true), &json!("0.4.1")));
        let (s, v) = x.call("POST", "/api/modules/confirm", &json!({"sha256": sha('a')}).to_string()).await;
        assert!((s, &v["code"]) == (409, &json!("conflict")) && v["message"].as_str().unwrap().contains("обновлений нет"), "{v}");
        assert_eq!((x.m.pid("x-foo"), alive(pid), x.log()), (Some(pid), true, vec![]));
        // Та же версия, другой архив — обновление; затем другая версия.
        for (v, c) in [("0.4.1", 'b'), ("0.5", 'c')] {
            x.fetch(&third_archive(&x.d, "x-foo", v, c));
            assert_eq!(x.install("x-foo").await, None);
            assert_eq!(x.catalog().await["pending"]["same"], false);
            assert_eq!(x.confirm("x-foo", c).await, None);
            assert_eq!((x.link("x-foo").as_deref(), x.ls("mods/x-foo")), (Some(v), vec![v.to_owned(), "current".into()]));
            assert_eq!(x.origin(), json!({"url": URL, "sha256": sha(c)}));
            assert!(!x.has("mods/x-foo/current/run.sh") && !alive(pid));
        }
        assert_eq!(x.log(), ["0.4.1"]);
        x.fin().await;
    }

    // Другая версия поверх работающей: прежняя снята до смены ссылки. Мутация: `claim` после
    // `place` → «0.5», красный.
    #[tokio::test]
    async fn confirm_stops_old_before_swap() {
        let mut x = ix(|d| vec![third_own(d, "0.4.1", LINK, 'a')]).await;
        x.line("mods/x-foo/current/up").await;
        x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
        assert_eq!(x.install("x-foo").await, None);
        assert_eq!(x.confirm("x-foo", 'b').await, None);
        assert_eq!((x.log(), x.ls("mods/x-foo")), (vec!["0.4.1".to_owned()], vec!["0.5".to_owned(), "current".into()]));
        x.fin().await;
    }

    // В3. По своей ссылке отказ — у модуля, по новой — в `probe_error`, даже если имя в архиве то же. Мутации:
    // наоборот; модуль занят до скачивания → pid другой — красный.
    #[tokio::test]
    async fn probe_enospc_keeps_running_version_v3() {
        let mut x = ix(|d| vec![third_own(d, "0.4.1", RUN, 'a')]).await;
        x.line("mods/x-foo/current/up").await;
        let (pid, files) = (x.m.pid("x-foo"), x.ls("mods/x-foo/0.4.1"));
        x.fetch("mkdir \"$dir\"; : > \"$dir/x\"; echo 'файл компонента: нет места' >&2; exit 13");
        assert_eq!(x.install("x-foo").await.map(|e| e.code), Some(Code::NoSpace));
        assert_eq!(x.kinds().await, json!({"x-foo": "install"}));
        let intact = |x: &Ix| {
            assert_eq!((x.m.pid("x-foo"), alive(pid.unwrap()), x.ls("mods/x-foo/0.4.1"), x.ls("mods")), (pid, true, files.clone(), vec!["x-foo".to_owned()]));
            assert!(x.pending().is_none());
        };
        intact(&x);
        assert_eq!(x.inst.view().probe_error, None);
        x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
        tree(&x.d, "x-foo", |m| {
            third(m, "0.5");
            m.contract = Some(2);
        });
        assert_eq!(x.probe("https://new/a").await.map(|e| e.code), Some(Code::VersionMismatch));
        assert_eq!(x.kinds().await, json!({"x-foo": "install"}), "прежний отказ — на месте");
        assert_eq!(x.code("x-foo"), Some(Code::NoSpace));
        intact(&x);
        // Удача прежний отказ стирает.
        third_archive(&x.d, "x-foo", "0.5", 'b');
        assert_eq!((x.probe("https://new/a?key=SECRET").await, x.code("x-foo")), (None, None));
        // Ссылка другая: видно, чей модуль заменят. Мутация: прежняя ссылка как есть или нынешняя → красный.
        let p = x.catalog().await["pending"].clone();
        assert_eq!((&p["source"], &p["installedSource"]), (&json!("https://new/a"), &json!("https://h/p/a.tar.zst")));
        x.fin().await;
    }

    // Review Focus 7, B14: имя — только из реестра. Мутации: читать `origin.json` по имени из
    // адреса → 202; ссылка повреждённого → 202; без неё — 500 → красный.
    #[tokio::test]
    async fn third_party_install_only_via_registry() {
        let mut x = ix(|d| {
            let ok = third_own(d, "0.4.1", "exit 0", 'a');
            std::fs::create_dir_all(d.join("mods/x-bad/1.0")).unwrap();
            disk::write_origin(&d.join("mods/x-bad/1.0"), &disk::Origin { url: URL.into(), sha256: sha('b') }).unwrap();
            std::os::unix::fs::symlink("1.0", d.join("mods/x-bad/current")).unwrap();
            let mut v = disk::find(&d.join("mods")).unwrap();
            v.retain(|f| f.name().as_str() == "x-bad");
            v.push(ok);
            v
        })
        .await;
        std::fs::create_dir_all(x.d.join("mods/x-ghost/current")).unwrap();
        disk::write_origin(&x.d.join("mods/x-ghost/current"), &disk::Origin { url: URL.into(), sha256: sha('a') }).unwrap();
        for n in ["x-ghost", "x-none", "..%2fx-ghost"] {
            assert_eq!(x.call("POST", &format!("/api/modules/{n}/install"), "").await.0, 404, "{n}");
        }
        let (s, v) = x.call("POST", "/api/modules/x-bad/install", "").await;
        assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
        assert_eq!(x.row("x-bad").await.unwrap()["actions"], json!(["uninstall"]));
        std::fs::remove_file(x.d.join("mods/x-foo/current/origin.json")).unwrap();
        // Панель узнаёт, что делать, по `relink`: код общий со всеми `conflict`.
        let (s, v) = x.call("POST", "/api/modules/x-foo/install", "").await;
        assert_eq!((s, &v["code"], &v["details"]), (409, &json!("conflict"), &json!({"relink": true})), "{v}");
        assert!(x.reqs().is_empty() && x.inst.view().operation.is_none());
        // B14: повреждённый ставится заново по ссылке, и из того же архива.
        x.fetch(&third_archive(&x.d, "x-bad", "1.0", 'b'));
        assert_eq!(x.probe(URL).await, None);
        // Файлы повреждены, а откуда взят — прочитано.
        let p = x.catalog().await["pending"].clone();
        assert_eq!((&p["installedSource"], &p["same"]), (&json!("https://h/p/a.tar.zst"), &json!(false)));
        assert_eq!(x.confirm("x-bad", 'b').await, None);
        assert!(x.m.manifest("x-bad").is_some() && x.ls("mods/x-bad") == ["1.0", "current"]);
        x.fin().await;
    }

    // B14: бинаря нет, а манифест цел — версия названа, но модуль остаётся повреждённым. Мутации:
    // `version` в `Found::version` — `None`; `same` без `broken` → 409 — красный.
    #[tokio::test]
    async fn third_party_broken_with_version_reinstalls() {
        let mut x = ix(|d| {
            let Found::Ok(i) = third_own(d, "0.4.1", "exit 0", 'a') else { unreachable!() };
            std::fs::remove_file(i.dir.join(&i.manifest.bin)).unwrap();
            disk::find(&d.join("mods")).unwrap()
        })
        .await;
        let row = x.row("x-foo").await.unwrap();
        assert_eq!((&row["state"], &row["version"], &row["actions"]), (&json!("failed"), &json!("0.4.1"), &json!(["uninstall"])), "{row}");
        assert_eq!(x.call("POST", "/api/modules/x-foo/install", "").await.0, 409);
        x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
        assert_eq!(x.probe(URL).await, None);
        let p = x.catalog().await["pending"].clone();
        assert_eq!((&p["installed"], &p["same"]), (&json!("0.4.1"), &json!(false)));
        assert_eq!(x.confirm("x-foo", 'a').await, None);
        assert!(x.m.manifest("x-foo").is_some());
        x.fin().await;
    }

    // Q11, Q15: чужой контракт — не порча, обновление — по своей ссылке. Мутация: чужой — как
    // повреждённый → 409, красный.
    #[tokio::test]
    async fn third_party_foreign_contract_updates() {
        let mut x = ix(|d| {
            let Found::Ok(i) = third_own(d, "0.4.1", "exit 0", 'a') else { unreachable!() };
            std::fs::write(i.dir.join("manifest.json"), r#"{"name": "x-foo", "contract": 2, "version": "0.4.1", "colour": "red"}"#).unwrap();
            disk::find(&d.join("mods")).unwrap()
        })
        .await;
        assert_eq!(x.row("x-foo").await.unwrap()["actions"], json!(["install", "uninstall"]));
        x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
        assert_eq!(x.install("x-foo").await, None);
        assert_eq!(x.inst.view().pending.unwrap().installed.as_deref(), Some("0.4.1"));
        assert_eq!(x.confirm("x-foo", 'b').await, None);
        assert_eq!(x.row("x-foo").await.unwrap()["version"], "0.5");
        x.fin().await;
    }

    // Удалён, пока показанное ждёт: ставится как новый. Мутация: `same` остаётся → 409, красный.
    #[tokio::test]
    async fn uninstall_leaves_pending_installable() {
        let mut x = ix(|d| vec![third_own(d, "0.4.1", "exit 0", 'a')]).await;
        x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
        assert_eq!(x.install("x-foo").await, None);
        assert!(x.inst.view().pending.unwrap().same);
        assert_eq!(x.uninstall("x-foo", Settings::Keep, true).await, None);
        let p = x.catalog().await["pending"].clone();
        assert_eq!((&p["same"], p.get("installed"), p.get("installedSource")), (&json!(false), None, None));
        assert_eq!(x.confirm("x-foo", 'a').await, None);
        assert_eq!(x.link("x-foo").as_deref(), Some("0.4.1"));
        x.fin().await;
    }

    // Отказ самой установки: прежняя версия работает снова, скачанного нет, отказ — под именем
    // модуля. Мутация: `finish` после отказа не зовётся → `stopped`, красный.
    #[tokio::test]
    async fn confirm_failure_restarts_old() {
        let mut x = ix(|d| vec![third_own(d, "0.4.1", RUN, 'a')]).await;
        x.line("mods/x-foo/current/up").await;
        let pid = x.m.pid("x-foo").unwrap();
        // Файл на месте каталога новой версии: `rename` откажет уже после остановки.
        std::fs::write(x.d.join("mods/x-foo/0.5"), "").unwrap();
        x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
        assert_eq!(x.install("x-foo").await, None);
        let e = x.confirm("x-foo", 'b').await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("0.5"), "{e:?}");
        // Владелец уже решил, запускать ли.
        x.m.sync().await;
        assert_eq!(x.m.state("x-foo"), Some(ModuleState::Starting));
        x.line("mods/x-foo/current/up").await;
        assert!(!alive(pid) && x.link("x-foo").as_deref() == Some("0.4.1"));
        assert_eq!((x.pending(), x.has("mods/.staging")), (None, false));
        x.fin().await;
    }

    // Ядро остановилось, пока прежний процесс не вышел: не отказ, прежняя версия на месте. Мутация:
    // прерванная установка — отказ → красный.
    #[tokio::test(start_paused = true)]
    async fn confirm_cut_by_shutdown_is_not_failure() {
        let h = hold();
        let deaf = "trap 'echo TERM > \"$D/at\"' TERM; echo $$ > \"$AWGM_MODULE_DIR/up\"; while :; do sleep 1000 & wait; done";
        let mut x = ix(|d| vec![third_own(d, "0.4.1", deaf, 'a')]).await;
        x.line("mods/x-foo/current/up").await;
        x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
        assert_eq!(x.probe(URL).await, None);
        x.inst.confirm(&sha('b')).await.unwrap();
        assert_eq!(x.line("at").await, "TERM");
        let (i, m) = (x.inst.clone().shutdown(), x.m.clone().shutdown());
        tokio::join!(i, m, tokio::time::advance(STOP_BOUND));
        let v = x.inst.view();
        assert_eq!((v.errors.len(), v.probe_error, x.link("x-foo").as_deref()), (0, None, Some("0.4.1")));
        let log = crate::log::take_lines();
        assert!(!log.iter().any(|l| l.starts_with("E ")), "{log:?}");
        drop(h);
    }

    // Имя стороннего панели ничего не говорит, а его названия, пока он ставится, больше нигде нет. Мутации: `title`
    // не запомнен; не отдан; остался после операции → красный.
    #[tokio::test]
    async fn confirm_operation_is_titled() {
        let slow = "trap 'echo TERM > \"$D/at\"; read x < \"$D/gate\"; kill $!; exit 0' TERM; echo up > \"$AWGM_MODULE_DIR/up\"; while :; do sleep 1000 & wait; done";
        let mut x = ix(|d| vec![third_own(d, "0.4.1", slow, 'a')]).await;
        x.line("mods/x-foo/current/up").await;
        x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
        assert_eq!(x.probe(URL).await, None);
        x.inst.confirm(&sha('b')).await.unwrap();
        assert_eq!(x.line("at").await, "TERM");
        let op = x.catalog().await["operation"].clone();
        assert_eq!((&op["name"], &op["kind"], &op["title"]), (&json!("x-foo"), &json!("install"), &json!({"ru": "П", "en": "H"})));
        x.gate();
        assert_eq!(x.done("x-foo").await, None);
        assert_eq!(x.inst.view().title, None);
        x.fin().await;
    }

    // Новый модуль не встал: в списке его нет, и отказ — в `probeError`. Мутация: под именем модуля →
    // `errors`, красный.
    #[tokio::test]
    async fn confirm_failure_of_new_is_probe_error() {
        let mut x = ix(|_| Vec::new()).await;
        x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
        assert_eq!(x.probe(URL).await, None);
        std::fs::create_dir_all(x.d.join("mods/x-foo")).unwrap();
        std::fs::write(x.d.join("mods/x-foo/0.5"), "").unwrap();
        assert_eq!(x.confirm("x-foo", 'b').await, None);
        let c = x.catalog().await;
        let e = &c["probeError"];
        assert_eq!((&c["errors"], &e["code"], &e["kind"], &e["name"], &e["title"]["ru"]), (&json!({}), &json!("internal"), &json!("install"), &json!("x-foo"), &json!("П")), "{c}");
        assert!(matches!(&crate::log::take_lines()[..], [l] if l.starts_with("E сторонний модуль: ") && l.contains("x-foo/0.5")));
        assert!(x.row("x-foo").await.is_none());
        x.fin().await;
    }

    // Новая версия требует модуля, которого нет: это видно до подтверждения, оно не отклоняется, а
    // модуль встаёт, когда требуемое появилось. Мутации: `missing` — всё из `requires` или запомнен
    // при `probe`; не ждать появления → красный.
    #[tokio::test]
    async fn update_with_missing_requires_wakes_on_install() {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            tree(d, "bb", |_| {});
            vec![third_own(d, "0.4.1", RUN, 'a')]
        })
        .await;
        x.line("mods/x-foo/current/up").await;
        let needs = |x: &Ix, v: &str, c: char, on: &[&str]| {
            x.fetch(&third_archive(&x.d, "x-foo", v, c));
            tree(&x.d, "x-foo", |m| {
                third(m, v);
                m.requires.modules = on.iter().map(|n| name(n)).collect();
            });
        };
        needs(&x, "0.5", 'b', &["aa"]);
        assert_eq!(x.install("x-foo").await, None);
        let p = x.catalog().await["pending"].clone();
        assert_eq!((&p["requires"], &p["missing"]), (&json!({"modules": ["aa"], "kmod": false}), &json!(["aa"])));
        assert_eq!(x.confirm("x-foo", 'b').await, None);
        x.m.sync().await;
        assert_eq!(x.row("x-foo").await.unwrap()["reason"], "нет компонента aa");
        x.fetch(GOT);
        assert_eq!(x.install("aa").await, None);
        x.m.sync().await;
        assert_eq!(x.m.state("x-foo"), Some(ModuleState::Waiting));
        // `/bin/true` из архива не работает, а выходит: `aa` заменён скриптом.
        let _ = x.m.stop("aa").await;
        std::fs::write(x.d.join("run.src"), format!("#!/bin/sh\n{RUN}")).unwrap();
        assert!(std::process::Command::new("install").arg("-m755").arg(x.d.join("run.src")).arg(x.d.join("mods/aa/current/awgm-mod")).status().unwrap().success());
        x.m.start("aa").await.unwrap();
        x.m.ready(&name("aa"), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        x.until("x-foo", ModuleState::Starting).await;
        // Поставленное, пока показанное ждёт, — уже не недостающее.
        needs(&x, "0.6", 'c', &["aa", "bb"]);
        assert_eq!(x.probe(URL).await, None);
        assert_eq!(x.catalog().await["pending"]["missing"], json!(["bb"]));
        x.fetch(GOT);
        assert_eq!(x.install("bb").await, None);
        assert_eq!(x.catalog().await["pending"]["missing"], json!([]));
        x.fin().await;
    }

    // Отмена снимает идущую загрузку: чужой сервер по байту в секунду держал бы все операции до
    // `FETCH_BOUND`. Мутации: ответить, не дождавшись; не снимать → отказ по сроку; отмену
    // записать отказом → красный.
    #[tokio::test(start_paused = true)]
    async fn cancel_stops_probe() {
        let h = hold();
        let mut x = ix(|d| vec![third_own(d, "0.4.1", "exit 0", 'a')]).await;
        for own in [false, true] {
            x.fetch("mkdir \"$dir\"; echo $$ > \"$D/at\"; exec sleep 100000");
            if own { x.inst.install("x-foo").await.unwrap() } else { x.inst.probe(URL).await.unwrap() }
            let pid = x.line("at").await.parse().unwrap();
            assert_eq!(x.call("DELETE", "/api/modules/pending", "").await, (204, Value::Null));
            let v = x.inst.view();
            assert_eq!((alive(pid), v.operation, v.probe_error, v.errors.len(), x.has("mods/.staging")), (false, None, None, 0, false));
            assert!(!crate::log::take_lines().iter().any(|l| l.starts_with("E ")));
        }
        // Операции снова принимаются.
        x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
        while x.tap.try_recv().is_ok() {}
        assert_eq!((x.probe(URL).await, x.pending().is_some()), (None, true));
        drop(h);
        x.fin().await;
    }

    // Отмена застала разбор скачанного. Мутация: не смотреть отмену после загрузки → `pending`, красный.
    #[tokio::test]
    async fn cancel_after_download_shows_nothing() {
        let x = ix(|_| Vec::new()).await;
        // Разбор ждёт манифест, пока его не напишут.
        let got = third_archive(&x.d, "x-foo", "0.4.1", 'a');
        x.fetch(&format!("{got}\nrm \"$dir/manifest.json\"; mkfifo \"$dir/manifest.json\"; echo x > \"$D/at\""));
        x.inst.probe(URL).await.unwrap();
        x.line("at").await;
        let mf = x.d.join("mods/.staging/tree/manifest.json");
        let mut w = spawn_blocking(move || File::options().write(true).open(mf).unwrap()).await.unwrap();
        {
            let c = x.inst.cancel();
            tokio::pin!(c);
            assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(c.as_mut().poll(cx).is_pending())).await);
            std::io::Write::write_all(&mut w, &std::fs::read(x.d.join("tree/x-foo/manifest.json")).unwrap()).unwrap();
            drop(w);
            c.await;
        }
        assert_eq!((x.pending(), x.inst.view().operation, x.has("mods/.staging")), (None, None, false));
        x.fin().await;
    }

    // «Скрыть» стирает только отказ, `DELETE pending` — и его; панели узнают об этом, а пустой запрос молчит.
    // Мутации: `dismiss` стирает `pending` или снимает загрузку; `cancel` без `dismiss`; без инвалидации;
    // инвалидация всегда → красный.
    #[tokio::test]
    async fn dismiss_forgets_only_the_failure() {
        let mut x = ix(|_| Vec::new()).await;
        let (bad, good) = ("echo 'нет ответа' >&2; exit 10", third_archive(&x.d, "x-foo", "0.4.1", 'a'));
        const HIDE: &str = "/api/modules/probe-error";
        for path in [HIDE, "/api/modules/pending"] {
            x.fetch(bad);
            assert!(x.probe(URL).await.is_some());
            while x.tap.try_recv().is_ok() {}
            for told in [1, 0] {
                assert_eq!(x.call("DELETE", path, "").await, (204, Value::Null));
                assert_eq!((x.catalog().await["probeError"].clone(), std::iter::from_fn(|| x.tap.try_recv().ok()).count()), (Value::Null, told), "{path}");
            }
        }
        // Плашка нажата, когда с другого устройства уже качают или скачали другое.
        x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{good}"));
        x.inst.probe(URL).await.unwrap();
        x.line("at").await;
        assert_eq!(x.call("DELETE", HIDE, "").await.0, 204);
        assert_eq!(x.inst.view().operation, Some((None, "probe")));
        x.gate();
        x.finished().await;
        assert_eq!(x.call("DELETE", HIDE, "").await.0, 204);
        assert!(x.pending().is_some() && x.has("mods/.staging/tree/manifest.json"));
        assert_eq!(x.confirm("x-foo", 'a').await, None);
        x.fin().await;
    }

    // B9 и у стороннего: размер известен только после загрузки. Мутации: без проверки → `pending`;
    // сравнить строго или без запаса → красный.
    #[tokio::test]
    async fn probe_keeps_space_reserve() {
        let mut x = ix(|d| vec![third_own(d, "0.4.1", "exit 0", 'a')]).await;
        x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
        let left = |x: &Ix, n: u64| std::fs::write(x.d.join("space.staged"), n.to_string()).unwrap();
        left(&x, disk::SPACE_RESERVE - 1);
        let need = 970 + disk::SPACE_RESERVE;
        let e = x.probe(URL).await.unwrap();
        let f = x.inst.view().probe_error.unwrap();
        assert_eq!((f.kind, f.name, f.title.map(|t| t.ru)), ("probe", Some(name("x-foo")), Some("П".into())));
        assert_eq!((e.code, e.details), (Code::NoSpace, Some(json!({"need": need, "have": 900 + disk::SPACE_RESERVE - 1}))));
        assert_eq!((x.pending(), x.has("mods/.staging"), x.link("x-foo").as_deref()), (None, false, Some("0.4.1")));
        left(&x, disk::SPACE_RESERVE);
        assert_eq!((x.probe(URL).await, x.pending().is_some()), (None, true));
        x.fin().await;
    }

    // Q15: обновление ядра сторонний не трогает. Мутация: не смотреть архив в каталоге → отказ
    // «модуля нет», красный.
    #[tokio::test]
    async fn core_update_skips_third_party() {
        let mut x = ux(&[("aa", &[])], |d| vec![stale(d, "aa"), third_own(d, "0.4.1", RUN, 'a')]).await;
        x.line("mods/x-foo/current/up").await;
        let pid = x.m.pid("x-foo");
        assert_eq!(x.done("aa").await, None);
        assert_eq!((x.fetched(), x.inst.view().errors.len(), x.m.pid("x-foo")), (vec!["aa".to_owned()], 0, pid));
        x.fresh("aa");
        x.fin().await;
    }

    // Остановка ядра снимает скачивание стороннего. Мутация: `.staging` не убирается → красный.
    #[tokio::test]
    async fn probe_shutdown_leaves_nothing() {
        let x = ix(|_| Vec::new()).await;
        x.fetch("mkdir \"$dir\"; echo $$ > \"$D/at\"; exec sleep 1000");
        x.inst.probe(URL).await.unwrap();
        let pid = x.line("at").await.parse().unwrap();
        x.inst.clone().shutdown().await;
        assert_eq!((alive(pid), x.ls("mods").len(), x.inst.probe(URL).await), (false, 0, Err(Refused::Closed)));
        x.inst.cancel().await;
        x.m.shutdown().await;
    }

    // П12. Мутация: без отказа → каталог модуля из флага подменён, красный.
    #[cfg(feature = "dev")]
    #[tokio::test]
    async fn third_party_flag_module_409() {
        let mut x = ix(|d| {
            let Found::Ok(i) = third_own(d, "0.4.1", "exit 0", 'a') else { unreachable!() };
            vec![Found::Ok(Installed { source: Source::Flag, ..i })]
        })
        .await;
        assert_eq!(x.inst.install("x-foo").await, Err(FLAG));
        x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
        assert_eq!(x.probe(URL).await, None);
        let (s, v) = x.call("POST", "/api/modules/confirm", &json!({"sha256": sha('b')}).to_string()).await;
        assert_eq!((s, &v["message"]), (409, &json!("компонент задан флагом --module: не ставится и не снимается")));
        assert_eq!(x.link("x-foo").as_deref(), Some("0.4.1"));
        x.fin().await;
    }
}
