//! Журнал приложения (system B8): чтение целиком и очистка; дальше панель ведёт его потоком `log`.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde::Serialize;

use super::App;
use crate::journal::Entry;

/// `rev` — правка, на которой снят ответ: события потока с ней и раньше в нём уже есть.
#[derive(Serialize)]
pub(super) struct Out {
    rev: u64,
    entries: Vec<Entry>,
}

pub(super) async fn read(State(a): State<App>) -> Json<Out> {
    let (rev, entries) = a.journal.read();
    Json(Out { rev, entries })
}

pub(super) async fn clear(State(a): State<App>) -> StatusCode {
    a.journal.clear();
    StatusCode::NO_CONTENT
}
