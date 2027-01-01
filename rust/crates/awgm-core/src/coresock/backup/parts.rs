//! Части копии: туннели и настройки ядра и файлы компонентов (backup B8–B18). Берёт и восстанавливает их держатель слота;
//! проверке слот не нужен, она ничего не меняет.

use awgm_proto::backup::{ARCHIVE_MAX, CorePlan, PartReply, Taken, too_large};
use axum::http::Uri;
use serde_json::json;

use super::*;
use crate::auth::access::detached;
use crate::backup::Held;
use crate::backup::archive::{ModulePart, Unfit, core_part, module_part};
use crate::backup::modules;
use crate::backup::reason::{Undone, Untaken};
use crate::bus::Resource;
use crate::data::CoreBackup;
use crate::http::{action_error, param};
use crate::log;
use crate::module::ActionError;
use crate::ndms::write::escape;

type Part = Raw<ARCHIVE_MAX>;

pub(super) fn routes() -> Router<St> {
    Router::new()
        .route("/backup/core", get(core).put(core_put))
        .route("/backup/core/check", post(core_check))
        .route("/backup/modules/{name}", get(module).put(module_put))
        .route("/backup/modules/{name}/check", post(module_check))
}

fn closed() -> ApiError {
    ApiError::new(Code::Unavailable, "ядро останавливается")
}

/// Ядро и слот вызвавшего. Ссылку на слот работа уносит в свою задачу: слот занят до её конца.
fn held(st: &St, c: &Caller) -> Result<(App, Arc<Held>), ApiError> {
    let a = app(st)?;
    let slot = a.backup.slot().held(c).ok_or_else(|| ApiError::new(Code::Conflict, "слот не занят: сначала POST /backup/slot"))?;
    if slot.stopping() { Err(closed()) } else { Ok((a.clone(), slot)) }
}

fn absent(name: &str) -> ApiError {
    action_error(name, ActionError::NotFound)
}

/// Имя из пути; сам себя вызвавший не копирует и не восстанавливает.
fn other(c: &Caller, name: &str) -> Result<ModuleName, ApiError> {
    name.parse().ok().filter(|n| *n != c.name).ok_or_else(|| absent(name))
}

fn plan(a: &App, want: &CoreBackup) -> Result<CorePlan, ApiError> {
    a.tunnels.restore_plan(want).map_err(|e| ApiError::new(Code::InvalidBody, e.to_string()))
}

async fn core(State(st): State<St>, c: Caller, _g: Granted<Right>) -> Result<Json<CoreBackup>, ApiError> {
    held(&st, &c)?;
    Ok(Json(st.s.store.get().backup()))
}

async fn core_check(State(st): State<St>, _g: Granted<Right>, Raw(b): Part) -> Result<Json<CorePlan>, ApiError> {
    plan(app(&st)?, &core_part(&b)?).map(Json)
}

/// `deletes` — id через запятую: с их удалением человек согласился.
async fn core_put(State(st): State<St>, c: Caller, _g: Granted<Right>, uri: Uri, Raw(b): Part) -> Result<StatusCode, ApiError> {
    let (a, slot) = held(&st, &c)?;
    let ids = param(&uri, "deletes").unwrap_or_default().split(',').filter(|s| !s.is_empty());
    let deletes = ids.map(str::parse).collect::<Result<_, _>>().map_err(|_| ApiError::new(Code::InvalidBody, "deletes: id туннелей через запятую"))?;
    let want = core_part(&b)?;
    let now = plan(&a, &want)?;
    if now.doomed() != deletes {
        return Err(ApiError::new(Code::Conflict, "список туннелей, которые удалит восстановление, изменился").with_details(json!({ "deletes": now.deletes })));
    }
    detached(async move {
        let rights = want.exclusive.clone();
        let done = a.tunnels.restore(want, deletes).await;
        match &done {
            Ok(()) => {
                slot.set_rights(rights);
                log::info("восстановление из копии: туннели и настройки восстановлены");
            }
            Err(why) => log::error(format_args!("восстановление из копии: туннели и настройки: {}", escape(why))),
        }
        // И при отказе: часть туннелей уже могла уйти.
        a.access.reload_ttl();
        for r in [Resource::Tunnels, Resource::Settings, Resource::ModuleTunnels] {
            a.bus.publish(Event::Invalidated { resource: r.into(), reason: "restored".to_owned() });
        }
        done
    })
    .await
    .map(|()| StatusCode::NO_CONTENT)
    .map_err(|why| ApiError::new(Code::Internal, why))
}

async fn module(State(st): State<St>, c: Caller, _g: Granted<Right>, UrlPath(s): UrlPath<String>) -> Result<Json<Taken<ModulePart>>, ApiError> {
    let ((a, slot), name) = (held(&st, &c)?, other(&c, &s)?);
    let at = modules::installed(&a.modules).into_iter().find(|(m, _)| m.name == name).ok_or_else(|| absent(&s))?;
    let taken = detached(async move {
        let _slot = slot;
        modules::take(&a, at).await
    });
    let conflict = |text, details| Err(ApiError::new(Code::Conflict, text).with_details(details));
    match taken.await {
        Ok((part, bytes)) => Ok(Json(Taken::Part { part, bytes })),
        Err(Untaken::Skipped(skipped)) => Ok(Json(Taken::Skipped { skipped })),
        Err(Untaken::TooLarge(bytes)) => conflict(too_large(&name, bytes), json!({ "module": name, "bytes": bytes })),
        Err(Untaken::Stuck(why)) => conflict(format!("компонент {name} не остановился: {why}"), json!({ "module": name })),
        Err(Untaken::Closed) => Err(closed()),
    }
}

async fn module_check(State(st): State<St>, c: Caller, _g: Granted<Right>, UrlPath(s): UrlPath<String>, Raw(b): Part) -> Result<Json<PartReply>, ApiError> {
    let (a, name, part) = (app(&st)?, other(&c, &s)?, module_part(&b)?);
    let fits = modules::verdict(&modules::installed(&a.modules), &name, &part).map(|_| ());
    Ok(Json(fits.map_or_else(|reason| PartReply::Skipped { reason }, |()| PartReply::Restored { reason: None })))
}

async fn module_put(State(st): State<St>, c: Caller, _g: Granted<Right>, UrlPath(s): UrlPath<String>, Raw(b): Part) -> Result<Json<PartReply>, ApiError> {
    let ((a, slot), name, part) = (held(&st, &c)?, other(&c, &s)?, module_part(&b)?);
    detached(async move {
        let reply = match modules::restore(&a, &name, part, &slot.rights()).await {
            Ok(reason) => PartReply::Restored { reason },
            Err(Undone::Skipped(reason)) => PartReply::Skipped { reason },
            Err(Undone::Failed(reason)) => PartReply::Failed { reason },
            Err(Undone::Closed) => return Err(closed()),
        };
        told(&name, &reply);
        Ok(Json(reply))
    })
    .await
}

fn told(name: &ModuleName, r: &PartReply) {
    let line = |what: &str, why: &ErrorBody| format!("восстановление из копии: модуль {name}{what}: {}", escape(&why.message));
    match r {
        PartReply::Restored { reason: None } => log::info(format_args!("восстановление из копии: модуль {name} восстановлен")),
        PartReply::Restored { reason: Some(why) } => log::info(line(" восстановлен", why)),
        PartReply::Skipped { reason } => log::info(line(" пропущен", reason)),
        PartReply::Failed { reason } => log::error(line("", reason)),
    }
}

impl From<Unfit> for ApiError {
    fn from(e: Unfit) -> ApiError {
        match e {
            Unfit::Version(why) => ApiError::new(Code::InvalidBody, why),
            Unfit::Unread(e) => ApiError::new(Code::InvalidBody, e.to_string()).with_details(json!(e)),
        }
    }
}
