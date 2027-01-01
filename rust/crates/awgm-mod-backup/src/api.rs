//! Ручки за прокси ядра (BEHAVIOR.md «Ручки»).

use std::collections::BTreeSet;

use awgm_proto::backup::ARCHIVE_MAX;
use awgm_proto::body::raw_with;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::routes::{refusals, same_version};
use awgm_proto::tunnel::TunnelId;
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{DefaultBodyLimit, RawQuery, State};
use axum::http::StatusCode;
use axum::http::header::{CACHE_CONTROL, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::response::{IntoResponse, Json};
use axum::routing::{get, post};

use crate::export::{self, Exported};
use crate::keeper::Keeper;
use crate::restore;
use crate::view::{Preview, View};

pub const STATE_PATH: &str = "/api/m/backup/state";

type St = State<Keeper>;
type Body = Result<Bytes, BytesRejection>;

pub fn router(keeper: Keeper) -> Router {
    let app = Router::new()
        .route(STATE_PATH, get(state))
        .route("/api/m/backup/export", post(export))
        .route("/api/m/backup/check", post(check))
        .route("/api/m/backup/restore", post(restore))
        .layer(DefaultBodyLimit::max(ARCHIVE_MAX));
    same_version(refusals(app)).with_state(keeper)
}

async fn state(State(keeper): St) -> Json<View> {
    Json(keeper.view())
}

async fn export(State(keeper): St) -> Result<impl IntoResponse, Fail> {
    let Exported { at, file } = export::export(keeper).await?;
    let name = format!("attachment; filename=\"awgm-backup-{at}.json\"");
    // В файле ключи: копии в кэше браузера не нужно.
    let headers = [(CONTENT_TYPE, "application/json".to_owned()), (CONTENT_DISPOSITION, name), (CACHE_CONTROL, "no-store".to_owned())];
    Ok((headers, file))
}

async fn check(State(keeper): St, b: Body) -> Result<Json<Preview>, Fail> {
    let (_, preview) = restore::check(keeper.core(), &file(b)?).await?;
    Ok(Json(preview))
}

async fn restore(State(keeper): St, RawQuery(query): RawQuery, b: Body) -> Result<StatusCode, Fail> {
    let deletes = deletes(query.as_deref().unwrap_or_default())?;
    restore::restore(keeper, file(b)?, deletes).await?;
    Ok(StatusCode::ACCEPTED)
}

fn file(b: Body) -> Result<Bytes, Fail> {
    raw_with(b, &format!("копия больше {} МиБ", ARCHIVE_MAX >> 20))
}

/// `deletes` — id через запятую: с их удалением человек согласился.
fn deletes(query: &str) -> Result<BTreeSet<TunnelId>, Fail> {
    let ids = query.split('&').find_map(|p| p.strip_prefix("deletes=")).unwrap_or_default();
    let ids = ids.split(',').filter(|s| !s.is_empty()).map(str::parse).collect::<Result<_, _>>();
    ids.map_err(|_| Fail::common(Code::InvalidBody, "deletes: id туннелей через запятую"))
}
