//! `/account/*`: регистрация, импорт, лицензия, адрес, удаление.

use std::collections::BTreeSet;

use awgm_proto::body;
use awgm_proto::fail::Fail;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::State;
use axum::response::Json;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::data::same_account_identity;
use crate::error::FreeVpnError;
use crate::fetch::FetchRoute;
use crate::runtime::SnapshotDir;
use awgm_proto::body::secret as secret_body;
use crate::warp::{self, PublicWarpAccount, RegisterRequest};
use crate::warp_http::{self, LicenseSlot, RegisterParams};
use super::{require_ready, parse_optional_body, unix_now, parse_optional_route, effective_route};
use super::st::St;
use super::ops::{spawn_op, spawn_account_op};
use super::guards::{ensure_primary_key_not_scanning, ensure_scan_slot_not_scanning, ensure_slot_not_scanning, reconcile_pending_if_any, reconcile_pending_register_if_any};

#[derive(Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RegisterBody {
    #[serde(default)]
    force: bool,
    #[serde(default)]
    relay_url: String,
    #[serde(default, alias = "interface")]
    ifname: String,
    #[serde(default)]
    dns: Vec<String>,
}

pub(super) async fn account_register(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicWarpAccount>, Fail> {
    require_ready(&st)?;
    let body: RegisterBody = secret_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;
    warp::normalize_relay_base_url(&body.relay_url)?;

    let public = spawn_account_op(st, explicit_route.clone(), move |st| async move {
        // Аккаунт есть, перевыпуска не просили — менять нечего, автоподмене он не мешает.
        let registers = body.force || st.data().account.is_none();
        let _turn = if registers { Some(st.scanner.yield_auto().await) } else { None };
        let public = {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            if let Some(existing) = &data.account
                && !body.force
            {
                return Ok(existing.to_public());
            }
            ensure_primary_key_not_scanning(&st, &data)?;
            let route = effective_route(explicit_route, &data.config.warp_api_route);
            let req = RegisterRequest {
                force: body.force,
                relay_url: body.relay_url,
            };
            let snapshot = if data.account.is_some() && req.force {
                let mut snap = st.snapshot(&data).await?;
                reconcile_pending_if_any(&st, &mut data, &mut snap).await?;
                Some(snap)
            } else {
                reconcile_pending_register_if_any(&st, &mut data).await?;
                None
            };
            let secret = warp_http::random_secret_bytes()?;
            let now = unix_now();
            let tunnels = snapshot
                .as_ref()
                .map(SnapshotDir::tunnels)
                .unwrap_or(&[]);
            warp_http::register_account(
                &st.fetch,
                &st.store,
                RegisterParams {
                    tunnels,
                    req: &req,
                    secret,
                    now_unix: now,
                    route,
                },
            )
            .await?
        };

        st.publish("account_registered").await;
        Ok(public)
    })
    .await?;
    Ok(Json(public))
}

pub(super) async fn account_import(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicWarpAccount>, Fail> {
    require_ready(&st)?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        raw: String,
        #[serde(default, alias = "interface")]
        ifname: String,
        #[serde(default)]
        dns: Vec<String>,
    }
    let Body { raw, ifname, dns } = secret_body(b)?;
    let explicit_route = parse_optional_route(&ifname, &dns)?;
    let now = unix_now();

    let account = spawn_op(st, move |st| async move {
        let _turn = st.scanner.yield_auto().await;
        let mut drafted = false;
        let result: Result<PublicWarpAccount, FreeVpnError> = async {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            ensure_primary_key_not_scanning(&st, &data)?;
            drafted = data.pending_create.is_some() || data.pending_register.is_some();
            let mut snapshot = st.snapshot(&data).await?;
            reconcile_pending_if_any(&st, &mut data, &mut snapshot).await?;
            let alive: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
            let retiring_in = st.retiring_ids.clone();
            let st_chk = st.clone();
            // Маршрут, указанный при импорте, сохраняем в config.warpApiRoute.
            let save_route = explicit_route.map(|(ifname, dns)| FetchRoute { ifname, dns });
            st.update(move |d| {
                ensure_primary_key_not_scanning(&st_chk, d)?;
                let parsed = warp::parse_account_import(&raw, now)?;
                if st_chk.scanner.is_key_protected(&parsed.public_key) {
                    return Err(FreeVpnError::KeyInUse {
                        message: "ключ из импортируемых данных занят активным или подготавливаемым сканером — остановите скан"
                            .to_owned(),
                        tunnels: Vec::new(),
                    });
                }
                let in_flight = {
                    let retiring = retiring_in.lock().unwrap_or_else(|e| e.into_inner());
                    d.pending_retire.iter().any(|p| {
                        retiring.contains(p.id.trim()) && same_account_identity(p, &parsed)
                    })
                };
                if in_flight {
                    return Err(FreeVpnError::Conflict(
                        "снятие этой регистрации WARP ещё выполняется, повторите позже".to_owned(),
                    ));
                }
                d.reconcile_owned(&alive);
                let account = warp::import_account(d, snapshot.tunnels(), &raw, now)?;
                if let Some(route) = save_route {
                    d.config.warp_api_route = Some(route);
                }
                Ok(account)
            })
            .await
        }
        .await;

        // Отклонённый импорт мог возвращать в работу ждущую снятия регистрацию — снимать её в ответ
        // нельзя. Но черновик, перенесённый в очередь этим же запросом, больше никто не разбудит.
        // Маршрут импорта уже в `config.warpApiRoute`.
        if result.is_ok() || drafted {
            st.wake_retire(None);
        }
        let account = result?;
        st.publish("account_imported").await;
        Ok(account)
    })
    .await?;
    Ok(Json(account))
}

pub(super) async fn account_license(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicWarpAccount>, Fail> {
    require_ready(&st)?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        license: String,
        /// Нет — рабочий слот.
        #[serde(default)]
        tunnel_id: Option<String>,
        #[serde(default, alias = "interface")]
        ifname: String,
        #[serde(default)]
        dns: Vec<String>,
    }
    let body: Body = secret_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;

    let public = spawn_op(st, move |st| async move {
        let _turn = st.scanner.yield_auto().await;
        let public = {
            let _lock = st.op_lock.lock().await;
            let data = st.data();
            let slot = body.tunnel_id.map_or(LicenseSlot::Primary, LicenseSlot::Tunnel);
            ensure_slot_not_scanning(&st, &data, &slot)?;
            let route = effective_route(explicit_route, &data.config.warp_api_route);
            warp_http::set_license(&st.fetch, &st.store, &slot, &body.license, route).await?
        };
        st.publish("account_license").await;
        Ok(public)
    })
    .await?;
    Ok(Json(public))
}

pub(super) async fn account_address(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<PublicWarpAccount>, Fail> {
    require_ready(&st)?;
    #[derive(Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        address: String,
    }
    let body: Body = body::json(b)?;

    let public = spawn_op(st, move |st| async move {
        let _turn = st.scanner.yield_auto().await;
        let public = {
            let _lock = st.op_lock.lock().await;
            let data = st.data();
            ensure_primary_key_not_scanning(&st, &data)?;
            let snapshot = st.snapshot(&data).await?;
            let st_chk = st.clone();
            st.update(move |d| {
                ensure_primary_key_not_scanning(&st_chk, d)?;
                warp::set_address(d, snapshot.used_ipv4(), &body.address)
            })
            .await?
        };
        st.publish("account_address").await;
        Ok(public)
    })
    .await?;
    Ok(Json(public))
}

pub(super) async fn account_delete(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<Value>, Fail> {
    require_ready(&st)?;
    #[derive(Default, Deserialize)]
    #[serde(rename_all = "camelCase", deny_unknown_fields)]
    struct Body {
        #[serde(default, alias = "interface")]
        ifname: String,
        #[serde(default)]
        dns: Vec<String>,
    }
    let body: Body = parse_optional_body(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;

    spawn_account_op(st, explicit_route, move |st| async move {
        let _turn = st.scanner.yield_auto().await;
        {
            let _lock = st.op_lock.lock().await;
            let mut data = st.data();
            ensure_primary_key_not_scanning(&st, &data)?;
            ensure_scan_slot_not_scanning(&st, &data)?;
            let mut snapshot = st.snapshot(&data).await?;
            reconcile_pending_if_any(&st, &mut data, &mut snapshot).await?;
            let alive: BTreeSet<String> = snapshot.tunnels().iter().map(|t| t.id.clone()).collect();
            let st_chk = st.clone();
            st.update(move |d| {
                ensure_primary_key_not_scanning(&st_chk, d)?;
                ensure_scan_slot_not_scanning(&st_chk, d)?;
                d.reconcile_owned(&alive);
                warp::delete_account(d, snapshot.tunnels())
            })
            .await?;
        }

        st.publish("account_deleted").await;
        Ok(())
    })
    .await?;
    Ok(Json(json!({"deleted": true})))
}
