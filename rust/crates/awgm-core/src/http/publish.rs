//! Ручки портов и публикаций.

use super::*;

/// Порт из пути `…/{proto}/{port}`.
pub(crate) fn port_key((proto, port): &(String, String)) -> Result<PortKey, ApiError> {
    format!("{proto}/{port}").parse().map_err(|e: String| ApiError::new(Code::InvalidBody, e))
}

/// Элемент `GET /api/ports`.
#[derive(Serialize)]
pub(super) struct PortOut {
    #[serde(flatten)]
    port: PortView,
    module: ModuleName,
    title: L10n,
}

pub(super) async fn ports_list(State(a): State<App>) -> Json<Vec<PortOut>> {
    let out = |(module, port): (ModuleName, PortView)| {
        let title = title_of(&a.modules, &module);
        PortOut { port, module, title }
    };
    Json(a.ports.list(None).await.into_iter().map(out).collect())
}

pub(super) async fn port_close(State(a): State<App>, Path(p): Path<(String, String)>) -> Result<StatusCode, ApiError> {
    a.ports.close(port_key(&p)?).await.map_err(port_refused)?;
    Ok(StatusCode::NO_CONTENT)
}

/// Подпись модуля; манифеста нет — имя.
pub(crate) fn title_of(modules: &Modules, module: &ModuleName) -> L10n {
    modules.manifest(module.as_str()).map_or_else(|| L10n { ru: module.to_string(), en: module.to_string() }, |m| m.title.clone())
}

/// Имя из пути `…/publications/{name}`.
pub(crate) fn label(s: &str) -> Result<Label, ApiError> {
    s.parse().map_err(|e: String| ApiError::new(Code::InvalidBody, e))
}

fn item(name: Label, state: PublicationState, fqdn: Option<String>, reason: Option<ErrorBody>) -> serde_json::Value {
    let mut v = serde_json::json!({ "name": name, "state": state });
    if let Some(f) = fqdn {
        v["fqdn"] = f.into();
    }
    if let Some(r) = reason {
        v["reason"] = serde_json::json!(r);
    }
    v
}

/// Страница «Публикации» (B24). `error` — роутер не прочитан: имя и чужие записи пусты поэтому.
fn publications_out(modules: &Modules, o: Overview) -> Json<serde_json::Value> {
    let keendns = match o.keendns {
        Some(k) => serde_json::json!({ "configured": true, "name": k.name, "mode": if k.direct { "direct" } else { "cloud" }, "ssl": o.ssl }),
        None => serde_json::json!({ "configured": false }),
    };
    let panel = o.panel.map(|i| item(i.name, i.state, i.fqdn, i.reason));
    let items = o.items.into_iter().map(|i| {
        let routes = i.claims.into_iter().flat_map(|(module, routes)| {
            let title = title_of(modules, &module);
            let running = modules.state(module.as_str()) == Some(ModuleState::Running);
            routes.into_iter().map(move |r| serde_json::json!({ "pathPrefix": r.path_prefix, "module": &module, "title": &title, "running": running }))
        });
        let mut v = item(i.name, i.state, i.fqdn, i.reason);
        v["routes"] = routes.collect();
        v
    });
    let foreign = o.foreign.into_iter().map(|f| serde_json::json!({ "name": f.name, "upstream": f.upstream, "public": f.public }));
    let mut v = serde_json::json!({ "keendns": keendns, "items": items.collect::<Vec<_>>(), "foreign": foreign.collect::<Vec<_>>() });
    if let Some(p) = panel {
        v["panel"] = p;
    }
    if let Some(e) = o.error {
        v["error"] = serde_json::json!(e);
    }
    Json(v)
}

pub(super) async fn publications_list(State(a): State<App>) -> Json<serde_json::Value> {
    publications_out(&a.modules, a.publications.overview().await)
}

pub(super) async fn publications_apply(State(a): State<App>) -> Json<serde_json::Value> {
    publications_out(&a.modules, a.publications.apply().await)
}

/// Открыть по имени саму панель (Q1).
pub(super) async fn publication_open(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    a.publications.open_panel(label(&name)?).await.map_err(publication_refused)?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn publication_close(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    let name = label(&name)?;
    if !a.publications.unpublish(&name).await.map_err(publication_refused)? {
        return Err(ApiError::new(Code::NotFound, format!("публикации {name} нет")));
    }
    Ok(StatusCode::NO_CONTENT)
}
