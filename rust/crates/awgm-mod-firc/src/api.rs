//! API модуля FIRC за прокси ядра (B15, B16, B39). На этом этапе — только статус
//! интеграции: состояние установленного пакета FIRC читается в момент запроса.

use std::path::PathBuf;

use awgm_mod_firc::{MINIMUM_VERSION, PackageInfo, UnsupportedReason, detect};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::routes::{refusals, same_version};
use axum::Router;
use axum::extract::State;
use axum::response::Json;
use axum::routing::get;
use serde::Serialize;

pub const STATUS_PATH: &str = "/api/m/firc/status";

#[derive(Clone)]
pub struct St {
    /// Корень системы, под которым читается установка `/opt/lib/opkg` и
    /// `/opt/{bin,sbin}/fircd`; на роутере — `/`.
    pub root: PathBuf,
}

pub fn router(st: St) -> Router {
    let app = Router::new().route(STATUS_PATH, get(status));
    same_version(refusals(app)).with_state(st)
}

#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
struct StatusOut {
    /// `absent|ready|unsupported` (B4).
    state: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    min_version: &'static str,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<String>,
}

/// B39: состояние пакета читается при каждом запросе, без кэша (B12).
async fn status(State(st): State<St>) -> Result<Json<StatusOut>, Fail> {
    let info = detect(&st.root, MINIMUM_VERSION).map_err(|e| Fail::common(Code::Internal, e.to_string()))?;
    let (state, version, reason) = match info {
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
    Ok(Json(StatusOut { state, version, min_version: MINIMUM_VERSION, reason }))
}
