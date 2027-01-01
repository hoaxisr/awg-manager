//! API за прокси ядра (BEHAVIOR.md B1–B3). Отказы ядра отдаются как есть.

use std::future::Future;

use awgm_proto::body::json;
use awgm_proto::core::Core;
use awgm_proto::fail::Fail;
use awgm_proto::invalidate::invalidate;
use awgm_proto::policies::{CreatePolicy, CreatedPolicy, DevicesSaid, DevicesSet, Policy, PolicyEdit, PolicyRev};
use awgm_proto::routes::{refusals, same_version};
use awgm_proto::whole::whole;
use axum::Router;
use axum::body::Bytes;
use axum::extract::rejection::BytesRejection;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post, put};

use crate::{STATE, view};

pub const STATE_PATH: &str = "/api/m/policies/state";

type Body = Result<Bytes, BytesRejection>;

pub fn router(core: Core) -> Router {
    let app = Router::new()
        .route(STATE_PATH, get(state))
        .route("/api/m/policies/policies", post(create))
        .route("/api/m/policies/policies/{name}", put(edit).delete(remove))
        .route("/api/m/policies/devices", put(devices));
    same_version(refusals(app)).with_state(core)
}

/// Запись доводится до конца и без ушедшего клиента. Отказ роутера и молчание — тоже повод перечитать: часть могла
/// примениться.
async fn written<T: Send + 'static>(core: &Core, change: impl Future<Output = Result<T, Fail>> + Send + 'static) -> Result<T, Fail> {
    let core = core.clone();
    whole(async move {
        let done = change.await;
        if done.as_ref().map_or_else(|e| e.0.is_server_error(), |_| true) {
            invalidate(&core, STATE, "saved").await;
        }
        done
    })
    .await
}

async fn state(State(core): State<Core>) -> Result<Json<view::State>, Fail> {
    view::state(&core).await.map(Json)
}

async fn create(State(core): State<Core>, b: Body) -> Result<(StatusCode, Json<CreatedPolicy>), Fail> {
    let (body, c): (CreatePolicy, _) = (json(b)?, core.clone());
    let made = written(&core, async move { Ok(c.create_policy(&body).await?) }).await?;
    Ok((StatusCode::CREATED, Json(made)))
}

async fn edit(State(core): State<Core>, Path(name): Path<String>, b: Body) -> Result<Json<Policy>, Fail> {
    let (body, c): (PolicyEdit, _) = (json(b)?, core.clone());
    written(&core, async move { Ok(c.edit_policy(&name, &body).await?) }).await.map(Json)
}

async fn remove(State(core): State<Core>, Path(name): Path<String>, b: Body) -> Result<StatusCode, Fail> {
    let (body, c): (PolicyRev, _) = (json(b)?, core.clone());
    written(&core, async move { Ok(c.delete_policy(&name, &body).await?) }).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn devices(State(core): State<Core>, b: Body) -> Result<Json<DevicesSaid>, Fail> {
    let (body, c): (DevicesSet, _) = (json(b)?, core.clone());
    written(&core, async move { Ok(c.set_policy_devices(&body).await?) }).await.map(Json)
}
