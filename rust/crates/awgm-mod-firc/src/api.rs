//! API модуля FIRC за прокси ядра (B15, B16, B39). На этом этапе — только статус
//! интеграции: состояние установленного пакета FIRC читается в момент запроса.

use std::path::PathBuf;

use awgm_mod_firc::{MINIMUM_VERSION, PackageInfo, UnsupportedReason, detect};
use awgm_proto::error::{Code, ErrorBody};
use awgm_proto::{HEADER_CORE_VERSION, VERSION};
use axum::Router;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::middleware::{self, Next};
use axum::response::{IntoResponse, Json, Response};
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
    Router::new()
        .route(STATUS_PATH, get(status))
        .fallback(|| async { Fail::common(Code::NotFound, "нет такого пути") })
        .method_not_allowed_fallback(|| async { Fail::common(Code::MethodNotAllowed, "метод не поддерживается") })
        .layer(middleware::from_fn(same_version))
        .with_state(st)
}

/// Тело ошибки контракта (MODULES.md §0) со статусом.
struct Fail(StatusCode, ErrorBody);

impl Fail {
    fn common(code: Code, message: impl Into<String>) -> Fail {
        // Статусы `Code::status` — из стандартного диапазона.
        Fail(StatusCode::from_u16(code.status()).expect("статус Code годен"), ErrorBody::new(code, message))
    }
}

impl IntoResponse for Fail {
    fn into_response(self) -> Response {
        (self.0, Json(self.1)).into_response()
    }
}

/// B9/B39: версия ядра в заголовке прокси — только своя; нет заголовка — тоже несовпадение.
async fn same_version(req: Request, next: Next) -> Response {
    let got = req.headers().get(HEADER_CORE_VERSION).and_then(|v| v.to_str().ok());
    if got != Some(VERSION) {
        let msg = format!("версия ядра {}, модуля {VERSION}", got.unwrap_or("не указана"));
        return Fail::common(Code::VersionMismatch, msg).into_response();
    }
    next.run(req).await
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
    /// Дочерний процесс `fircd` на этом этапе не запускается: готовность
    /// Rust-модуля не равна готовности FIRC (B9, B35, B39).
    running: bool,
}

/// B39: состояние пакета читается при каждом запросе, без кэша (B12).
async fn status(State(st): State<St>) -> Result<Json<StatusOut>, Fail> {
    let info = detect(&st.root, MINIMUM_VERSION)
        .map_err(|e| Fail::common(Code::Internal, e.to_string()))?;
    let out = match info {
        PackageInfo::Absent => StatusOut {
            state: "absent",
            version: None,
            min_version: MINIMUM_VERSION,
            reason: None,
            running: false,
        },
        PackageInfo::Ready { version } => StatusOut {
            state: "ready",
            version: Some(version),
            min_version: MINIMUM_VERSION,
            reason: None,
            running: false,
        },
        PackageInfo::Unsupported(reason) => StatusOut {
            state: "unsupported",
            version: match &reason {
                UnsupportedReason::VersionBelowMinimum { version, .. } if !version.is_empty() => {
                    Some(version.clone())
                }
                _ => None,
            },
            min_version: MINIMUM_VERSION,
            reason: Some(reason.to_string()),
            running: false,
        },
    };
    Ok(Json(out))
}
