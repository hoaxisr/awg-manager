//! The card of the overview (MODULES.md §6): the state of routing, the rules and
//! the server each group uses.

use awgm_proto::card::{Card, ROWS_MAX, Row, Text, Tone, fit, l10n};
use axum::extract::State;
use axum::response::Json;

use crate::api::{Fail, NodesOut, St, nodes, right};
use crate::log;
use crate::manager::{Snapshot, lock};

/// What of the state the card shows: the card is published when this changes.
pub(crate) fn key(s: &Snapshot) -> impl PartialEq + '_ {
    (
        s.running,
        s.starting,
        s.ready,
        s.last_error.as_ref().map(|e| e.code),
        s.applied,
        &s.unavailable_tunnels,
    )
}

/// The words of the page (`m_shoes_state_*`); `locked` — a service outside AWGM
/// has its lock.
fn status(held: bool, locked: bool, s: &Snapshot) -> (Text, Tone) {
    let (ru, en, tone) = if !held {
        ("Выключена", "Off", Tone::Off)
    } else if !locked && s.ready {
        ("Работает", "Working", Tone::Ok)
    } else if !locked
        && (s.running || s.starting)
        && s.last_error.as_ref().is_none_or(|e| e.code == "shoes.exited")
    {
        ("Запускается", "Starting", Tone::Off)
    } else {
        ("Не работает", "Not working", Tone::Err)
    };
    (l10n(ru, en).into(), tone)
}

pub(crate) async fn get(State(st): State<St>) -> Result<Json<Card>, Fail> {
    let right = right(&st).await?;
    let snapshot = lock(&st.shared).snapshot.clone();
    let (word, tone) = status(right.held, right.lock.is_some(), &snapshot);
    let mut rows = vec![Row::new(l10n("Состояние", "Status"), word).tone(tone)];
    if right.held {
        let model = st.store.get().model.clone();
        rows.push(Row::new(l10n("Правил", "Rules"), model.rules.len().to_string()));
        if snapshot.ready && !model.groups.is_empty() {
            match nodes(State(st)).await {
                Ok(Json(found)) => {
                    let groups = groups(found, &model, &snapshot);
                    rows.extend(fit(groups, ROWS_MAX - rows.len()));
                }
                Err(e) => log::warn(format_args!("the groups of the card were not read: {e:?}")),
            }
        }
    }
    Ok(Json(Card { rows }))
}

/// A row per group: the server it uses now and its delay.
fn groups(found: NodesOut, model: &crate::data::Model, s: &Snapshot) -> Vec<Row> {
    found
        .groups
        .into_iter()
        .map(|group| {
            let title = model
                .groups
                .iter()
                .find(|g| g.tag == group.tag)
                .and_then(|g| g.title.clone())
                .unwrap_or(group.tag);
            let label = l10n(format!("Группа «{title}»"), format!("Group “{title}”"));
            let Some(now) = group.now else {
                return Row::new(label, "—");
            };
            let tunnel = found.tunnels.iter().find(|t| t.id.to_string() == now);
            let name = tunnel.and_then(|t| t.name.clone()).unwrap_or(now);
            // Of a tunnel without a connection the delay is about the past.
            let delay = tunnel
                .filter(|t| !s.unavailable_tunnels.contains(&t.id))
                .and_then(|t| t.delay_ms);
            match delay {
                Some(ms) => Row::new(label, l10n(format!("{name}, {ms} мс"), format!("{name}, {ms} ms"))),
                None => Row::new(label, name),
            }
        })
        .collect()
}
