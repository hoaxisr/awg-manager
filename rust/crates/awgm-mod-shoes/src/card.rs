//! The card of the overview (MODULES.md §6): the state of routing, the rules,
//! the proxies and the server each group uses.

use std::time::Duration;

use awgm_proto::card::{Card, ROWS_MAX, Row, TEXT_MAX, Text, Tone, cut, fit, l10n};
use awgm_proto::core::Core;
use awgm_proto::fail::Fail;
use awgm_proto::invalidate::invalidate;
use awgm_proto::log;
use axum::extract::State;
use axum::response::Json;

use crate::api::{NodesOut, St, read_nodes, right};
use crate::data::{Model, ProxyModel};
use crate::manager::{CHANGED, Snapshot, lock};

pub const CARD: &str = "shoes.card";

/// A change the user made through the API: the card shows it too.
pub async fn publish_change(core: &Core, resource: &str) {
    invalidate(core, resource, CHANGED).await;
    invalidate(core, CARD, CHANGED).await;
}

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

/// The groups are waited for no longer than this: the panel gives the whole card
/// 5 s, and the rows of the state must not be lost with a silent shoes.
const NODES_BUDGET: Duration = Duration::from_secs(2);

/// What a name may take of a text: the delay after it must stay.
const NAME_SHOWN: usize = TEXT_MAX - 16;

pub(crate) async fn get(State(st): State<St>) -> Result<Json<Card>, Fail> {
    let right = right(&st).await?;
    let snapshot = lock(&st.shared).snapshot.clone();
    let data = st.store.get().clone();
    let (model, proxies) = (&data.model, &data.proxies);
    let mut found = None;
    if right.held && snapshot.ready && !(model.groups.is_empty() && proxies.is_empty()) {
        match tokio::time::timeout(NODES_BUDGET, read_nodes(st, NODES_BUDGET)).await {
            Ok(Ok(nodes)) => found = Some(nodes),
            Ok(Err(e)) => log::warn(format_args!("the groups of the card were not read: {e:?}")),
            Err(_) => log::warn("the groups of the card were not read in time"),
        }
    }
    let rows = rows(right.held, right.lock.is_some(), &snapshot, model, proxies, found);
    Ok(Json(Card { rows }))
}

fn rows(
    held: bool,
    locked: bool,
    s: &Snapshot,
    model: &Model,
    proxies: &[ProxyModel],
    found: Option<NodesOut>,
) -> Vec<Row> {
    let (word, tone) = status(held, locked, s);
    let mut rows = vec![Row::new(l10n("Состояние", "Status"), word).tone(tone)];
    if held {
        rows.push(Row::new(l10n("Правил", "Rules"), model.rules.len().to_string()));
        let mut more = self::proxies::rows(proxies, model, found.as_ref());
        if let Some(found) = found {
            more.extend(groups(found, model, s));
        }
        rows.extend(fit(more, ROWS_MAX - rows.len()));
    }
    rows
}

/// A row per group: the server it uses now and its delay.
fn groups(found: NodesOut, model: &Model, s: &Snapshot) -> Vec<Row> {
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
            let title = cut(&title, NAME_SHOWN);
            let label = l10n(format!("Группа «{title}»"), format!("Group “{title}”"));
            let Some(now) = group.now else {
                return Row::new(label, "—");
            };
            let (name, delay) = match found.proxies.iter().find(|p| p.id == now) {
                Some(proxy) => {
                    let node = proxy.nodes.iter().find(|n| proxy.now.as_ref() == Some(&n.key));
                    match node {
                        Some(node) => (format!("{}: {}", proxy.name, node.name), node.delay_ms),
                        None => (proxy.name.clone(), None),
                    }
                }
                None => {
                    let tunnel = found.tunnels.iter().find(|t| t.id.to_string() == now);
                    // Of a tunnel without a connection the delay is about the past.
                    let delay = tunnel
                        .filter(|t| !s.unavailable_tunnels.contains(&t.id))
                        .and_then(|t| t.delay_ms);
                    (tunnel.and_then(|t| t.name.clone()).unwrap_or(now), delay)
                }
            };
            served(label, &name, delay)
        })
        .collect()
}

/// A server in use, with its delay where one is known.
fn served(label: awgm_proto::manifest::L10n, name: &str, delay: Option<u16>) -> Row {
    let name = cut(name, NAME_SHOWN);
    match delay {
        Some(ms) => Row::new(label, l10n(format!("{name}, {ms} мс"), format!("{name}, {ms} ms"))),
        None => Row::new(label, name),
    }
}

mod proxies;

#[cfg(test)]
#[path = "card_rows_tests.rs"]
mod tests;
