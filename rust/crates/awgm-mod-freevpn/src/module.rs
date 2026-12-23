//! Запускаемый модуль `freevpn`: старт по MODULES.md §4 (данные → сокет → `/events` →
//! сведение с ядром → `/ready`), остановка по SIGTERM/SIGINT, события `tunnel.*`.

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

use crate::api::{self, St};
use crate::log;
use crate::persist::DiskData;
use crate::runtime;
use crate::store::{DATA_SCHEMA_VERSION, PENDING_CREATE_PREFIX, PendingOpKind};
use crate::warp;

pub const NAME: &str = "freevpn";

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
/// Сокет слушается с самого начала: до `ready` ядро запросов не проксирует.
pub async fn run(get: impl Fn(&str) -> Option<String>, stop: impl Future<Output = ()>) -> u8 {
    let env = match Env::read(get) {
        Ok(env) => env,
        Err(e) => return fail(exit::CONFIG, e),
    };
    let store = match awgm_store::load::<DiskData>(env.data_file.clone(), DATA_SCHEMA_VERSION, |w| {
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
    let st = St::with_dirs(
        store.clone(),
        core.clone(),
        ready.clone(),
        env.module_dir.clone(),
        env.run_dir.clone(),
    );
    // B62/B65: при старте (в том числе без файла данных) завершаем осиротевшие процессы
    // awgm-warpscout только после проверки владения (UID, pgid, /proc/<pid>/exe, pidfile starttime).
    let cleaned_orphans = st.scanner.cleanup_orphans().await;
    if cleaned_orphans > 0 {
        log::info(format_args!(
            "очищены осиротевшие процессы awgm-warpscout: {cleaned_orphans}"
        ));
    }
    let app = api::router(st.clone());
    let (down, down_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        let shutdown = async {
            let _ = down_rx.await;
        };
        if let Err(e) = axum::serve(listener, app).with_graceful_shutdown(shutdown).await {
            log::error(format_args!("сокет модуля: {e}"));
        }
    });
    let code = tokio::select! {
        () = stop => exit::OK,
        c = lifecycle(&core, &st) => c,
    };
    ready.store(false, Ordering::SeqCst);
    // Отменяем активные запросы awgm-fetch, чтобы остановка по SIGTERM уложилась в бюджет ядра (B64).
    st.shutdown.store(true, Ordering::Release);
    // Новых соединений нет, запросы в полёте дорабатывают. Файл сокета снимает ядро.
    let _ = down.send(());
    st.scanner.shutdown().await;
    let _ = server.await;
    code
}

fn fail(code: u8, e: impl Display) -> u8 {
    log::error(e);
    code
}

/// Сводит данные модуля с ядром: сверяет `owned`/`tunnel_accounts`/`pending_ops` по свежему
/// `GET /tunnels`, восстанавливает незавершённые создания (`pending-create:*`) и владение по
/// `createdBy == "freevpn"`, возвращает признак изменения данных. Pending восстанавливаются
/// только перечитыванием, без повторной отправки POST/PUT (B41, B52, B62).
pub async fn converge(core: &Core, st: &St) -> Result<bool, crate::error::FreeVpnError> {
    let data = st.data();
    let snapshot = runtime::snapshot(core, &data).await?;
    let alive: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
    let core_owned = snapshot.owned_by_core_ids();

    // 1. Разбираем синтетические pending-операции создания (pending-create:*) до recover_pending_ops.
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
            || !matches!(
                op.kind,
                PendingOpKind::WarpCreate | PendingOpKind::ProtonCreate
            )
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

    let apply_converge = move |d: &mut crate::store::ModuleData| -> Vec<warp::WarpAccount> {
        let mut to_retire = Vec::new();
        for (op, found) in &promoted_creates {
            d.mark_owned(found.id.clone());
            if let Some(pending_acct) = d.take_pending_create_account(&op.target_id) {
                let already = d.tunnel_accounts.iter().any(|ta| {
                    ta.tunnel_mode == found.mode && ta.tunnel_id == found.id
                });
                if !already {
                    d.tunnel_accounts.push(warp::TunnelAccount {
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
                && pending_acct.account.has_token
                && pending_acct.account.token_origin.allows_remote_call()
            {
                to_retire.push(pending_acct.account);
            }
            d.clear_matching_pending_op(op);
        }
        for id in &core_owned {
            d.mark_owned(id.clone());
        }
        plan.apply_to_data(d);
        d.reconcile_owned(&alive);
        to_retire
    };

    let mut preview = data.clone();
    let _ = apply_converge(&mut preview);
    if preview == data {
        return Ok(false);
    }

    let retired = st
        .update(move |d| Ok(apply_converge(d)))
        .await?;
    let default_route = data.config.warp_api_route.as_ref().map(crate::transport::FetchRoute::to_tuple);
    for acct in &retired {
        let route = acct
            .api_route
            .as_ref()
            .map(crate::transport::FetchRoute::to_tuple)
            .or_else(|| default_route.clone());
        if let Err(err) =
            warp::http::retire_account_with_options(acct, route, Some(st.shutdown.clone())).await
        {
            log::warn(format_args!(
                "незавершённая регистрация WARP не удалена удалённо: HTTP {}",
                err.status
            ));
        }
    }
    Ok(true)
}

async fn lifecycle(core: &Core, st: &St) -> u8 {
    let mut events = match core.events().await {
        Ok(ev) => ev,
        Err(gone) => return fail(exit::CORE_GONE, gone),
    };
    loop {
        match events.next().await {
            Ok(CoreEvent::Connected { .. }) => break,
            Ok(CoreEvent::Viewers { present }) => {
                st.set_viewers(present);
            }
            Ok(_) => {}
            Err(gone) => return fail(exit::CORE_GONE, gone),
        }
    }
    if let Err(e) = converge(core, st).await {
        let code = if matches!(e, crate::error::FreeVpnError::Storage(_)) {
            exit::CONFIG
        } else {
            exit::CORE_GONE
        };
        return fail(code, format_args!("сведение с ядром не удалось: {e}"));
    }
    // Сведение завершено: модуль готов принимать запросы, пока ядро подтверждает `/ready`.
    st.ready.store(true, Ordering::SeqCst);
    if let Err(e) = core.ready().await {
        st.ready.store(false, Ordering::SeqCst);
        // 409 — версия не та (78); прочее к настройкам модуля не относится (75).
        let code = match e {
            CoreError::Api { status: 409, .. } => exit::CONFIG,
            _ => exit::CORE_GONE,
        };
        return fail(code, format_args!("ready: {e}"));
    }
    log::info("готов");
    st.publish("ready").await;
    loop {
        match events.next().await {
            Ok(CoreEvent::Connected { .. }) => {
                if let Err(e) = converge(core, st).await {
                    log::warn(format_args!("сведение после переподключения: {e}"));
                }
                st.publish("connected").await;
            }
            Ok(CoreEvent::Viewers { present }) => {
                st.set_viewers(present);
            }
            Ok(CoreEvent::TunnelChanged { id }) => {
                let tid = id.to_string();
                let watched = st
                    .data()
                    .config
                    .profiles
                    .iter()
                    .any(|p| p.target_id == tid);
                if let Err(e) = converge(core, st).await {
                    log::warn(format_args!("туннель {id} не перечитан: {e}"));
                }
                st.publish("tunnel_changed").await;
                if watched {
                    st.publish_watch("tunnel_changed").await;
                }
            }
            Ok(CoreEvent::TunnelDeleted { id }) => {
                let tid = id.to_string();
                let watched = st
                    .data()
                    .config
                    .profiles
                    .iter()
                    .any(|p| p.target_id == tid);
                match st
                    .update(move |d| {
                        let (changed, _removed) = d.remove_deleted_tunnel(&tid);
                        Ok(changed)
                    })
                    .await
                {
                    Ok(_) => {
                        st.publish("tunnel_deleted").await;
                        if watched {
                            st.publish_watch("tunnel_deleted").await;
                        }
                    }
                    Err(e) => log::warn(format_args!("туннель {id} не удалён из данных: {e}")),
                }
            }
            Ok(_) => {}
            Err(gone) => return fail(exit::CORE_GONE, gone),
        }
    }
}

/// Старый файл сокета снимается, новый — 0600. При выходе файл не снимается (как в hello).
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
