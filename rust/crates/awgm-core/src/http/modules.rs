//! `GET /api/modules`: строка списка модулей.

use std::borrow::Cow;

use awgm_proto::card::CardDecl;
use awgm_proto::catalog::Catalog;
use awgm_proto::events::{Dep, ModuleState};
use awgm_proto::exclusive::ExclusiveState;
use awgm_proto::manifest::{L10n, MenuItem, Ui};
use awgm_proto::name::ModuleName;
use axum::Json;
use axum::extract::State;
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use super::App;
use crate::module::install::{Refused, offer};
use crate::module::{ModuleInfo, Reason, ReasonCode, Source, no_version};

/// Строка `GET /api/modules` (В9): `reason` и `stderrTail` — только у `failed`,
/// `waitingFor` — только у `waiting`, исключение — `outdated` вне каталога выпуска (B20) и сторонний
/// (Q11): причина есть и у него. У повреждённого модуля манифеста нет: название — из каталога выпуска, нет
/// там — имя; без `version`, `menu` и `ui` пусты. Так же у манифеста чужого контракта, но `version` —
/// если прочитана.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct ModuleOut<'a> {
    name: &'a ModuleName,
    #[serde(skip_serializing_if = "Option::is_none")]
    version: Option<&'a str>,
    source: &'static str,
    title: Cow<'a, L10n>,
    description: &'a L10n,
    state: ModuleState,
    #[serde(skip_serializing_if = "Option::is_none")]
    reason: Option<Reason>,
    #[serde(skip_serializing_if = "Option::is_none")]
    waiting_for: Option<&'a Dep>,
    #[serde(skip_serializing_if = "Option::is_none")]
    stderr_tail: Option<&'a [String]>,
    actions: Vec<&'static str>,
    /// «Обновить все» поставит версию из списка вместо стоящей — как в каталоге.
    update: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    exclusive: Option<ExclusiveState>,
    /// Хук удаления запустить нечем: удаление его пропустит. Обычно ключа нет.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    hookless: bool,
    /// В манифесте есть `backup`: на время сохранения копии ядро модуль останавливает. Обычно ключа нет.
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    backup_stops: bool,
    menu: &'a [MenuItem],
    ui: &'a Ui,
    /// Вход страницы модуля; страницы в общей сборке или её нет — ключа нет (panel B26).
    #[serde(skip_serializing_if = "Option::is_none")]
    entry: Option<String>,
    /// Карточка на «Обзоре», умолчания подставлены; не объявлена или манифест не прочитан — ключа нет.
    #[serde(skip_serializing_if = "Option::is_none")]
    card: Option<CardDecl>,
}

/// B25: вход есть, пока есть файл, — читается на каждый ответ. Тот же отказ модуля подряд — одной строкой журнала.
async fn entry(i: &ModuleInfo) -> Option<String> {
    let dir = i.pages.clone()?;
    match tokio::task::spawn_blocking(move || crate::ui::has_entry(&dir)).await.unwrap_or_else(|e| Err(e.into())) {
        Ok(found) => found.then(|| Some(format!("/_x/{}/{}/index.js", i.name, i.version.as_deref()?)))?,
        Err(e) => {
            static SAID: std::sync::Mutex<std::collections::BTreeMap<ModuleName, String>> = std::sync::Mutex::new(std::collections::BTreeMap::new());
            let e = e.to_string();
            let mut said = SAID.lock().unwrap_or_else(std::sync::PoisonError::into_inner);
            if said.get(&i.name) != Some(&e) {
                crate::log::warn(format_args!("модуль {}: вход страницы не читается: {e}", i.name));
                said.insert(i.name.clone(), e);
            }
            None
        }
    }
}

/// Почему модуль `outdated` и чем это кончится. Незаконченному обновлению («установите ещё раз») прежде всего нужна
/// версия, которую можно поставить.
fn outdated(i: &ModuleInfo, offered: Result<(), Refused>, unread: bool) -> Option<Reason> {
    let own = || i.reason.clone();
    match offered {
        _ if i.reason.is_some() && !i.stripped() => own(),
        Ok(()) => own(),
        Err(Refused::Misfit(_, why)) => Some(no_version(&why)),
        Err(_) if unread => own().or_else(|| Some(catalog_unread())),
        Err(_) => Some(not_in_release()),
    }
}

/// B20: прежняя версия модуля, которого в списке с сервера нет (или нет под это железо), — только удалить.
fn not_in_release() -> Reason {
    Reason::new(ReasonCode::NotInRelease, "компонента нет в списке с сервера")
}

/// Каталог выпуска пуст — не прочитан (нет файла, битый, П10): «модуля нет» было
/// бы ложью и подсказкой удалить живой модуль. Годный каталог без модулей не бывает.
fn catalog_unread() -> Reason {
    Reason::new(ReasonCode::CatalogUnread, "список компонентов не получен")
}

/// `busy` — над модулем идёт операция: действий у него нет (В1).
fn module_out<'a>(i: &'a ModuleInfo, busy: bool, update: bool, exclusive: Option<ExclusiveState>, catalog: &'a Catalog, entry: Option<String>) -> ModuleOut<'a> {
    use ModuleState::*;
    static NO_TEXT: L10n = L10n { ru: String::new(), en: String::new() };
    static NO_UI: Ui = Ui { routes: Vec::new() };
    let m = i.manifest.as_deref();
    let failed = i.state == Failed;
    // «Запустить» решает владелец модуля (F3: ожидание `requires.modules` — нет).
    let mut actions = Vec::new();
    if i.startable {
        actions.push("start");
    }
    if matches!(i.state, Starting | Running | Waiting) {
        actions.push("stop");
    }
    if m.is_some() && matches!(i.state, Stopped | Failed | Waiting | Outdated) {
        actions.push("reset");
    }
    let offered = offer(catalog, &i.name).map(drop);
    if i.source == Source::Disk {
        // Сторонний обновляется по своей ссылке (Q15); у повреждённого её не прочитать.
        if offered.is_ok() || i.name.is_third_party() && !i.broken() {
            actions.push("install");
        }
        actions.push("uninstall");
    }
    if busy {
        actions.clear();
    }
    ModuleOut {
        name: &i.name,
        version: i.version.as_deref(),
        source: match i.source {
            Source::Disk if i.name.is_third_party() => "thirdParty",
            Source::Disk => "catalog",
            #[cfg(feature = "dev")]
            Source::Flag => "flag",
        },
        title: match (m, catalog.get(i.name.as_str())) {
            (Some(m), _) => Cow::Borrowed(&m.title),
            (None, Some(e)) => Cow::Borrowed(&e.title),
            (None, None) => Cow::Owned(L10n { ru: i.name.to_string(), en: i.name.to_string() }),
        },
        description: m.map_or(&NO_TEXT, |m| &m.description),
        state: i.state,
        reason: match i.state {
            Failed => i.reason.clone(),
            Outdated => outdated(i, offered, catalog.modules.is_empty()),
            _ => None,
        },
        waiting_for: i.waiting_for.as_ref().filter(|_| i.state == Waiting),
        stderr_tail: failed.then_some(i.stderr_tail.as_slice()),
        actions,
        update,
        exclusive,
        hookless: i.hookless,
        backup_stops: m.is_some_and(|m| m.backup.is_some()),
        menu: m.map_or(&[], |m| &m.menu),
        ui: m.map_or(&NO_UI, |m| &m.ui),
        entry,
        card: m.and_then(|m| m.card.as_ref().map(|c| c.resolved(m))),
    }
}

pub(super) async fn modules_list(State(a): State<App>) -> Response {
    let list = a.modules.list();
    let catalog = a.installer.listing().catalog;
    let op = a.installer.view().operation;
    let mut out = Vec::with_capacity(list.len());
    for i in &list {
        let busy = op.as_ref().is_some_and(|(n, _)| n.as_ref() == Some(&i.name));
        let update = a.installer.behind(&catalog, i).await;
        out.push(module_out(i, busy, update, a.exclusive.view(&i.name).await, &catalog, entry(i).await));
    }
    Json(out).into_response()
}
