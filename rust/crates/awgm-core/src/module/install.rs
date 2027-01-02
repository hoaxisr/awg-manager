//! Установщик модулей (installer.md B5–B22): одна операция на всё ядро. Отказ до начала —
//! сразу в ответе; сама операция — в задаче, обрыв HTTP-клиента её не трогает, а её отказ лежит
//! в `View` под именем модуля. Качает, сверяет и распаковывает `awgm-fetch` (B7): сеть, zstd и
//! запись исполняемых файлов — не в ядре. Сторонний модуль (Q10, Q13) ставится в два шага: `probe`
//! скачивает и показывает, `confirm` ставит показанное.

mod types;
mod check;
mod download;
mod apply;
mod remove;
mod replace;
mod api;
mod reserve;
mod upload;

pub use types::*;
pub use reserve::Reserved;
pub use upload::Upload;
use check::*;
use download::*;
pub(crate) use check::offer;
pub use download::{fetch_exit, fetch_overdue};
use apply::*;
use remove::*;
use replace::*;
use upload::ProbeSource;
pub use remove::{remove_all, unmark_all};
pub(crate) use remove::unremoved;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use awgm_proto::catalog::{Archive, Catalog};
use awgm_proto::error::Code;
use awgm_proto::fetch::{self, Progress};
use awgm_proto::manifest::{L10n, Manifest, Misfit};
use awgm_proto::opkg::compare_versions;
use awgm_proto::name::ModuleName;
use serde::{Deserialize, Serialize};
use serde_json::Value;
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::sync::{mpsc, oneshot, watch};
use tokio::task::{JoinHandle, spawn_blocking};

use super::exclusive::Exclusive;
use super::ports::Ports;
use super::publications::Publications;
use super::unrestored::Unrestored;
use crate::grant::{self, Granted};
use super::sup::{self, STDERR_LINE_MAX};
use super::{ActionError, Claim, HookError, ModuleInfo, Modules, Source, data_path, disk, lock};
use crate::bus::{Bus, Event, Resource};
use crate::coresock::{guest_error, port_refused};
use crate::http::{action_error, dependents, no_space, refused};
use crate::log;
use crate::ndms::facade::{Ndms, Unremoved};
use crate::ndms::write::escape;
use crate::tunnel::guest::Guests;
use crate::update::{Listing, Via};

/// Срок `awgm-fetch` на один модуль (П7): 64 МиБ на 100 КБ/с — 11 минут.
pub const FETCH_BOUND: Duration = Duration::from_secs(20 * 60);

/// Пределы стороннего архива (В5): заявленных размеров у него нет.
pub const THIRD_ARCHIVE_MAX: u64 = 64 << 20;
pub const THIRD_UNPACKED_MAX: u64 = 128 << 20;

pub struct Cfg {
    /// Каталог модулей.
    pub modules: PathBuf,
    /// Каталог хуков NDM.
    pub ndm: PathBuf,
    /// Файлы настроек модулей.
    pub data: PathBuf,
    /// Помощник `awgm-fetch`.
    pub fetch: PathBuf,
    pub space: Space,
}

pub struct Ctx {
    pub cfg: Cfg,
    /// Список компонентов идущей операции: пока она идёт, новый её не касается.
    pub catalog: Arc<Catalog>,
    pub modules: Modules,
    pub exclusive: Exclusive,
    pub ports: Ports,
    pub publications: Publications,
    pub guests: Guests,
    pub unrestored: Unrestored,
    pub ndms: Ndms,
    pub bus: Bus,
    /// «Скачивать через»; `None` — у `cleanup`: он только снимает.
    pub via: Option<Via>,
}

enum Op {
    /// Со списком, по которому её приняли.
    Install(ModuleName, Arc<Catalog>),
    Uninstall { name: ModuleName, settings: Settings, force: bool },
    /// `name` — обновление установленного по его ссылке (Q15).
    Probe { source: ProbeSource, name: Option<ModuleName>, stop: watch::Receiver<()> },
    /// С именем прежнего движка, который он заменяет.
    Confirm(Pending, Option<ModuleName>),
    /// Набор: удаления, затем установки (П3); `stop` закрыт — его прервали или ядро останавливается.
    Apply { todo: Vec<Todo>, catalog: Arc<Catalog>, stop: watch::Receiver<()> },
    /// Стереть файлы неподтверждённого: в `View` его уже нет. Через очередь, чтобы не задеть файлы
    /// следующего `probe`; операцией не считается. Ответ — когда файлов нет.
    Cancel(oneshot::Sender<()>),
    /// Повод обновить модули: заявка, новый список или появившийся путь загрузок. В очередь не ставится.
    Update,
}

/// Очередь задачи и снимок `View`.
#[derive(Clone)]
pub struct Installer(Arc<Inner>);

struct Inner {
    modules: Modules,
    bus: Bus,
    listing: watch::Receiver<Listing>,
    /// Каталог модулей.
    root: PathBuf,
    space: Space,
    /// Сколько раз просили обновить всё (`update`); повод без просьбы числа не меняет.
    want: watch::Sender<u64>,
    view: Arc<Mutex<View>>,
    /// `None` — `shutdown` вызван. Берётся раньше `view`.
    hand: Mutex<Option<Hand>>,
}

struct Hand {
    tx: mpsc::UnboundedSender<Op>,
    /// Брошен — `awgm-fetch` снят, операции в `Reserved` просят закончить.
    stop: watch::Sender<()>,
    /// То же для последнего `probe`: его снимает и `cancel`.
    probe: Option<watch::Sender<()>>,
    /// Последний `Reserved` освобождён: приёма файла ждёт `cancel`, любого — `shutdown`.
    reserved: Option<oneshot::Receiver<()>>,
    /// То же для последнего набора: брошен (`abort`) — скачивание снято, следующие шаги не начинаются.
    apply: Option<watch::Sender<()>>,
    task: JoinHandle<()>,
}

pub(super) fn changed(reason: &str) -> Event {
    Event::Invalidated { resource: Resource::Modules.into(), reason: reason.to_owned() }
}

/// Установщик. Старт ядра — первый повод обновить модули (B18); `listed` — `Updates::listed`: список, полученный
/// раньше этого вызова, — тоже повод.
pub fn spawn(ctx: Ctx, listing: watch::Receiver<Listing>, mut listed: watch::Receiver<u64>) -> Installer {
    listed.mark_changed();
    launch(ctx, listing, listed)
}

fn launch(ctx: Ctx, listing: watch::Receiver<Listing>, listed: watch::Receiver<u64>) -> Installer {
    let view = Arc::new(Mutex::new(View { id: first_id(), ..View::default() }));
    let (tx, rx) = mpsc::unbounded_channel();
    let (halt, stop) = watch::channel(());
    let (want, wanted) = watch::channel(0);
    let (modules, bus) = (ctx.modules.clone(), ctx.bus.clone());
    let (root, space) = (ctx.cfg.modules.clone(), ctx.cfg.space);
    let task = tokio::spawn(run(ctx, view.clone(), rx, stop, wanted, listing.clone(), listed));
    Installer(Arc::new(Inner { modules, bus, listing, root, space, want, view, hand: Mutex::new(Some(Hand { tx, stop: halt, probe: None, reserved: None, apply: None, task })) }))
}

/// Очередь закрыта (`shutdown`) — задача кончается после начатой операции. `want` и `listed` —
/// поводы обновить модули: пришедшие во время операции ждут её конца и дают один проход (П15).
/// Операция пользователя — раньше прохода: она уже принята.
async fn run(
    mut ctx: Ctx,
    view: Arc<Mutex<View>>,
    mut rx: mpsc::UnboundedReceiver<Op>,
    mut stop: watch::Receiver<()>,
    mut want: watch::Receiver<u64>,
    listing: watch::Receiver<Listing>,
    mut listed: watch::Receiver<u64>,
) {
    // Исполненные просьбы обновить всё.
    let mut served = 0;
    loop {
        let op = tokio::select! {
            biased;
            op = rx.recv() => op,
            Ok(()) = want.changed() => Some(Op::Update),
            Ok(()) = listed.changed() => Some(Op::Update),
        };
        let Some(op) = op else { return };
        match op {
            Op::Install(name, catalog) => {
                ctx.catalog = catalog;
                if let Err((name, e)) = install_all(&ctx, &view, &name, &mut stop).await
                    && !cut(&e, &stop)
                {
                    fail(&view, None, "установка", name, e);
                }
            }
            Op::Uninstall { name, settings, force } => {
                if let Err(e) = uninstall(&ctx, &view, &name, settings, force, None).await
                    && !cut(&e, &stop)
                {
                    fail(&view, Some(settings), "удаление", name, e);
                }
            }
            Op::Apply { todo, catalog, stop: mut own } => {
                ctx.catalog = catalog;
                apply_all(&ctx, &view, todo, &mut own, &stop).await;
            }
            Op::Probe { source, name, mut stop } => {
                ctx.bus.publish(changed("probe"));
                match probe(&ctx, source, name.as_ref(), &mut stop).await {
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
            Op::Confirm(p, old) => {
                ctx.bus.publish(changed("install"));
                let m = p.manifest.clone();
                if let Err(error) = confirm(&ctx, &view, p, old.as_ref(), &stop).await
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
                let asked = *want.borrow_and_update();
                listed.mark_unchanged();
                ctx.catalog = listing.borrow().catalog.clone();
                let todo = outdated(&ctx, asked != served).await;
                let Some(first) = todo.first() else {
                    served = asked;
                    continue;
                };
                {
                    let mut v = lock(&view);
                    if v.operation.is_some() {
                        // Принята, пока читался диск, или слот занят не очередью: сначала она.
                        v.due = true;
                        continue;
                    }
                    v.begin(first, "install");
                }
                served = asked;
                update_all(&ctx, &view, todo, &mut stop).await;
            }
        }
        if lock(&view).end() {
            want.mark_changed();
        }
        ctx.bus.publish(changed("finished"));
    }
}

#[cfg(test)]
mod tests {
    mod fixtures;
    mod adopted;
    mod uninstall;
    mod uninstall_failures;
    mod install;
    mod reinstall;
    mod space;
    mod update;
    mod versions;
    mod apply;
    mod abort;
    mod probe;
    mod probe_file;
    mod reserve;
    mod confirm;
    mod replace;
    mod resume;
    mod via;
    mod light;
    mod listing;
    use uninstall_failures::*;
    use install::*;
    use reinstall::*;
    use apply::*;
    use abort::*;
    use probe::*;
    use fixtures::*;
    use super::*;
    use crate::bus::SubKind;
    use crate::http::{self, App};
    use crate::module::sup::STOP_BOUND;
    use crate::module::exclusive::{Refusal, tests::service_at};
    use crate::module::sup::tests::{alive, edit, hold, module, wait_dead, with_hook};
    use crate::module::{Boot, Found, Installed, Paths, Registry};
    use crate::ndms::forms;
    use crate::ndms::hooks::{HOOKS_CAP, Hook};
    use crate::testutil::{FakeNdms, Reply, TmpDir};
    use crate::tunnel::supervisor;
    use crate::tunnel::world::{World, test_world};
    use awgm_devkit::{executable, fifo, soon as within};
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
}
