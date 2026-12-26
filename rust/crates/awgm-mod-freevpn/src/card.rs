//! Карточка «Обзора» (MODULES.md §6): свои туннели словами страницы и замена серверов.

use awgm_proto::card::{Card, ROWS_MAX, Row, TEXT_MAX, Tone, cut, fit, l10n};
use awgm_proto::check::{CheckCause, CheckState};
use awgm_proto::error::Code;
use awgm_proto::events::CoreEvent;
use awgm_proto::tunnel::{Tunnel, TunnelState};
use axum::extract::State;
use axum::response::Json;

use crate::api::{Fail, St, require_ready};
use crate::data::{HISTORY_MAX, HISTORY_SPARE, ModuleData};
use crate::runtime;
use crate::scanner_exec::unix_now;

pub(crate) const RESOURCE: &str = "freevpn.card";

/// Что карточка берёт из самого модуля. Остальное в ней — о туннелях ядра, о них говорят их события.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Shown {
    /// Свои туннели и ищется ли каждому сервер.
    own: Vec<(String, bool)>,
    /// Строка замены, когда есть туннели WARP: включена ли и сколько замен за сутки; `None` вместо
    /// числа — часы отстают от истории, считать «сутки» не по чему.
    swap: Option<(bool, Option<String>)>,
}

/// Часы, отставшие от записи о смене больше этого, не выставлены.
const CLOCK_SLACK: u64 = 300;

fn shown(st: &St) -> Shown {
    let data = st.data();
    let auto = st.auto();
    let own = data.owned.iter().map(|id| (id.clone(), auto.book.phase(id) == "running")).collect();
    let warp: Vec<&String> = data.owned.iter().filter(|id| auto.own.contains_key(*id)).collect();
    let swap = (!warp.is_empty()).then(|| {
        let on = warp.iter().any(|id| !data.autoswap_off.contains(*id));
        let now = u64::try_from(unix_now()).unwrap_or(0);
        (on, swaps_a_day(&data, &warp, now))
    });
    Shown { own, swap }
}

/// Замены за сутки по истории (B69); неподтверждённая (`unsure`) не в счёт. Истории хранится не
/// больше предела: упёрлась в него одними свежими записями — замен могло быть больше, `+`.
fn swaps_a_day(data: &ModuleData, warp: &[&String], now: u64) -> Option<String> {
    let logs = || warp.iter().filter_map(|id| data.swaps.get(*id));
    if logs().flat_map(|l| &l.items).any(|r| r.at > now.saturating_add(CLOCK_SLACK)) {
        return None;
    }
    let day_ago = now.saturating_sub(86_400);
    let count = logs().flat_map(|l| &l.items).filter(|r| !r.unsure && r.at >= day_ago).count();
    let more = logs().any(|l| {
        l.items.len() >= HISTORY_MAX + HISTORY_SPARE && l.items.iter().all(|r| r.at >= day_ago)
    });
    Some(format!("{count}{}", if more { "+" } else { "" }))
}

/// Инвалидация состояния; карточка — следом, только если изменилось показанное в ней.
pub(crate) async fn publish_state(st: &St, reason: &str) {
    runtime::publish_resource(&st.core, crate::api::RESOURCE_STATE, reason).await;
    publish_if_changed(st, reason).await;
}

async fn publish_if_changed(st: &St, reason: &str) {
    let now = shown(st);
    let changed = {
        let mut last = st.card_shown.lock().unwrap_or_else(|e| e.into_inner());
        let changed = last.as_ref() != Some(&now);
        *last = Some(now);
        changed
    };
    if changed {
        runtime::publish_resource(&st.core, RESOURCE, reason).await;
    }
}

/// Свой туннель изменился в ядре (имя, состояние, проверка) — карточку перечитать. Удаление меняет
/// список своих и доходит через [`publish_state`]; после сверки часов считается иначе «за сутки».
pub(crate) async fn on_event(st: &St, event: &CoreEvent) {
    match event {
        CoreEvent::TunnelChanged { id } if st.data().is_owned(&id.to_string()) => {
            runtime::publish_resource(&st.core, RESOURCE, "tunnel").await;
        }
        CoreEvent::ClockSet {} => publish_if_changed(st, "clock").await,
        _ => {}
    }
}

/// Слова и цвета страницы (`m_freevpn_status_*`, `tunnelStatus` в `view.ts`).
fn status(t: &Tunnel, searching: bool) -> (&'static str, &'static str, Tone) {
    let by_state = if t.state == TunnelState::Running {
        ("Работает", "Working", Tone::Ok)
    } else {
        ("Подключается", "Connecting", Tone::Warn)
    };
    if !t.enabled {
        return ("Выключен", "Off", Tone::Off);
    }
    if t.state == TunnelState::Error {
        return ("Ошибка", "Error", Tone::Err);
    }
    let last = t.check.last.as_ref();
    let swapping = ("Меняем сервер", "Switching server", Tone::Warn);
    let checking = ("Проверяем", "Checking", Tone::Warn);
    match t.check.state {
        CheckState::Ok | CheckState::Failing => ("Работает", "Working", Tone::Ok),
        CheckState::Waiting | CheckState::Down if searching => swapping,
        CheckState::Waiting => checking,
        CheckState::Down if last.is_some_and(|p| p.ok) => checking,
        CheckState::Down => match last.and_then(|p| p.cause) {
            Some(CheckCause::SkippedPlace) => ("Сервер переехал", "Server moved", Tone::Err),
            Some(CheckCause::NotWarp) => ("WARP не работает", "WARP not working", Tone::Err),
            _ => ("Нет связи", "No connection", Tone::Err),
        },
        CheckState::Paused if last.and_then(|p| p.cause) == Some(CheckCause::NoLink) => {
            ("Ждёт интернета", "Waiting for internet", Tone::Off)
        }
        CheckState::Paused | CheckState::Off => by_state,
    }
}

pub(crate) async fn get(State(st): State<St>) -> Result<Json<Card>, Fail> {
    require_ready(&st)?;
    let data = st.data();
    let tunnels = st
        .core
        .tunnels()
        .await
        .map_err(|e| Fail::common(Code::Unavailable, e.to_string()))?;
    let shown = shown(&st);
    let rows: Vec<Row> = tunnels
        .iter()
        .filter(|t| data.is_owned(&t.id.to_string()))
        .map(|t| {
            let searching = shown.own.iter().any(|(id, on)| *on && *id == t.id.to_string());
            let (ru, en, tone) = status(t, searching);
            Row::new(cut(&t.name, TEXT_MAX), l10n(ru, en)).tone(tone)
        })
        .collect();
    if rows.is_empty() {
        let none = Row::new(l10n("Туннели", "Tunnels"), l10n("Туннелей нет", "No tunnels"));
        return Ok(Json(Card { rows: vec![none.tone(Tone::Off)] }));
    }
    let swap = shown.swap.map(|(on, count)| {
        let (ru, en) = if on { ("Включена", "On") } else { ("Выключена", "Off") };
        let value = match count {
            Some(n) => l10n(format!("{ru}, замен за сутки: {n}"), format!("{en}, changes in 24 hours: {n}")),
            None => l10n(ru, en),
        };
        Row::new(l10n("Замена сервера", "Server change"), value)
    });
    let mut rows = fit(rows, ROWS_MAX - usize::from(swap.is_some()));
    rows.extend(swap);
    Ok(Json(Card { rows }))
}

#[cfg(test)]
#[path = "card_tests.rs"]
mod tests;
