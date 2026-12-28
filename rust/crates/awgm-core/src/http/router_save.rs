//! Сохранение конфигурации роутера (rci B9): состояние для шапки панели и повтор после отказа.

use axum::Json;
use axum::extract::State;
use axum::http::StatusCode;
use serde_json::{Value, json};
use tokio::sync::watch;

use super::App;
use crate::bus::{Bus, Event};
use crate::ndms::save::SaveStatus;

/// Тело ответа и события `router.save`.
pub(crate) fn body(s: &SaveStatus) -> Value {
    match s {
        SaveStatus::Idle => json!({ "state": "idle" }),
        SaveStatus::Pending => json!({ "state": "pending" }),
        SaveStatus::Saving => json!({ "state": "saving" }),
        SaveStatus::Failed(e) => json!({ "state": "failed", "error": e }),
    }
}

/// Смены состояния — панели; кончается вместе с координатором сохранения.
pub async fn stream(mut status: watch::Receiver<SaveStatus>, bus: Bus) {
    while status.changed().await.is_ok() {
        let data = body(&status.borrow_and_update());
        if bus.viewers() {
            bus.publish(Event::Stream { name: "router.save".to_owned(), data });
        }
    }
}

pub(super) async fn view(State(a): State<App>) -> Json<Value> {
    Json(body(&a.saver.status().borrow()))
}

/// Заказ сохранения: сами после отказа не повторяем (ADR-0012), это делает человек.
pub(super) async fn save(State(a): State<App>) -> StatusCode {
    a.saver.request();
    StatusCode::ACCEPTED
}
