//! Создание туннеля WARP.

use std::collections::BTreeSet;
use std::sync::Arc;

use awgm_proto::log;
use tokio::sync::watch;

use crate::data::{PendingCreate, Place, exclusions_for};
use crate::error::FreeVpnError;
use crate::module;
use crate::runtime::{self, CoreWriteError};
use crate::warp::{self, ApplyRequest, ApplyResult};
use crate::warp_http::{self, CreateNewParams};
use super::{Route, unix_now, effective_warp_route};
use super::st::St;
use super::guards::{ensure_not_getting_warp, ensure_primary_key_not_scanning, reconcile_pending_if_any, abort_pending_create};

/// Параметры единого пути создания WARP-туннеля для `/apply` (`action="create"`) и стадии `create`
/// операции «Получить WARP».
pub(crate) struct WarpCreateOptions {
    pub req: ApplyRequest,
    pub explicit_route: Route,
    pub relay_url: String,
    pub now: i64,
    pub reuse_account: Option<bool>,
    pub hold_op_lock: bool,
    pub cancel_rx: Option<watch::Receiver<bool>>,
}

/// Единый путь создания WARP-туннеля (B16, B17, B39, B47):
/// - записывает `pendingCreate` сразу после `POST /reg` (до `PATCH` и переноса лицензии);
/// - подбирает свободный IPv4, если явный `addressV4` не задан;
/// - создаёт туннель в ядре (`"enabled": true`), обрабатывает неопределённый сбой по `createdBy`;
/// - при отмене или отказе отзывает временную регистрацию (или сохраняет токен на диске).
pub(crate) async fn warp_create_unified(
    st: &St,
    opts: WarpCreateOptions,
) -> Result<Option<ApplyResult>, FreeVpnError> {
    let move_to_retire = !opts.hold_op_lock;
    let (result, stale_queued, create_route) = {
        let _op_lock = if opts.hold_op_lock {
            Some(st.op_lock.lock().await)
        } else {
            None
        };
        if opts.hold_op_lock {
            ensure_not_getting_warp(st)?;
        }
        if opts.cancel_rx.as_ref().is_some_and(|c| *c.borrow()) {
            return Ok(None);
        }
        let mut data = st.data();
        if opts.hold_op_lock && opts.reuse_account == Some(true) {
            ensure_primary_key_not_scanning(st, &data)?;
        }
        let mut snapshot = st.snapshot(&data).await?;

        // Если на диске остался хвост pending_create от прежнего сбоя, сводим его с ядром.
        if opts.hold_op_lock {
            reconcile_pending_if_any(st, &mut data, &mut snapshot).await?;
        } else if data.pending_create.is_some() {
            let snap_rec = snapshot.clone();
            let queued = {
                let _short_lock = st.op_lock.lock().await;
                st.update(move |d| Ok(module::reconcile_pending_create(d, &snap_rec)))
                    .await?
            };
            if queued {
                st.wake_retire(opts.explicit_route.clone());
            }
            data = st.data();
            snapshot = st.snapshot(&data).await?;
        }

        let mut req = opts.req;
        req.reuse_account = match opts.reuse_account {
            Some(b) => b,
            None => {
                let primary = data.account.as_ref().ok_or_else(|| {
                    FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned())
                })?;
                warp::key_owners_in_list(
                    snapshot.tunnels(),
                    &data.tunnel_accounts,
                    &primary.public_key,
                )
                .is_empty()
            }
        };
        if opts.cancel_rx.as_ref().is_some_and(|c| *c.borrow()) {
            return Ok(None);
        }

        let create_route = effective_warp_route(opts.explicit_route, &data.config);
        let known_ids: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
        let plan = if req.reuse_account {
            let plan = warp::prepare_create_reuse_account(
                &data,
                snapshot.tunnels(),
                snapshot.used_ipv4(),
                &req,
            )?;
            let pending = PendingCreate {
                account: plan.tunnel_account().clone(),
                temp_created: false,
            };
            {
                let _short_lock = if !opts.hold_op_lock {
                    Some(st.op_lock.lock().await)
                } else {
                    None
                };
                st.update(move |d| {
                    d.pending_create = Some(pending);
                    Ok(())
                })
                .await?;
            }
            plan
        } else {
            let secret = warp_http::random_secret_bytes()?;
            let prep_res = warp_http::prepare_create_new_account_with_options(
                &st.fetch,
                &st.store,
                CreateNewParams {
                    tunnels: snapshot.tunnels(),
                    used_ipv4: snapshot.used_ipv4(),
                    req: &req,
                    secret,
                    now_unix: opts.now,
                    route: create_route.clone(),
                },
                &opts.relay_url,
                opts.cancel_rx.as_ref(),
                move_to_retire,
                move_to_retire.then_some(&st.op_lock),
            )
            .await;
            if move_to_retire && !st.data().pending_retire.is_empty() {
                st.wake_retire(create_route.clone());
            }
            match prep_res? {
                Some(plan) => plan,
                None => return Ok(None),
            }
        };

        if opts.cancel_rx.as_ref().is_some_and(|c| *c.borrow()) {
            abort_pending_create(st, &plan, create_route, move_to_retire).await;
            return Ok(None);
        }

        let place = Place::new(&req.colo, &req.endpoint, unix_now() as u64, !opts.hold_op_lock);
        let exclude_colos =
            exclusions_for(&st.data().config, place.as_ref().map(|p| p.colo.as_str()));
        let body = match runtime::build_create_body(&plan, exclude_colos) {
            Ok(body) => body,
            Err(err) => {
                abort_pending_create(st, &plan, create_route, move_to_retire).await;
                return Err(err);
            }
        };

        let created = match st.core.create_tunnel(&body).await {
            Ok(id) => runtime::created_tunnel_ref(plan.mode(), &id.to_string(), plan.name()),
            Err(e) => match runtime::write_error(e) {
                CoreWriteError::Definite(err) => {
                    abort_pending_create(st, &plan, create_route, move_to_retire).await;
                    return Err(err);
                }
                CoreWriteError::Ambiguous(err) => {
                    let data_now = st.data();
                    match st.snapshot(&data_now).await {
                        Ok(fresh) => {
                            if let Some(found) = fresh
                                .find_created_tunnel(&known_ids, &plan.tunnel_account().peer_public_key)
                            {
                                found
                            } else {
                                abort_pending_create(st, &plan, create_route, move_to_retire).await;
                                return Err(err);
                            }
                        }
                        Err(read_err) => {
                            log::warn(format_args!(
                                "исход создания туннеля WARP неизвестен: {err}; {read_err}"
                            ));
                            return Err(FreeVpnError::OutcomeUnknown(
                                "неизвестно, создан ли туннель: он мог появиться — проверьте список туннелей, прежде чем создавать снова"
                                    .to_owned(),
                            ));
                        }
                    }
                }
            },
        };

        let mask = runtime::generated_mask_print(plan.awg(), Some(plan.protocol()));
        let executed = Arc::new(plan.finish(created));
        let exec_commit = executed.clone();
        let hold_op_lock = opts.hold_op_lock;
        let commit_res = {
            let _short_lock = if !hold_op_lock {
                Some(st.op_lock.lock().await)
            } else {
                None
            };
            st.update(move |d| {
                d.pending_create = None;
                let stale = if hold_op_lock {
                    d.reconcile_owned(&known_ids)
                } else {
                    false
                };
                let committed = exec_commit.commit_to_data(d);
                d.set_place(exec_commit.tunnel_id(), place);
                d.set_mask(exec_commit.tunnel_id(), mask);
                Ok::<_, FreeVpnError>((committed, stale))
            })
            .await
        };
        let (result, stale_queued) = match commit_res {
            Ok(pair) => pair,
            Err(err) => {
                log::warn(format_args!(
                    "туннель WARP создан в ядре, но финальная запись данных не удалась (ожидает сверки): {}",
                    executed.tunnel_id()
                ));
                return Err(err);
            }
        };
        (result, stale_queued, create_route)
    };

    if move_to_retire && stale_queued {
        st.wake_retire(create_route);
    }
    st.publish("apply_create").await;
    Ok(Some(result))
}

pub(super) async fn warp_create(
    st: &St,
    req: ApplyRequest,
    explicit_route: Route,
    now: i64,
) -> Result<ApplyResult, FreeVpnError> {
    let reuse = req.reuse_account;
    warp_create_unified(
        st,
        WarpCreateOptions {
            req,
            explicit_route,
            relay_url: String::new(),
            now,
            reuse_account: Some(reuse),
            hold_op_lock: true,
            cancel_rx: None,
        },
    )
    .await?
    .ok_or_else(|| FreeVpnError::Upstream("создание туннеля отменено".to_owned()))
}
