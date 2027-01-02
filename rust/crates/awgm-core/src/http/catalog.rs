//! Ручки каталога модулей и операций установщика.

use super::*;

#[derive(Serialize)]
struct ExternalOut<'a> {
    name: &'a ModuleName,
    title: &'a L10n,
    description: &'a L10n,
    group: ShellSection,
    author: &'a str,
    url: &'a str,
    installed: bool,
}

/// Строка `GET /api/modules/catalog` (В1): модуль, у которого есть архив под это ядро.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct EntryOut<'a> {
    name: &'a ModuleName,
    title: &'a L10n,
    description: &'a L10n,
    group: ShellSection,
    requires: &'a [ModuleName],
    #[serde(skip_serializing_if = "Option::is_none")]
    exclusive: Option<&'a str>,
    /// Сколько скачает установка или обновление сейчас.
    size: u64,
    unpacked_size: u64,
    /// Сколько займёт на этом накопителе.
    disk_bytes: u64,
    installed: bool,
}

/// Что показать до подтверждения стороннего модуля (Q13). `source` — ссылка без строки запроса (В4).
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct PendingOut<'a> {
    name: &'a ModuleName,
    author: Option<&'a str>,
    version: &'a str,
    title: &'a L10n,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<&'a str>,
    sha256: &'a str,
    capabilities: &'a [Capability],
    public: &'a [String],
    reads: &'a [String],
    shares: &'a [String],
    #[serde(skip_serializing_if = "Option::is_none")]
    exclusive: Option<&'a Group>,
    requires: &'a Requires,
    /// Чего из `requires.modules` нет сейчас: установку не держит, но модуль без него не встанет.
    missing: Vec<&'a ModuleName>,
    size: u64,
    unpacked_size: u64,
    /// Сколько занимает на этом накопителе, пока ждёт.
    disk_bytes: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    installed: Option<&'a str>,
    /// Откуда взят установленный — тоже без строки запроса.
    #[serde(skip_serializing_if = "Option::is_none")]
    installed_source: Option<&'a str>,
    same: bool,
}

fn pending_out<'a>(p: &'a Pending, mods: &Modules, ubifs: bool) -> PendingOut<'a> {
    let m = &*p.manifest;
    PendingOut {
        name: &m.name,
        author: m.author.as_deref(),
        version: &m.version,
        title: &m.title,
        source: p.url.as_deref().map(install::shown),
        sha256: &p.sha256,
        capabilities: &m.capabilities,
        public: &m.public,
        reads: &m.reads,
        shares: &m.shares,
        exclusive: m.exclusive.as_ref(),
        requires: &m.requires,
        missing: m.requires.modules.iter().filter(|n| mods.state(n.as_str()).is_none()).collect(),
        size: p.size,
        unpacked_size: p.unpacked_size,
        disk_bytes: disk::packed(p.unpacked_size, ubifs),
        installed: p.installed.as_deref(),
        installed_source: p.from.as_deref().map(install::shown),
        same: p.same,
    }
}

pub(super) async fn modules_catalog(State(a): State<App>) -> Response {
    // Раньше остального: диск читается долго, а реестр и `view` должны быть об одном и том же.
    let catalog = a.installer.listing().catalog;
    let usage = a.installer.usage(catalog.clone()).await;
    let modules: Vec<EntryOut> = catalog.modules.iter().filter_map(|e| {
        let ar = e.archives.get(ARCH)?;
        Some(EntryOut {
            name: &e.name,
            title: &e.title,
            description: &e.description,
            group: e.group,
            requires: &e.requires,
            exclusive: e.exclusive.as_deref(),
            size: usage.light.get(&e.name).copied().unwrap_or(ar.size),
            unpacked_size: ar.unpacked_size,
            disk_bytes: disk::packed(ar.unpacked_size, usage.ubifs),
            installed: a.modules.state(e.name.as_str()).is_some(),
        })
    }).collect();
    // Сторонние из нашего списка (B29): только с архивом под это ядро. Ссылка — из репозитория, целиком.
    let external: Vec<ExternalOut> = catalog.external.iter().filter_map(|e| {
        Some(ExternalOut {
            url: e.archives.get(ARCH)?,
            name: &e.name,
            title: &e.title,
            description: &e.description,
            group: e.group,
            author: &e.author,
            installed: a.modules.state(e.name.as_str()).is_some(),
        })
    }).collect();
    let v = a.installer.view();
    let operation = v.operation.map(|(name, kind)| {
        let mut op = serde_json::json!({ "id": v.id, "name": name, "kind": kind, "cancellable": v.cancellable, "steps": v.steps });
        if let Some(t) = &v.title {
            op["title"] = serde_json::json!(t);
        }
        op
    });
    let pending = v.pending.as_ref().map(|p| pending_out(p, &a.modules, usage.ubifs));
    let installed: serde_json::Map<_, _> = usage.installed.iter().map(|(n, (all, replaced))| {
        let mut of = serde_json::json!({ "diskBytes": all, "replacedBytes": replaced });
        if usage.unlinked.contains(n) {
            of["relink"] = true.into();
        }
        (n.to_string(), of)
    }).collect();
    Json(serde_json::json!({
        "modules": modules, "external": external, "operation": operation, "errors": v.errors, "pending": pending, "probeError": v.probe_error,
        "freeBytes": usage.free, "reserveBytes": disk::SPACE_RESERVE, "installed": installed,
    })).into_response()
}

/// Тело `POST /api/modules/{name}/uninstall`; `force` — «Удалить всё равно» (Q3).
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Uninstall {
    settings: Settings,
    #[serde(default)]
    force: bool,
}

/// Кнопка «Обновить» (B18).
pub(super) async fn modules_update(State(a): State<App>) -> StatusCode {
    a.installer.update();
    StatusCode::ACCEPTED
}

/// Тело `POST /api/modules/apply`; обязательны оба списка.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Apply {
    install: Vec<String>,
    uninstall: Vec<Removal>,
}

/// Отказ операции, которая и снимает, и ставит.
fn set_refused(e: Refused) -> ApiError {
    match e {
        Refused::Dependents(v) => dependents("снимаемое нужно", &v),
        e => refused("", e),
    }
}

/// «Применить» набор компонентов (П2); ответ — номер операции, по нему её прерывают.
pub(super) async fn modules_apply(State(a): State<App>, Raw(b): Raw) -> Result<Response, ApiError> {
    let s: Apply = body(&b)?;
    let id = a.installer.apply(&s.install, &s.uninstall).await.map_err(set_refused)?;
    Ok((StatusCode::ACCEPTED, Json(serde_json::json!({ "id": id }))).into_response())
}

/// Прервать набор (П6) с этим номером.
pub(super) async fn modules_abort(State(a): State<App>, id: Result<Path<u64>, PathRejection>) -> Result<StatusCode, ApiError> {
    let Path(id) = id.map_err(|_| ApiError::new(Code::InvalidBody, "номер операции — целое число"))?;
    a.installer.abort(id).map_err(|e| match e {
        Refused::NotFound => ApiError::new(Code::NotFound, "операции над компонентами сейчас нет"),
        e => refused("", e),
    })?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn module_install(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    a.installer.install(&name).await.map_err(|e| refused(&name, e))?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn module_uninstall(State(a): State<App>, Path(name): Path<String>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let u: Uninstall = body(&b)?;
    a.installer.uninstall(&name, u.settings, u.force).await.map_err(|e| refused(&name, e))?;
    Ok(StatusCode::ACCEPTED)
}

/// Тело `POST /api/modules/probe`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Probe {
    url: String,
}

/// Скачать и показать сторонний модуль (Q13).
pub(super) async fn module_probe(State(a): State<App>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    // Текст serde повторил бы присланное, а в ссылке бывает ключ.
    let p: Probe = body(&b).map_err(|_| ApiError::new(Code::InvalidBody, "нужно тело {\"url\": \"https://…\"}"))?;
    a.installer.probe(&p.url).await.map_err(|e| refused("", e))?;
    Ok(StatusCode::ACCEPTED)
}

/// Тело `POST /api/modules/confirm`: sha256 показанного архива и движок, который он заменит.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    sha256: String,
    #[serde(default)]
    replaces: Option<ModuleName>,
}

pub(super) async fn module_confirm(State(a): State<App>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let c: Confirm = body(&b)?;
    a.installer.confirm(&c.sha256, c.replaces.as_ref()).await.map_err(|e| match e {
        Refused::NotFound => ApiError::new(Code::NotFound, "нет скачанного компонента, который ждёт подтверждения"),
        e => set_refused(e),
    })?;
    Ok(StatusCode::ACCEPTED)
}

pub(super) async fn module_cancel(State(a): State<App>) -> StatusCode {
    a.installer.cancel().await;
    StatusCode::NO_CONTENT
}

pub(super) async fn module_dismiss(State(a): State<App>) -> StatusCode {
    a.installer.dismiss();
    StatusCode::NO_CONTENT
}

pub(crate) fn refused(name: &str, e: Refused) -> ApiError {
    match e {
        Refused::NotFound => action_error(name, ActionError::NotFound),
        Refused::Busy => ApiError::new(Code::Conflict, "идёт другая операция"),
        Refused::BadUrl => ApiError::new(Code::InvalidBody, "ссылка на архив: нужен адрес https:// без имени и пароля, латиницей, до 2048 символов"),
        Refused::NoOrigin => ApiError::new(Code::Conflict, "ссылки на архив компонента нет: поставьте его заново из файла или по ссылке").with_details(serde_json::json!({ "relink": true })),
        Refused::Conflict(why) => ApiError::new(Code::Conflict, why),
        Refused::Invalid(why) => ApiError::new(Code::InvalidBody, why),
        Refused::Unknown(n) => action_error(&n, ActionError::NotFound).with_details(serde_json::json!({ "name": n })),
        Refused::Installed(n) => ApiError::new(Code::Conflict, format!("компонент {n} уже установлен")).with_details(serde_json::json!({ "name": n })),
        Refused::Needed { name: n, by } => ApiError::new(Code::Conflict, format!("компонент {n} нужен компоненту {by}: снять его нельзя")).with_details(serde_json::json!({ "name": n })),
        Refused::Misfit(n, why) => {
            let r = no_version(&why);
            let e = ApiError::new(Code::Conflict, format!("компонент {n}: {}", r.message));
            if let Some(d) = r.details { e.with_details(d) } else { e }
        }
        Refused::Occupied(n) => ApiError::new(Code::Conflict, format!("место занято: сначала удалите компонент {n} или замените его")).with_details(serde_json::json!({ "occupied": n })),
        Refused::Dependents(v) => dependents(&format!("компонент {name} нужен"), &v),
        Refused::NoSpace { need, have } => no_space(need, have),
        Refused::Closed => action_error(name, ActionError::Closed),
    }
}

/// Модуль нужен этим (Q6); `what` — что именно нужно.
pub(crate) fn dependents(what: &str, v: &[ModuleName]) -> ApiError {
    let list = v.iter().map(ModuleName::as_str).collect::<Vec<_>>().join(", ");
    ApiError::new(Code::Conflict, format!("{what} компонентам: {list}")).with_details(serde_json::json!({ "dependents": v }))
}

/// Место (B9), байт.
pub(crate) fn no_space(need: u64, have: u64) -> ApiError {
    ApiError::new(Code::NoSpace, format!("не хватает места: нужно {need} байт, есть {have}")).with_details(serde_json::json!({ "need": need, "have": have }))
}

pub(crate) fn action_error(name: &str, e: ActionError) -> ApiError {
    match e {
        ActionError::NotFound => ApiError::new(Code::NotFound, format!("компонента {name} нет")),
        ActionError::Conflict(state) => ApiError::new(Code::Conflict, format!("компонент {name}: действие не применимо в этом состоянии"))
            .with_details(serde_json::json!({ "state": state })),
        ActionError::Prior(state, why) => ApiError::new(Code::Conflict, why).with_details(serde_json::json!({ "state": state })),
        ActionError::Closed => ApiError::new(Code::Unavailable, "компоненты остановлены"),
        ActionError::Io(m) => ApiError::new(Code::Internal, m),
    }
}

pub(super) async fn module_start(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    a.modules.start(&name).await.map_err(|e| action_error(&name, e))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn module_stop(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    a.modules.stop(&name).await.map_err(|e| action_error(&name, e))?;
    Ok(StatusCode::NO_CONTENT)
}

pub(super) async fn module_reset(State(a): State<App>, Path(name): Path<String>) -> Result<StatusCode, ApiError> {
    a.modules.resettable(&name).await.map_err(|e| action_error(&name, e))?;
    // Раньше настроек: отказ роутера сброс останавливает.
    if let Ok(n) = name.parse() {
        a.tunnels.ndms().close_adopted(&n).await.map_err(install::unremoved)?;
        a.ports.forget(&n).await.map_err(port_refused)?;
        a.publications.forget(&n).await.map_err(publication_refused)?;
    }
    a.modules.reset(&name).await.map_err(|e| action_error(&name, e))?;
    Ok(StatusCode::NO_CONTENT)
}
