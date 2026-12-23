//! Жизненный цикл модуля `freevpn` (MODULES.md §4):
//! данные → сокет → `/events` → сведение под `op_lock` → `/ready` → цикл событий и
//! фоновое снятие регистраций Cloudflare вне `op_lock`, после `ready` и вне цикла событий.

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
use crate::data::{DATA_SCHEMA_VERSION, ModuleData, PENDING_CREATE_PREFIX, PendingOpKind};
use crate::error::FreeVpnError;
use crate::fetch::{FetchClient, FetchRoute};
use crate::log;
use crate::runtime;
use crate::warp::{self, TunnelAccount, WarpAccount};
use crate::warp_http;

pub const NAME: &str = "freevpn";

/// Задача снятия регистраций у Cloudflare: запускается только после `POST /ready`,
/// работает вне `op_lock` и не блокирует цикл чтения `/events`.
type RetireItem = (WarpAccount, Option<(String, Vec<String>)>);

struct RetireQueue {
    tx: Option<mpsc::UnboundedSender<RetireItem>>,
    task: Option<JoinHandle<()>>,
}

impl RetireQueue {
    fn new() -> Self {
        Self {
            tx: None,
            task: None,
        }
    }

    fn start(&mut self, fetch: FetchClient) {
        let (tx, mut rx) = mpsc::unbounded_channel::<RetireItem>();
        let task = tokio::spawn(async move {
            while let Some((acct, default_route)) = rx.recv().await {
                let route = acct
                    .api_route
                    .as_ref()
                    .map(FetchRoute::to_tuple)
                    .or(default_route);
                if let Err(err) = warp_http::retire_account(&fetch, &acct, route).await {
                    log::warn(format_args!(
                        "регистрация WARP не снята удалённо: {}",
                        err.short_reason()
                    ));
                }
            }
        });
        self.tx = Some(tx);
        self.task = Some(task);
    }

    fn enqueue(&self, accounts: Vec<WarpAccount>, default_route: Option<(String, Vec<String>)>) {
        let Some(tx) = &self.tx else {
            return;
        };
        for acct in accounts {
            let _ = tx.send((acct, default_route.clone()));
        }
    }

    async fn shutdown(mut self) {
        drop(self.tx.take());
        if let Some(task) = self.task.take() {
            let _ = task.await;
        }
    }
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
    let code = tokio::select! {
        () = stop => exit::OK,
        c = lifecycle(&core, &st, &mut retire_queue) => c,
    };
    ready.store(false, Ordering::SeqCst);
    let _ = stop_tx.send(true);
    let _ = down.send(());
    retire_queue.shutdown().await;
    let _ = server.await;
    code
}

fn fail(code: u8, e: impl Display) -> u8 {
    log::error(e);
    code
}

/// Итог сведения состояния с ядром (под `op_lock`, без сетевых запросов к Cloudflare).
pub struct ConvergeOutcome {
    pub changed: bool,
    pub retired: Vec<WarpAccount>,
    pub default_route: Option<(String, Vec<String>)>,
}

/// Сводит `owned`/`tunnel_accounts`/`pending_ops` с `GET /tunnels` под `op_lock` (п. 1, п. 2).
///
/// Запросы к Cloudflare здесь не выполняются: возвращённый список `retired` передаётся
/// фоновой задаче снятия регистраций уже после освобождения `op_lock` и после `ready`.
pub async fn converge(core: &Core, st: &St) -> Result<ConvergeOutcome, FreeVpnError> {
    let _guard = st.op_lock.lock().await;
    let data = st.data();
    let default_route = data.config.warp_api_route.as_ref().map(FetchRoute::to_tuple);
    let snapshot = runtime::snapshot(core, &data).await?;
    let alive: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
    let core_owned = snapshot.owned_by_core_ids();

    let mut known_owned: BTreeSet<String> = data.owned.iter().cloned().collect();
    for ta in &data.tunnel_accounts {
        known_owned.insert(ta.tunnel_id.clone());
    }
    let mut promoted_creates = Vec::new();
    let mut abandoned_creates = Vec::new();
    let mut data_for_swap_recovery = data.clone();
    data_for_swap_recovery
        .pending_ops
        .retain(|op| !op.target_id.starts_with(PENDING_CREATE_PREFIX));

    for op in &data.pending_ops {
        if !op.target_id.starts_with(PENDING_CREATE_PREFIX)
            || op.kind != PendingOpKind::WarpCreate
        {
            continue;
        }
        if let Some(found) = snapshot.find_created_tunnel(
            op.target_mode,
            &op.target_name,
            &op.target_endpoint,
            &op.target_peer_public_key,
            &known_owned,
        ) {
            known_owned.insert(found.id.clone());
            promoted_creates.push((op.clone(), found));
        } else {
            abandoned_creates.push(op.clone());
        }
    }

    let plan = warp::recover_pending_ops(&data_for_swap_recovery, &snapshot);

    let apply_converge = move |d: &mut ModuleData| -> Vec<WarpAccount> {
        let mut to_retire = Vec::new();
        for (op, found) in &promoted_creates {
            d.mark_owned(found.id.clone());
            if let Some(pending_acct) = d.take_pending_create_account(&op.target_id) {
                let already = d
                    .tunnel_accounts
                    .iter()
                    .any(|ta| ta.tunnel_mode == found.mode && ta.tunnel_id == found.id);
                if !already {
                    d.tunnel_accounts.push(TunnelAccount {
                        tunnel_mode: found.mode,
                        tunnel_id: found.id.clone(),
                        account: pending_acct.account,
                    });
                }
            }
            d.clear_matching_pending_op(op);
        }
        for op in &abandoned_creates {
            if let Some(pending_acct) = d.take_pending_create_account(&op.target_id)
                && pending_acct.temp_created
                && pending_acct.account.can_retire_remotely()
            {
                to_retire.push(pending_acct.account);
            }
            d.clear_matching_pending_op(op);
        }
        for id in &core_owned {
            d.mark_owned(id.clone());
        }
        plan.apply_to_data(d);
        // П. 2: не теряем аккаунты удалённых туннелей из reconcile_owned.
        let reconciled_retired = d.reconcile_owned(&alive);
        to_retire.extend(reconciled_retired);
        to_retire
    };

    let mut preview = data.clone();
    let _ = apply_converge(&mut preview);
    if preview == data {
        return Ok(ConvergeOutcome {
            changed: false,
            retired: Vec::new(),
            default_route,
        });
    }

    let retired = st.update(move |d| Ok(apply_converge(d))).await?;
    Ok(ConvergeOutcome {
        changed: true,
        retired,
        default_route,
    })
}

/// Обрабатывает `tunnel.deleted` под `op_lock` и возвращает аккаунты к снятию регистрации (п. 1, п. 2).
async fn handle_tunnel_deleted(
    st: &St,
    tunnel_id: String,
) -> Result<(bool, Vec<WarpAccount>, Option<(String, Vec<String>)>), FreeVpnError> {
    let _guard = st.op_lock.lock().await;
    let default_route = st
        .data()
        .config
        .warp_api_route
        .as_ref()
        .map(FetchRoute::to_tuple);
    let (changed, retired) = st
        .update(move |d| Ok(d.remove_deleted_tunnel(&tunnel_id)))
        .await?;
    Ok((changed, retired, default_route))
}

async fn lifecycle(core: &Core, st: &St, retire_queue: &mut RetireQueue) -> u8 {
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
    let startup_converge = match converge(core, st).await {
        Ok(outcome) => outcome,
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

    // П. 1: фоновое снятие регистраций запускается строго после `POST /ready`.
    retire_queue.start(st.fetch.clone());
    if !startup_converge.retired.is_empty() {
        retire_queue.enqueue(startup_converge.retired, startup_converge.default_route);
    }
    st.publish("ready").await;

    loop {
        match events.next().await {
            Ok(CoreEvent::Connected { .. }) => {
                match converge(core, st).await {
                    Ok(outcome) => {
                        if !outcome.retired.is_empty() {
                            retire_queue.enqueue(outcome.retired, outcome.default_route);
                        }
                    }
                    Err(e) => log::warn(format_args!("сведение после переподключения: {e}")),
                }
                st.publish("connected").await;
            }
            Ok(CoreEvent::TunnelChanged { id }) => {
                match converge(core, st).await {
                    Ok(outcome) => {
                        if !outcome.retired.is_empty() {
                            retire_queue.enqueue(outcome.retired, outcome.default_route);
                        }
                    }
                    Err(e) => log::warn(format_args!("туннель {id} не перечитан: {e}")),
                }
                st.publish("tunnel_changed").await;
            }
            Ok(CoreEvent::TunnelDeleted { id }) => {
                match handle_tunnel_deleted(st, id.to_string()).await {
                    Ok((_changed, retired, default_route)) => {
                        if !retired.is_empty() {
                            retire_queue.enqueue(retired, default_route);
                        }
                        st.publish("tunnel_deleted").await;
                    }
                    Err(e) => log::warn(format_args!("туннель {id} не удалён из данных: {e}")),
                }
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
