//! Жизненный цикл модуля `freevpn` (MODULES.md §4):
//! данные → сокет → `/events` → сведение под `op_lock` → `/ready` → цикл чтения событий
//! (без блокировки на `op_lock`) и фоновое снятие регистраций Cloudflare после `ready`.

use std::collections::BTreeSet;
use std::convert::Infallible;
use std::future::Future;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use awgm_proto::check::CheckEvent;
use awgm_proto::core::Core;
use awgm_proto::env::Env;
use awgm_proto::events::CoreEvent;
use awgm_proto::exit;
use awgm_proto::start::{self, bind, fail, serve};
use tokio::sync::{mpsc, watch};
use tokio::task::JoinHandle;

use crate::api::{self, Route, St};
use crate::autoswap::{self, Signal};
use crate::data::{DATA_SCHEMA_VERSION, ModuleData, Place};
use crate::error::FreeVpnError;
use crate::fetch::FetchClient;
use crate::get_warp::{WAITS, Waits};
use crate::log;
use crate::runtime::{self, IfaceIpv4, SnapshotDir};
use crate::scanner_exec::ScannerRuntime;
use crate::warp::{self, TunnelAccount};

pub const NAME: &str = "freevpn";

/// Снятие регистраций у Cloudflare: по сигналу проходит весь `pending_retire` с диска. Работает
/// после `POST /ready`, вне `op_lock` и вне цикла событий; сигнал несёт маршрут запроса, без него
/// берётся `config.warpApiRoute`.
///
/// Регистрация, чьим ключом пользуется живой туннель ядра — свой или чужой, — остаётся в
/// `pending_retire`: её снятие оборвало бы этот туннель. Проход идёт долго, поэтому туннели
/// читаются перед каждым `DELETE`. Туннель удалят — разбудит `tunnel.deleted`.
async fn run_retire_worker(st: St, mut wake: mpsc::UnboundedReceiver<Route>) {
    while let Some(mut route) = wake.recv().await {
        // Накопившиеся сигналы — один проход: он всё равно идёт по всему `pending_retire`, и пачка
        // `tunnel.deleted` не умножает `DELETE`. Маршрут — последний указанный.
        while let Ok(more) = wake.try_recv() {
            route = more.or(route);
        }
        let mut holders = BTreeSet::new();
        let ids: Vec<String> = st.data().pending_retire.iter().map(|a| a.id.clone()).collect();
        for id in ids {
            if st.fetch.is_stopped() {
                break;
            }
            let data = st.data();
            let snapshot = match st.snapshot(&data).await {
                Ok(s) => s,
                Err(e) => {
                    log::warn(format_args!(
                        "регистрации WARP не сняты, остаются в pendingRetire: {e}"
                    ));
                    break;
                }
            };
            // Запись — свежая: за проход её могли вернуть импортом и сменить ей ключ.
            let Some(acct) = st.data().pending_retire.into_iter().find(|a| a.id == id) else {
                continue;
            };
            let owners = warp::key_owners_in_list(
                snapshot.tunnels(),
                &data.tunnel_accounts,
                &acct.public_key,
            );
            if owners.is_empty() && !st.scanner.is_key_protected(&acct.public_key) {
                if st.retire_pending_account(&acct, route.clone()).await {
                    st.publish("account_retired").await;
                }
            } else if !owners.is_empty() {
                holders.extend(owners.into_iter().map(|t| t.name));
            }
        }
        if !holders.is_empty() {
            let names: Vec<String> = holders.into_iter().collect();
            log::info(format_args!(
                "регистрации WARP не сняты: их ключами пользуются туннели: {}",
                names.join(", ")
            ));
        }
    }
}

enum EventJob {
    Converge(&'static str),
    TunnelDeleted(String),
}

/// Модуль от чтения окружения до выхода; результат — код выхода (MODULES.md §4).
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    run_with(get, stop, Arc::new(runtime::iface_ipv4), WAITS).await
}

/// `run` с другим источником адресов интерфейсов (тест не зависит от адресов машины) и сроком
/// проверки связи.
pub async fn run_with(
    get: impl Fn(&str) -> Option<String>,
    stop: impl Future<Output = ()>,
    iface_ipv4: IfaceIpv4,
    waits: Waits,
) -> u8 {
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
    let core = Core::from_env(&env, NAME.parse().expect("имя модуля годно"));
    let ready = Arc::new(AtomicBool::new(false));
    let viewers = Arc::new(AtomicBool::new(false));
    let (stop_tx, stop_rx) = watch::channel(false);
    let fetch = FetchClient::new(env.fetch.clone(), Some(stop_rx));
    let scanner = ScannerRuntime::new(env.module_dir.clone());
    let st = St::with_runtime(store, core.clone(), ready.clone(), fetch, viewers, scanner)
        .with_iface_ipv4(iface_ipv4)
        .with_waits(waits);
    let (ops_tx, mut ops_rx) = mpsc::channel::<()>(1);
    st.set_op_tx(Some(ops_tx));

    let server = serve(listener, api::router(st.clone()));

    let mut retire_worker: Option<JoinHandle<()>> = None;
    let mut event_worker: Option<JoinHandle<()>> = None;
    let mut auto_worker: Option<JoinHandle<()>> = None;
    let code = tokio::select! {
        () = stop => exit::OK,
        r = lifecycle(&core, &st, &mut retire_worker, &mut event_worker, &mut auto_worker) => {
            let Err(code) = r;
            code
        }
    };
    ready.store(false, Ordering::SeqCst);
    st.scanner.begin_shutdown();
    let _ = stop_tx.send(true);
    server.close().await;
    st.scanner.shutdown().await;
    if let Some(worker) = event_worker.take() {
        let _ = worker.await;
    }
    st.auto().tx = None;
    if let Some(worker) = auto_worker.take() {
        let _ = worker.await;
    }
    st.set_op_tx(None);
    let _ = ops_rx.recv().await;
    st.set_retire_tx(None);
    if let Some(worker) = retire_worker.take() {
        let _ = worker.await;
    }
    code
}

/// Сводит незавершённое создание `pending_create` со снимком ядра по `createdBy` и `!owned`.
/// Брошенный временный аккаунт переносится в `pending_retire` на диске (не стирается до `DELETE`);
/// `true` — там появилась новая запись.
pub(crate) fn reconcile_pending_create(d: &mut ModuleData, snapshot: &SnapshotDir) -> bool {
    let Some(pending) = d.pending_create.take() else {
        return false;
    };
    let mut known_owned: BTreeSet<String> = d.owned.iter().cloned().collect();
    for ta in &d.tunnel_accounts {
        known_owned.insert(ta.tunnel_id.clone());
    }
    if let Some(found) = snapshot.find_created_tunnel(&known_owned) {
        d.mark_owned(found.id.clone());
        // Место сервера записать не успели. Список городов, с которым модуль туннель создал, стоит в ядре:
        // пропускаемый, которого там нет, выбрал пользователь.
        if let Some(raw) = snapshot.raw_tunnel(found.mode, &found.id)
            && !raw.check.settings.exclude_colos.is_empty()
        {
            let listed = &raw.check.settings.exclude_colos;
            let chosen = d.config.exclude_colos.iter().find(|c| !listed.contains(c));
            let place = Place::new(chosen.map_or("", String::as_str), &found.endpoint, 0, true);
            d.set_place(&found.id, place);
        }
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
        false
    } else {
        pending.temp_created && d.push_pending_retire(pending.account)
    }
}

/// Переносит брошенный черновик `pending_register` в долговечную очередь `pending_retire`,
/// не затрагивая рабочий основной слот; `true` — там появилась новая запись.
pub(crate) fn reconcile_pending_register(d: &mut ModuleData) -> bool {
    match d.pending_register.take() {
        Some(draft) => d.push_pending_retire(draft),
        None => false,
    }
}

/// Сводит `owned`/`tunnel_accounts`/`pending_create`/`pending_register` с `GET /tunnels` под `op_lock`
/// и правит у своих туннелей города, которые проверка считает провалом.
///
/// Запросы к Cloudflare здесь не выполняются: аккаунты к снятию остаются в `pending_retire` на диске
/// до успешного `DELETE`. `true` — там появились новые, пора разбудить снятие.
async fn converge(st: &St) -> Result<bool, FreeVpnError> {
    let _guard = st.op_lock.lock().await;
    let data = st.data();
    let snapshot = st.snapshot(&data).await?;
    let alive: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
    let core_owned = snapshot.owned_by_core_ids();
    st.auto().own = snapshot.own_warp().map(|t| (t.id.to_string(), t.peer.endpoint.clone())).collect();
    let snapshot = Arc::new(snapshot);

    let skip_pending_create = st.scanner.is_create_in_flight();
    let skip_pending_register = st.scanner.is_reg_in_flight();
    let seen = snapshot.clone();
    let apply_converge = move |d: &mut ModuleData| -> bool {
        let mut fresh = if skip_pending_create {
            false
        } else {
            reconcile_pending_create(d, &seen)
        };
        if !skip_pending_register {
            fresh |= reconcile_pending_register(d);
        }
        for id in &core_owned {
            d.mark_owned(id.clone());
        }
        fresh | d.reconcile_owned(&alive)
    };

    let mut preview = data.clone();
    let _ = apply_converge(&mut preview);
    let fresh = if preview == data {
        false
    } else {
        st.update(move |d| Ok(apply_converge(d))).await?
    };
    api::sync_exclusions(st, &snapshot).await;
    Ok(fresh)
}

/// Обрабатывает `tunnel.deleted` под `op_lock`.
async fn handle_tunnel_deleted(st: &St, tunnel_id: String) -> Result<(), FreeVpnError> {
    let _guard = st.op_lock.lock().await;
    st.auto().own.remove(&tunnel_id);
    st.update(move |d| {
        d.remove_deleted_tunnel(&tunnel_id);
        Ok(())
    })
    .await
}

async fn run_event_worker(st: St, mut ev_rx: mpsc::UnboundedReceiver<EventJob>) {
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
                    match converge(&st).await {
                        // Только новое: `tunnel.changed` приходит на каждый хук интерфейса, и
                        // неудавшийся `DELETE` он повторять не должен.
                        Ok(true) => st.wake_retire(None),
                        Ok(false) => {}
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
                        Ok(()) => {
                            // И для чужого туннеля: его ключ мог удерживать запись.
                            st.wake_retire(None);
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

/// Шаги §4 после сокета и цикл событий; возвращается только с кодом отказа.
async fn lifecycle(
    core: &Core,
    st: &St,
    retire_worker: &mut Option<JoinHandle<()>>,
    event_worker: &mut Option<JoinHandle<()>>,
    auto_worker: &mut Option<JoinHandle<()>>,
) -> Result<Infallible, u8> {
    let mut events = start::connected(core).await?;
    converge(st).await.map_err(|e| {
        let code = if matches!(e, FreeVpnError::Storage(_)) {
            exit::CONFIG
        } else {
            exit::CORE_GONE
        };
        fail(code, format_args!("сведение с ядром не удалось: {e}"))
    })?;

    // Канал — до готовности: сигнал и маршрут запроса, пришедшего раньше ответа на `/ready`, ждут
    // в нём снятия.
    let (wake_tx, wake_rx) = mpsc::unbounded_channel();
    st.set_retire_tx(Some(wake_tx));
    let (auto_tx, auto_rx) = mpsc::unbounded_channel();
    st.auto().tx = Some(auto_tx);
    // До `POST /ready`: сразу после его ответа ядро уже проксирует запросы. При отказе снимет `run`.
    st.ready.store(true, Ordering::SeqCst);
    start::ready(core).await?;

    // Фоновое снятие регистраций запускается строго после `POST /ready`; первый сигнал — всему,
    // что осталось на диске.
    *retire_worker = Some(tokio::spawn(run_retire_worker(st.clone(), wake_rx)));
    st.wake_retire(None);
    st.publish("ready").await;

    // Обработка `converge` и `tunnel.deleted` вынесена из цикла чтения `/events`.
    let (ev_tx, ev_rx) = mpsc::unbounded_channel::<EventJob>();
    *event_worker = Some(tokio::spawn(run_event_worker(st.clone(), ev_rx)));
    // Туннель мог лечь, пока модуль не работал.
    st.signal(Signal::Sync);
    *auto_worker = Some(tokio::spawn(autoswap::run_worker(st.clone(), auto_rx)));

    loop {
        match start::next(&mut events).await? {
            CoreEvent::Connected { .. } => {
                // За время обрыва мог пропасть `tunnel.deleted` туннеля, чей ключ удерживал запись.
                st.wake_retire(None);
                // И ядро могло перезапуститься: отказ на список городов — уже не ответ.
                st.auto().refused.clear();
                // И `tunnel.changed`: проверка связи перечитает туннель.
                st.note_tunnel_changed();
                let _ = ev_tx.send(EventJob::Converge("connected"));
                st.signal(Signal::Sync);
            }
            CoreEvent::TunnelChanged { .. } => {
                st.note_tunnel_changed();
                let _ = ev_tx.send(EventJob::Converge("tunnel_changed"));
                st.signal(Signal::Changed);
            }
            CoreEvent::TunnelDeleted { id } => {
                st.note_tunnel_changed();
                let _ = ev_tx.send(EventJob::TunnelDeleted(id.to_string()));
                st.signal(Signal::Changed);
            }
            CoreEvent::TunnelCheck { id, state } => st.signal(match state {
                CheckEvent::Failed => Signal::Failed(id.to_string()),
                CheckEvent::Recovered => Signal::Recovered(id.to_string()),
            }),
            CoreEvent::Viewers { present } => {
                st.set_viewers(present);
            }
            _ => {}
        }
    }
}
