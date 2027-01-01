//! `/policies` на `core.sock`: политики доступа роутера. Пишет их только ядро — ручкой этого права и удержанием
//! туннелей без связи, под одним замком.

use awgm_proto::policies::{CreatePolicy, CreatedPolicy, DevicesSaid, DevicesSet, Policies, Policy, PolicyEdit, PolicyRev};

use super::tunnels::tunnels;
use super::*;
use crate::grant::Policies as Right;
use crate::http::title_of;
use crate::ndms::facade::guest_rci;
use crate::tunnel::policies::PolicyError;

pub(super) fn routes() -> Router<St> {
    Router::new()
        .route("/policies", get(list).post(create))
        .route("/policies/devices", put(devices))
        .route("/policies/{name}", put(edit).delete(remove))
}

async fn list(State(st): State<St>, _g: Granted<Right>) -> Result<Json<Policies>, ApiError> {
    let title = |m: &ModuleName| title_of(&st.s.modules, m);
    tunnels(&st)?.policies(&title).await.map(Json).map_err(|e| guest_error(guest_rci(e)))
}

async fn create(State(st): State<St>, _g: Granted<Right>, Raw(b): Raw) -> Result<(StatusCode, Json<CreatedPolicy>), ApiError> {
    let (r, t): (CreatePolicy, _) = (body(&b)?, tunnels(&st)?.clone());
    let name = whole(async move { t.create_policy(&r.description).await }).await.map_err(refusal)?;
    Ok((StatusCode::CREATED, Json(CreatedPolicy { name })))
}

async fn edit(State(st): State<St>, _g: Granted<Right>, UrlPath(name): UrlPath<String>, Raw(b): Raw) -> Result<Json<Policy>, ApiError> {
    let (r, t): (PolicyEdit, _) = (body(&b)?, tunnels(&st)?.clone());
    whole(async move { t.edit_policy(&name, r).await }).await.map(Json).map_err(refusal)
}

async fn remove(State(st): State<St>, _g: Granted<Right>, UrlPath(name): UrlPath<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let (r, t): (PolicyRev, _) = (body(&b)?, tunnels(&st)?.clone());
    whole(async move { t.remove_policy(&name, &r.rev).await }).await.map_err(refusal)?;
    Ok(StatusCode::NO_CONTENT)
}

async fn devices(State(st): State<St>, _g: Granted<Right>, Raw(b): Raw) -> Result<Json<DevicesSaid>, ApiError> {
    let (r, t): (DevicesSet, _) = (body(&b)?, tunnels(&st)?.clone());
    let failed = whole(async move { t.set_policy_devices(r.set).await }).await.map_err(refusal)?;
    Ok(Json(DevicesSaid { failed }))
}

fn refusal(e: PolicyError) -> ApiError {
    match e {
        PolicyError::NotFound(name) => ApiError::new(Code::NotFound, format!("политики {name:?} нет")),
        PolicyError::NotStandard(name) => ApiError::new(Code::NotOwned, format!("политика {name:?} создана не в Keenetic: только чтение")),
        PolicyError::Invalid(field, why) => ApiError::new(Code::InvalidBody, why).with_details(serde_json::json!({ "field": field })),
        PolicyError::LastExit => ApiError::new(Code::LastExit, "без подключений устройства этой политики останутся без интернета"),
        PolicyError::Stale(now) => ApiError::new(Code::Conflict, "политику изменили").with_details(serde_json::json!({ "policy": now })),
        PolicyError::Full => ApiError::new(Code::Unavailable, "свободных номеров политик нет"),
        PolicyError::Partial(errors, now) => {
            let list: Vec<_> = errors.iter().map(|m| serde_json::json!({ "message": m })).collect();
            let mut details = serde_json::json!({ "errors": list });
            if let Some(now) = now {
                details["policy"] = serde_json::json!(now);
            }
            ApiError::new(Code::NdmsRejected, errors.join("; ")).with_details(details)
        }
        PolicyError::Ndms(e) => guest_error(e),
        PolicyError::Store(e) => e.into(),
    }
}
