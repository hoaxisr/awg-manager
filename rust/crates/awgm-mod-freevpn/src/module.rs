//! Жизненный цикл модуля `freevpn` (MODULES.md §4):
//! данные → сокет → `/events` → сведение под `op_lock` → `/ready` → цикл чтения событий
//! (без блокировки на `op_lock`, п. 5) и фоновое снятие регистраций Cloudflare после `ready`.

use std::collections::BTreeSet;
use std::fmt::Display;
use std::future::Future;
use std::os::unix::fs::PermissionsExt;
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use awgm_proto::core::{Core, CoreError};
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use tokio::net::UnixListener;
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::api::{self, St};
use crate::data::{DATA_SCHEMA_VERSION, ModuleData};
use crate::error::FreeVpnError;
use crate::fetch::{FetchClient, FetchRoute};
use crate::log;
use crate::runtime::{self, SnapshotDir};
use crate::warp::{TunnelAccount, WarpAccount};
use crate::warp_http;

pub const NAME: &str = "freevpn";

/// Задача снятия регистраций у Cloudflare: запускается только после `POST /ready`,
/// работает вне `op_lock`, вне цикла событий и берёт актуальный маршрут из `config.warpApiRoute` (п. 4).
struct RetireQueue {
    task: Option<JoinHandle<()>>,
}

impl RetireQueue {
    fn new() -> Self {
        Self { task: None }
    }

    fn start(&mut self, st: St) {
        let (tx, mut rx) = mpsc::unbounded_channel::<WarpAccount>();
        st.set_retire_tx(Some(tx));
        let task = tokio::spawn(async move {
            while let Some(acct) = rx.recv().await {
                let route = st
                    .data()
                    .config
                    .warp_api_route
                    .as_ref()
                    .map(FetchRoute::to_tuple);
                if let Err(err) = warp_http::retire_account(&st.fetch, &acct, route).await {
                    log::warn(format_args!(
                        "регистрация WARP не снята удалённо: {}",
                        err.short_reason()
                    ));
                }
            }
        });
        self.task = Some(task);
    }

    async fn shutdown(mut self) {
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
}

enum EventJob {
    Converge(&'static str),
    TunnelDeleted(String),
}

pub fn entry() -> ! {
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("рантайм tokio");
    let code = rt.block_on(async {
        let mut term = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("обработчик SIGTERM");
        let mut int = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::interrupt())
            .expect("обработчик SIGINT");
        run(|k| std::env::var(k).ok(), async move {
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
            }
        })
        .await
    });
    std::process::exit(code.into());
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let store = match awgm_store::load::<ModuleData>(env.data_file.clone(), DATA_SCHEMA_VERSION, |w| {
        log::warn(w)
    }) {
        Ok(s) => s,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let listener = match bind(&env.module_sock) {
        Ok(l) => l,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let module_name = match NAME.parse() {
        Ok(n) => n,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let core = Core::from_env(&env, module_name);
    let ready = Arc::new(AtomicBool::new(false));
    let (stop_tx, stop_rx) = watch::channel(false);
    let fetch = FetchClient::new(env.fetch.clone(), Some(stop_rx));
    let st = St::new(store, core.clone(), ready.clone(), fetch);
    let (ops_tx, mut ops_rx) = mpsc::channel::<()>(1);
    st.set_op_tx(Some(ops_tx));

    let app = api::router(st.clone());
    let (down, down_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let shutdown = async {
            let _ = down_rx.await;
        };
        if let Err(e) = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown)
            .await
        {
            log::error(format_args!("сокет модуля: {e}"));
        }
    });

    let mut retire_queue = RetireQueue::new();
    let mut event_worker: Option<JoinHandle<()>> = None;
    let code = tokio::select! {
        () = stop => exit::OK,
        c = lifecycle(&core, &st, &mut retire_queue, &mut event_worker) => c,
    };
    ready.store(false, Ordering::SeqCst);
    let _ = stop_tx.send(true);
    let _ = down.send(());
    let _ = server.await;
    if let Some(worker) = event_worker.take() {
        let _ = worker.await;
    }
    st.set_op_tx(None);
    let _ = ops_rx.recv().await;
    let _drain_op = st.op_lock.lock().await;
    drop(_drain_op);
    st.set_retire_tx(None);
    retire_queue.shutdown().await;
    code
}

fn fail(code: u8, e: impl Display) -> u8 {
    log::error(e);
    code
}

/// Сводит незавершённое создание `pending_create` со снимком ядра по `createdBy` и `!owned` (п. 2).
/// Возвращает брошенный временный аккаунт (если туннель так и не был создан).
pub(crate) fn reconcile_pending_create(
    d: &mut ModuleData,
    snapshot: &SnapshotDir,
) -> Vec<WarpAccount> {
    let Some(pending) = d.pending_create.take() else {
        return Vec::new();
    };
    let mut known_owned: BTreeSet<String> = d.owned.iter().cloned().collect();
    for ta in &d.tunnel_accounts {
        known_owned.insert(ta.tunnel_id.clone());
    }
    if let Some(found) = snapshot.find_created_tunnel(&known_owned) {
        d.mark_owned(found.id.clone());
        let already = d
            .tunnel_accounts
            .iter()
            .any(|ta| ta.tunnel_mode == found.mode && ta.tunnel_id == found.id);
        if !already {
            d.tunnel_accounts.push(TunnelAccount {
                tunnel_mode: found.mode,
                tunnel_id: found.id,
                account: pending.account,
            });
        }
        Vec::new()
    } else if pending.temp_created && pending.account.can_retire_remotely() {
        vec![pending.account]
    } else {
        Vec::new()
    }
}

/// Сводит `owned`/`tunnel_accounts`/`pending_create` с `GET /tunnels` под `op_lock`.
///
/// Запросы к Cloudflare здесь не выполняются: возвращённый список аккаунтов передаётся
/// фоновой задаче снятия регистраций уже после освобождения `op_lock` и после `ready`.
async fn converge(core: &Core, st: &St) -> Result<Vec<WarpAccount>, FreeVpnError> {
    let _guard = st.op_lock.lock().await;
    let data = st.data();
    let snapshot = runtime::snapshot(core, &data).await?;
    let alive: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
    let core_owned = snapshot.owned_by_core_ids();

    let apply_converge = move |d: &mut ModuleData| -> Vec<WarpAccount> {
        let mut to_retire = reconcile_pending_create(d, &snapshot);
        for id in &core_owned {
            d.mark_owned(id.clone());
        }
        to_retire.extend(d.reconcile_owned(&alive));
        to_retire
    };

    let mut preview = data.clone();
    let _ = apply_converge(&mut preview);
    if preview == data {
        return Ok(Vec::new());
    }

    st.update(move |d| Ok(apply_converge(d))).await
}

/// Обрабатывает `tunnel.deleted` под `op_lock` и возвращает аккаунты к снятию регистрации.
async fn handle_tunnel_deleted(st: &St, tunnel_id: String) -> Result<Vec<WarpAccount>, FreeVpnError> {
    let _guard = st.op_lock.lock().await;
    let (_changed, retired) = st
        .update(move |d| Ok(d.remove_deleted_tunnel(&tunnel_id)))
        .await?;
    Ok(retired)
}

async fn run_event_worker(core: Core, st: St, mut ev_rx: mpsc::UnboundedReceiver<EventJob>) {
    while let Some(mut job) = ev_rx.recv().await {
        loop {
            match job {
                EventJob::Converge(mut reason) => {
                    let mut next_job = None;
                    while let Ok(more) = ev_rx.try_recv() {
                        match more {
                            EventJob::Converge(r) => reason = r,
                            other => {
                                next_job = Some(other);
                                break;
                            }
                        }
                    }
                    match converge(&core, &st).await {
                        Ok(retired) => {
                            for acct in retired {
                                st.enqueue_retire(acct);
                            }
                        }
                        Err(e) => log::warn(format_args!("сведение с ядром ({reason}): {e}")),
                    }
                    st.publish(reason).await;
                    match next_job {
                        Some(n) => job = n,
                        None => break,
                    }
                }
                EventJob::TunnelDeleted(id) => {
                    match handle_tunnel_deleted(&st, id.clone()).await {
                        Ok(retired) => {
                            for acct in retired {
                                st.enqueue_retire(acct);
                            }
                            st.publish("tunnel_deleted").await;
                        }
                        Err(e) => {
                            log::warn(format_args!("туннель {id} не удалён из данных: {e}"))
                        }
                    }
                    break;
                }
            }
        }
    }
}

async fn lifecycle(
    core: &Core,
    st: &St,
    retire_queue: &mut RetireQueue,
    event_worker: &mut Option<JoinHandle<()>>,
) -> u8 {
    let mut events = match core.events().await {
        Ok(ev) => ev,
        Err(gone) => return fail(exit::CORE_GONE, gone),
    };
    loop {
        match events.next().await {
            Ok(CoreEvent::Connected { .. }) => break,
            Ok(_) => {}
            Err(gone) => return fail(exit::CORE_GONE, gone),
        }
    }
    let startup_retired = match converge(core, st).await {
        Ok(retired) => retired,
        Err(e) => {
            let code = if matches!(e, FreeVpnError::Storage(_)) {
                exit::CONFIG
            } else {
                exit::CORE_GONE
            };
            return fail(code, format_args!("сведение с ядром не удалось: {e}"));
        }
    };

    st.ready.store(true, Ordering::SeqCst);
    if let Err(e) = core.ready().await {
        st.ready.store(false, Ordering::SeqCst);
        let code = match e {
            CoreError::Api { status: 409, .. } => exit::CONFIG,
            _ => exit::CORE_GONE,
        };
        return fail(code, format_args!("ready: {e}"));
    }
    log::info("готов");

    // Фоновое снятие регистраций запускается строго после `POST /ready`.
    retire_queue.start(st.clone());
    for acct in startup_retired {
        st.enqueue_retire(acct);
    }
    st.publish("ready").await;

    // П. 5: обработка `converge` и `tunnel.deleted` вынесена из цикла чтения `/events`.
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<EventJob>();
    *event_worker = Some(tokio::spawn(run_event_worker(
        core.clone(),
        st.clone(),
        ev_rx,
    )));

    loop {
        match events.next().await {
            Ok(CoreEvent::Connected { .. }) => {
                let _ = ev_tx.send(EventJob::Converge("connected"));
            }
            Ok(CoreEvent::TunnelChanged { .. }) => {
                let _ = ev_tx.send(EventJob::Converge("tunnel_changed"));
            }
            Ok(CoreEvent::TunnelDeleted { id }) => {
                let _ = ev_tx.send(EventJob::TunnelDeleted(id.to_string()));
            }
            Ok(_) => {}
            Err(gone) => return fail(exit::CORE_GONE, gone),
        }
    }
}

fn bind(path: &Path) -> Result<UnixListener, String> {
    let err = |e: std::io::Error| format!("{}: {e}", path.display());
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != std::io::ErrorKind::NotFound => return Err(err(e)),
        _ => {}
    }
    let l = UnixListener::bind(path).map_err(err)?;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o600)).map_err(err)?;
    Ok(l)
}
