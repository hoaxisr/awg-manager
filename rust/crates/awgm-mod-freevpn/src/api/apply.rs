//! `POST /apply`: разбор запроса и выбор пути.

use awgm_proto::body;
use awgm_proto::fail::Fail;
use awgm_proto::tunnel::WanRef;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::State;
use axum::response::Json;
use serde::Deserialize;

use crate::error::FreeVpnError;
use crate::proton::{ProtonApplyRequest, ProviderKind};
use crate::proton_http;
use crate::warp::{self, ApplyRequest, ApplyResult, AwgParams, Protocol, TargetMode};
use super::{require_ready, unix_now, parse_optional_route};
use super::st::St;
use super::ops::{spawn_account_op, spawn_proton_op};
use super::create::warp_create;
use super::swap::{SwapBy, warp_swap_unified};

#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ApplyApiRequest {
    action: String,
    endpoint: String,
    #[serde(default)]
    colo: String,
    #[serde(default = "default_mode")]
    mode: TargetMode,
    #[serde(default)]
    target_id: String,
    #[serde(default)]
    name: String,
    #[serde(default, alias = "customIpv4")]
    address_v4: String,
    #[serde(default)]
    protocol: String,
    #[serde(default)]
    awg: Option<AwgParams>,
    #[serde(default)]
    reuse_account: bool,
    #[serde(default, alias = "interface")]
    ifname: String,
    #[serde(default)]
    dns: Vec<String>,
    #[serde(default)]
    provider: ProviderKind,
    /// Через что пойдёт новый туннель ProtonVPN; нет — выбирает ядро.
    #[serde(default)]
    wan: Option<WanRef>,
    /// `false` — новый туннель ProtonVPN сразу с выключенной автоподменой.
    #[serde(default)]
    autoswap: Option<bool>,
}

fn default_mode() -> TargetMode {
    TargetMode::Kernel
}

fn validate_apply_protocol(mode: TargetMode, raw_protocol: &str) -> Result<Protocol, Fail> {
    let protocol = Protocol::parse(raw_protocol)?;
    if mode == TargetMode::Native && protocol == Protocol::Wg {
        return Err(FreeVpnError::IncompatibleProtocol(
            "тип Native WG требует протокол AmneziaWG".to_owned(),
        )
        .into());
    }
    Ok(protocol)
}

pub(super) async fn apply_post(
    State(st): State<St>,
    b: Result<Bytes, BytesRejection>,
) -> Result<Json<ApplyResult>, Fail> {
    require_ready(&st)?;
    let body: ApplyApiRequest = body::json(b)?;
    let explicit_route = parse_optional_route(&body.ifname, &body.dns)?;
    let action = body.action.as_str();
    if !matches!(action, "create" | "swap") {
        return Err(
            FreeVpnError::InvalidInput("action должен быть create или swap".to_owned()).into(),
        );
    }
    let creates_proton = body.provider == ProviderKind::Proton && action == "create";
    for (field, given) in [("wan", body.wan.is_some()), ("autoswap", body.autoswap.is_some())] {
        if given && !creates_proton {
            return Err(FreeVpnError::InvalidInput(format!(
                "{field} задаётся только при создании туннеля ProtonVPN"
            ))
            .into());
        }
    }
    warp::valid_endpoint(body.endpoint.trim())?;
    let protocol = if action == "create" || !body.protocol.trim().is_empty() {
        validate_apply_protocol(body.mode, &body.protocol)?
    } else {
        Protocol::Awg
    };

    if body.provider == ProviderKind::Proton {
        if action == "swap" && body.target_id.trim().is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "не указан туннель для обновления ProtonVPN".to_owned(),
            )
            .into());
        }
        let preq = ProtonApplyRequest {
            mode: body.mode,
            target_id: body.target_id,
            name: body.name,
            endpoint: body.endpoint,
            colo: body.colo,
            protocol,
            awg: body.awg,
            wan: body.wan.unwrap_or(WanRef::Auto),
            autoswap: body.autoswap.unwrap_or(true),
        };
        let result = spawn_proton_op(st, move |st| async move {
            let _turn = st.scanner.yield_auto().await;
            if creates_proton {
                proton_http::proton_create(&st, preq).await
            } else {
                proton_http::proton_swap(&st, preq).await
            }
        })
        .await?;
        return Ok(Json(result));
    }

    let req = ApplyRequest {
        action: body.action,
        endpoint: body.endpoint,
        colo: body.colo,
        mode: body.mode,
        target_id: body.target_id,
        name: body.name,
        address_v4: body.address_v4,
        protocol: body.protocol,
        awg: body.awg,
        reuse_account: body.reuse_account,
    };
    let now = unix_now();
    let result = if req.action == "create" {
        spawn_account_op(st, explicit_route.clone(), move |st| async move {
            let _turn = st.scanner.yield_auto().await;
            warp_create(&st, req, explicit_route, now).await
        })
        .await?
    } else {
        spawn_account_op(st, explicit_route, move |st| async move {
            let _turn = st.scanner.yield_auto().await;
            warp_swap_unified(&st, req, SwapBy::User)
                .await?
                .ok_or_else(|| FreeVpnError::Upstream("смена сервера отменена".to_owned()))
        })
        .await?
    };
    Ok(Json(result))
}
