//! Карточка «Обзора» (B36): строка на сервер. Сама клиентов не читает — «на связи» из последнего чтения B29.

use std::sync::{Arc, Mutex};

use awgm_proto::card::{Card, Row, TEXT_MAX, Tone, cut, fit, l10n};
use awgm_proto::invalidate::invalidate;
use awgm_proto::ndms::FRESH;
use axum::extract::{RawQuery, State};
use axum::response::Json;

use crate::data::{Data, Server};
use crate::observe::{self, Listed, listed, status};
use crate::ops::St;

const RESOURCE: &str = "awgserver.card";
const ROWS: usize = 4;
const LIST: &str = "/servers/wireguard";

/// Последние строки, которые видела панель.
pub type Shown = Arc<Mutex<Option<Vec<Row>>>>;

pub async fn get(State(st): State<St>, RawQuery(query): RawQuery) -> Json<Card> {
    let rows = read(&st, query.as_deref() == Some(FRESH)).await;
    swap(&st, rows.clone());
    Json(Card { rows })
}

/// Карточку, которую спрашивали, перечитать — только если строка изменилась.
pub async fn refresh(st: &St, reason: &str) {
    // Не спрашивали — перечитывать нечего, и роутер ради этого не нужен.
    if st.shown.lock().expect("строки целы").is_none() {
        return;
    }
    let rows = read(st, false).await;
    if swap(st, rows.clone()) != Some(rows) {
        invalidate(&st.core, RESOURCE, reason).await;
    }
}

fn swap(st: &St, rows: Vec<Row>) -> Option<Vec<Row>> {
    // Под замком только замена: отравить его нечем.
    st.shown.lock().expect("строки целы").replace(rows)
}

async fn read(st: &St, fresh: bool) -> Vec<Row> {
    // Серверов нет — роутер не спрашивается.
    let list = if st.store.get().servers.is_empty() { Ok(Vec::new()) } else { listed(&st.core, fresh).await };
    rows(st, &st.store.get(), &list)
}

fn rows(st: &St, data: &Data, list: &Listed) -> Vec<Row> {
    if data.servers.is_empty() {
        return vec![Row::new(l10n("Сервер не создан", "No server yet"), "—").href(LIST)];
    }
    let mut rows = fit(data.servers.iter().map(|s| row(st, data, list, s)).collect(), ROWS);
    if data.servers.len() > ROWS {
        rows[ROWS - 1].href = Some(LIST.to_owned());
    }
    rows
}

fn row(st: &St, data: &Data, list: &Listed, s: &Server) -> Row {
    use observe::State as S;
    let (ru, en, tone) = match status(list, data, &s.id, st.is_mismatched(&s.id)).state {
        S::Running => ("Работает", "Running", Tone::Ok),
        S::Stopped => ("Выключен", "Off", Tone::Off),
        S::Missing => ("Нет на роутере", "Not on the router", Tone::Err),
        S::Mismatch => ("Не совпадает с записью", "Differs from the record", Tone::Warn),
        S::Unknown => ("Состояние неизвестно", "State unknown", Tone::Off),
    };
    let (mut ru, mut en) = (ru.to_owned(), en.to_owned());
    if let Some(last) = st.live.last(&s.id).filter(|_| tone == Tone::Ok) {
        let online = s.peers.iter().filter(|p| last.get(&p.id).is_some_and(|(on, _)| *on)).count();
        ru += &format!(" · на связи {online} из {}", s.peers.len());
        en += &format!(" · {online} of {} online", s.peers.len());
    }
    Row::new(cut(&s.name, TEXT_MAX), l10n(ru, en)).tone(tone).href(format!("{LIST}/{}", s.id))
}

#[cfg(test)]
mod tests;
