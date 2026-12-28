//! `POST /api/system/restart` (R079): ядро делает обычную остановку и выходит с `EXIT_RESTART`, надзор запускает
//! его снова — это действие пользователя, не авария.

use std::sync::Arc;

use awgm_proto::error::Code;
use axum::extract::State;
use axum::http::StatusCode;
use serde_json::json;
use tokio::sync::SetOnce;

use super::{ApiError, App};
use crate::run;

/// Просьба перезапуститься: ставится один раз, по ней кончается `serve` и выбирается код выхода.
pub type Restart = Arc<SetOnce<()>>;

pub(super) async fn restart(State(a): State<App>) -> Result<StatusCode, ApiError> {
    // Без надзора ядро не поднял бы никто: выйти значило бы остановить панель.
    if !run::supervised(&a.run).map_err(|e| ApiError::new(Code::Internal, e))? {
        let e = ApiError::new(Code::Conflict, "перезапуск недоступен: ядро запущено без надзора");
        return Err(e.with_details(json!({ "reason": "unsupervised" })));
    }
    // Повтор, пока идёт остановка, ничего не запускает. Ответ дойдёт: остановка дожидается идущих запросов.
    let _ = a.restart.set(());
    Ok(StatusCode::ACCEPTED)
}
