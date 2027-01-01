//! Ручки резервной копии (backup B11–B13).

use axum::extract::State;
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::{StatusCode, Uri};
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use awgm_proto::backup::ARCHIVE_MAX;
use awgm_proto::error::Code;

use super::{ApiError, App, Raw, param, refused};
use crate::backup::{Exported, Largest, Preview, Refused, View};
use crate::module::install::Refused as Slot;

pub(super) fn routes() -> Router<App> {
    Router::new().route("/api/backup", get(view)).route("/api/backup/export", post(export)).route("/api/backup/check", post(check)).route("/api/backup/restore", post(restore))
}

async fn view(State(a): State<App>) -> Json<View> {
    Json(a.backup.view())
}

async fn export(State(a): State<App>) -> Result<Response, ApiError> {
    let Exported { at, bytes } = a.backup.export(a.clone()).await?;
    let name = format!("attachment; filename=\"awgm-backup-{at}.json\"");
    // В архиве ключи: копии в кэше браузера не нужно.
    let headers = [(CONTENT_TYPE, "application/json".to_owned()), (CONTENT_DISPOSITION, name), (CACHE_CONTROL, "no-store".to_owned())];
    Ok((headers, bytes).into_response())
}

async fn check(State(a): State<App>, Raw(b): Raw<ARCHIVE_MAX>) -> Result<Json<Preview>, ApiError> {
    Ok(Json(a.backup.check(&a, &b)?))
}

/// `deletes` — id через запятую: с их удалением человек согласился.
async fn restore(State(a): State<App>, uri: Uri, Raw(b): Raw<ARCHIVE_MAX>) -> Result<StatusCode, ApiError> {
    let ids = param(&uri, "deletes").unwrap_or_default().split(',').filter(|s| !s.is_empty());
    let deletes = ids.map(str::parse).collect::<Result<_, _>>().map_err(|_| ApiError::new(Code::InvalidBody, "deletes: id туннелей через запятую"))?;
    a.backup.restore(a.clone(), &b, deletes)?;
    Ok(StatusCode::ACCEPTED)
}

impl From<Refused> for ApiError {
    fn from(e: Refused) -> ApiError {
        match e {
            Refused::Slot(Slot::Closed) => ApiError::new(Code::Unavailable, "ядро останавливается"),
            Refused::Slot(e) => refused("", e),
            Refused::Invalid(why) => ApiError::new(Code::InvalidBody, why),
            Refused::Deletes(now) => ApiError::new(Code::Conflict, "список туннелей, которые удалит восстановление, изменился").with_details(serde_json::json!({ "deletes": now })),
            Refused::Module(name, why) => ApiError::new(Code::Conflict, format!("компонент {name} не остановился: {why}")).with_details(serde_json::json!({ "module": name })),
            Refused::TooLarge(top) => {
                let e = |of: String| ApiError::new(Code::Conflict, format!("копия больше {} МиБ{of}", ARCHIVE_MAX >> 20));
                let Some(Largest { module, bytes }) = top else { return e(String::new()) };
                let size = format!("{:.1}", bytes as f64 / f64::from(1 << 20)).replace('.', ",");
                e(format!(": больше всего занимают настройки компонента {module}, {size} МиБ")).with_details(serde_json::json!({"module": module, "bytes": bytes}))
            }
        }
    }
}
