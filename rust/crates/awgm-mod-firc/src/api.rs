//! API модуля FIRC за прокси ядра (B15, B16, B39). Здесь — статус интеграции
//! и операции жизненного цикла владельца (B32, B36, B7, B25) и прокси `/v1/*` за
//! проверкой пакета и владельца (`gate`).

use std::path::PathBuf;
use std::sync::Arc;

use awgm_mod_firc::{
    Action, Failure, MINIMUM_VERSION, Manager, OpLock, OwnedOpGuard, Owner, PackageInfo, PackageOps, UP_TO_DATE, UnsupportedReason,
    detect,
};
use awgm_mod_firc::proxy::Proxy;
use awgm_proto::{DIAGNOSTICS_PATH, SHARED_PATH, TRAFFIC_PATH};
use awgm_proto::core::Core;
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::fail::Fail;
use awgm_proto::routes::{refusals, same_version};
use axum::Router;
use axum::extract::{Request, State};
use axum::http::{Method, StatusCode};
use axum::response::{IntoResponse, Json, Response};
use axum::routing::{any, get, post};
use serde::Serialize;

use crate::{api_package, gate};

pub const STATUS_PATH: &str = "/api/m/firc/status";

#[derive(Clone)]
pub struct St {
    /// Корень системы, под которым читается установка `/opt/lib/opkg` и
    /// `/opt/{bin,sbin}/fircd`; на роутере — `/`.
    pub root: PathBuf,
    pub manager: Manager,
    pub packages: Arc<PackageOps>,
    pub lock: Arc<OpLock>,
    pub proxy: Arc<Proxy>,
    pub core: Core,
}

pub fn router(st: St) -> Router {
    let app = Router::new()
        .route(STATUS_PATH, get(status))
        .route(DIAGNOSTICS_PATH, get(status))
        .route("/api/m/firc/adopt", post(adopt))
        .route("/api/m/firc/return", post(return_to_user))
        .route("/api/m/firc/enable", post(enable))
        .route("/api/m/firc/disable", post(disable))
        .route("/api/m/firc/restart", post(restart))
        .route("/api/m/firc/install", post(api_package::install))
        .route("/api/m/firc/upgrade", post(api_package::upgrade))
        .route("/api/m/firc/v1/{*path}", any(v1))
        .route(&format!("{SHARED_PATH}/firc.groups"), get(groups))
        .route(&format!("{SHARED_PATH}/firc.policies"), get(policies))
        .route(TRAFFIC_PATH, get(traffic));
    same_version(refusals(app)).with_state(st)
}

fn to_fail(Failure { status, code, message, details }: Failure) -> Fail {
    let http = StatusCode::from_u16(status).unwrap_or(StatusCode::INTERNAL_SERVER_ERROR);
    Fail(http, ErrorBody { code, message, details })
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusOut {
    /// `absent|ready|unsupported` (B4).
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    min_version: &'static str,
    /// Причина неподдержки пакета (B4/B39).
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
    /// Владелец FIRC (B32): `user` или `awgm`.
    owner: awgm_mod_firc::Owner,
    /// Принадлежащий модулю `fircd` запущен и готов.
    running: bool,
    /// Последняя ошибка интеграции (процесс/жизненный цикл).
    #[serde(skip_serializing_if = "Option::is_none")]
    last_error: Option<String>,
    /// Состояние изменяющей операции (B33).
    op: awgm_mod_firc::OpStatus,
}

/// Состояние пакета читается при каждом запросе, без кэша (B12).
fn package(st: &St) -> Result<PackageInfo, Fail> {
    detect(&st.root, MINIMUM_VERSION).map_err(|e| Fail::common(Code::Internal, e.to_string()))
}

/// B15, B16: отказ `gate` — до сокета `fircd` и без инвалидации (B18).
async fn v1(State(st): State<St>, req: Request) -> Result<Response, Fail> {
    gate::admit(&package(&st)?, st.manager.owner(), req.method()).map_err(to_fail)?;
    Ok(st.proxy.handle(req, &st.core).await)
}

/// Открытое соседям: пускает ядро по `reads`, панели путь недостижим. Гейт — как у чтения `/v1/*`.
async fn groups(State(st): State<St>) -> Result<Response, Fail> {
    gate::admit(&package(&st)?, st.manager.owner(), &Method::GET).map_err(to_fail)?;
    Ok(st.proxy.groups().await.map(Json).into_response())
}

async fn policies(State(st): State<St>) -> Result<Response, Fail> {
    gate::admit(&package(&st)?, st.manager.owner(), &Method::GET).map_err(to_fail)?;
    Ok(st.proxy.policies().await.map(Json).into_response())
}

/// B44: зовёт только ядро, раз в 10 с или в минуту. Чужой FIRC не считается: пакет готов, но `fircd` не наш.
async fn traffic(State(st): State<St>) -> Result<Response, Fail> {
    let owner = st.manager.owner();
    gate::admit(&package(&st)?, owner, &Method::GET).map_err(to_fail)?;
    if owner == Owner::User {
        return Err(to_fail(Failure::owner_user("учёт трафика прокси")));
    }
    Ok(st.proxy.traffic().await.map(Json).into_response())
}

/// B39.
async fn status(State(st): State<St>) -> Result<Json<StatusOut>, Fail> {
    let (state, version, reason) = match package(&st)? {
        PackageInfo::Absent => ("absent", None, None),
        PackageInfo::Ready { version } => ("ready", Some(version), None),
        PackageInfo::Unsupported(reason) => {
            let version = match &reason {
                UnsupportedReason::VersionBelowMinimum { version, .. } if !version.is_empty() => Some(version.clone()),
                _ => None,
            };
            ("unsupported", version, Some(reason.to_string()))
        }
    };
    let snapshot = st.manager.snapshot();
    Ok(Json(StatusOut {
        state,
        version,
        min_version: MINIMUM_VERSION,
        reason,
        owner: snapshot.owner,
        running: snapshot.running(),
        last_error: snapshot.last_error,
        op: st.lock.status(),
    }))
}

/// Замок держит эта функция, а `run` получает на него ссылку: отпустить его до конца операции — до
/// запуска или восстановления `fircd` (B31) — `run` не может.
pub async fn operation(
    st: St,
    action: Action,
    run: impl FnOnce(&Manager, &OwnedOpGuard) -> Result<(), Failure> + Send + 'static,
) -> Result<StatusCode, Fail> {
    let guard = st
        .lock
        .begin_owned(action)
        .ok_or_else(|| to_fail(Failure::busy()))?;
    let manager = st.manager.clone();
    let result = tokio::task::spawn_blocking(move || {
        let mut guard = guard;
        let result = run(&manager, &guard);
        // Обновлять нечего — ответ тому, кто спросил, а не отказ операции для всех.
        if let Err(error) = result.as_ref()
            && error.code != UP_TO_DATE
        {
            guard.fail(error.to_string());
        }
        drop(guard);
        result
    })
    .await
    .map_err(|error| to_fail(Failure::internal(format!("операция {action:?}: {error}"))))?;
    result.map(|()| StatusCode::NO_CONTENT).map_err(to_fail)
}

async fn adopt(State(st): State<St>) -> Result<StatusCode, Fail> {
    operation(st, Action::Adopt, |m, _| m.adopt()).await
}

async fn return_to_user(State(st): State<St>) -> Result<StatusCode, Fail> {
    operation(st, Action::Return, |m, _| m.return_to_user()).await
}

async fn enable(State(st): State<St>) -> Result<StatusCode, Fail> {
    operation(st, Action::Enable, |m, _| m.enable()).await
}

async fn disable(State(st): State<St>) -> Result<StatusCode, Fail> {
    operation(st, Action::Disable, |m, _| m.disable()).await
}

async fn restart(State(st): State<St>) -> Result<StatusCode, Fail> {
    operation(st, Action::Restart, |m, _| m.restart()).await
}
