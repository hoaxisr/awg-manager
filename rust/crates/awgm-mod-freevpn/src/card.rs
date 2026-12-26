//! Карточка «Обзора» (MODULES.md §6): свои туннели словами страницы и замена серверов.

use awgm_proto::card::{Card, ROWS_MAX, Row, Tone, fit, l10n};
use awgm_proto::check::{CheckCause, CheckState};
use awgm_proto::error::Code;
use awgm_proto::events::CoreEvent;
use awgm_proto::tunnel::{Tunnel, TunnelState};
use axum::extract::State;
use axum::response::Json;

use crate::api::{Fail, St, require_ready};
use crate::runtime;
use crate::scanner_exec::unix_now;

pub(crate) const RESOURCE: &str = "freevpn.card";

/// Инвалидация состояния и следом карточки: её строки берутся из него же.
pub(crate) async fn publish_state(core: &awgm_proto::core::Core, reason: &str) {
    runtime::publish_resource(core, crate::api::RESOURCE_STATE, reason).await;
    runtime::publish_resource(core, RESOURCE, reason).await;
}

/// Свой туннель изменился в ядре (в том числе состояние его проверки) или удалён.
pub(crate) async fn on_event(st: &St, event: &CoreEvent) {
    let (CoreEvent::TunnelChanged { id }
    | CoreEvent::TunnelDeleted { id }
    | CoreEvent::TunnelCheck { id, .. }) = event
    else {
        return;
    };
    if st.data().is_owned(&id.to_string()) {
        runtime::publish_resource(&st.core, RESOURCE, "tunnel").await;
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
    let own: Vec<Tunnel> = tunnels
        .into_iter()
        .filter(|t| data.is_owned(&t.id.to_string()))
        .collect();
    let auto = st.auto();
    let rows: Vec<Row> = own
        .iter()
        .map(|t| {
            let (ru, en, tone) = status(t, auto.book.is_active(&t.id.to_string()));
            Row::new(t.name.as_str(), l10n(ru, en)).tone(tone)
        })
        .collect();
    if rows.is_empty() {
        let none = Row::new(l10n("Туннели", "Tunnels"), l10n("Туннелей нет", "No tunnels"));
        return Ok(Json(Card { rows: vec![none.tone(Tone::Off)] }));
    }
    let warp: Vec<String> = own
        .iter()
        .map(|t| t.id.to_string())
        .filter(|id| auto.own.contains_key(id))
        .collect();
    let swap = (!warp.is_empty()).then(|| {
        let day_ago = u64::try_from(unix_now()).unwrap_or(0).saturating_sub(86_400);
        let swaps = warp
            .iter()
            .filter_map(|id| data.swaps.get(id))
            .flat_map(|log| &log.items)
            .filter(|r| r.at >= day_ago)
            .count();
        let (ru, en) = if warp.iter().any(|id| !data.autoswap_off.contains(id)) {
            ("Включена", "On")
        } else {
            ("Выключена", "Off")
        };
        Row::new(
            l10n("Замена сервера", "Server change"),
            l10n(
                format!("{ru}, замен за сутки: {swaps}"),
                format!("{en}, changes in 24 hours: {swaps}"),
            ),
        )
    });
    let mut rows = fit(rows, ROWS_MAX - usize::from(swap.is_some()));
    rows.extend(swap);
    Ok(Json(Card { rows }))
}

#[cfg(test)]
#[path = "card_tests.rs"]
mod tests;
