//! Ручки модуля за прокси ядра.

use std::sync::Arc;

use awgm_proto::fail::Fail;
use awgm_proto::routes::{refusals, same_version};
use awgm_proto::whole::whole;
use axum::Router;
use axum::extract::{Path, RawQuery, State};
use axum::http::{StatusCode, header};
use axum::response::Json;
use axum::routing::{delete, get, post};
use serde::Serialize;

use crate::keeper::Keeper;
use crate::kill::kill;
use crate::query::Query;
use crate::snapshot::Summary;
use crate::whois::whois;

pub const KILL_PATH: &str = "/api/m/connections/kill";

type St = State<Arc<Keeper>>;

pub fn router(keeper: Arc<Keeper>) -> Router {
    let app = Router::new()
        .route("/api/m/connections/snapshot", post(take))
        .route("/api/m/connections/snapshot/{id}", delete(release))
        .route("/api/m/connections/snapshot/{id}/rows", get(rows))
        .route("/api/m/connections/snapshot/{id}/groups", get(groups))
        .route("/api/m/connections/whois", get(whois))
        .route(KILL_PATH, post(kill));
    same_version(refusals(app)).with_state(keeper)
}

/// Ушедший клиент чтение не обрывает: его итога может ждать другой.
async fn take(State(keeper): St) -> Result<Json<Summary>, Fail> {
    whole(keeper.take()).await.map(Json)
}

async fn release(State(keeper): St, Path(id): Path<String>) -> StatusCode {
    keeper.release(&id);
    StatusCode::NO_CONTENT
}

async fn rows(State(keeper): St, Path(id): Path<String>, RawQuery(raw): RawQuery) -> Result<Text, Fail> {
    let q = Query::rows(raw.as_deref().unwrap_or_default())?;
    keeper.with(&id, |snap| text(&q.list(snap)))
}

async fn groups(State(keeper): St, Path(id): Path<String>, RawQuery(raw): RawQuery) -> Result<Text, Fail> {
    let (q, by) = Query::groups(raw.as_deref().unwrap_or_default())?;
    keeper.with(&id, |snap| text(&q.grouped(snap, by)))
}

type Text = ([(header::HeaderName, &'static str); 1], String);

/// Ответ пишется под замком снимка: строки в нём — ссылки на снимок.
fn text(answer: &impl Serialize) -> Text {
    ([(header::CONTENT_TYPE, "application/json")], serde_json::to_string(answer).expect("числа и строки пишутся всегда"))
}

#[cfg(test)]
mod tests;
