//! Ручки связи и трафика: поток клиентов одного сервера и сброс счётчика (B29, B30, B44).

use std::convert::Infallible;
use std::time::Duration;

use awgm_proto::clock::unix_now;
use awgm_proto::fail::Fail;
use awgm_proto::name::OwnId;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::response::sse::{Event, KeepAlive, Sse};
use futures_util::stream::{self, Stream, StreamExt};
use serde::Serialize;
use tokio::time::{MissedTickBehavior, interval};

use crate::api::server_id;
use crate::live::{Stat, Stats, read};
use crate::ops::St;

const TICK: Duration = Duration::from_secs(10);
/// Имя события; страница подписана на него.
const EVENT: &str = "awgserver.peers";

#[derive(Serialize)]
struct PeersEvent {
    server: OwnId,
    peers: Vec<PeerLive>,
}

#[derive(Serialize)]
struct PeerLive {
    id: String,
    #[serde(flatten)]
    stat: Stat,
}

/// Событие на каждый тик (`now`), по которому прочиталось. Кончается с сервером и с модулем.
fn feed<T>(st: St, id: OwnId, ticks: T) -> impl Stream<Item = PeersEvent> + Send
where
    T: Stream<Item = u64> + Send + Unpin + 'static,
{
    stream::unfold((st, id, ticks), |(mut st, id, mut ticks)| async move {
        loop {
            let now = tokio::select! {
                _ = st.down.changed() => return None,
                now = ticks.next() => now?,
            };
            st.store.get().server(&id).ok()?;
            if let Some(stats) = read(&st, &id, now, None).await {
                return Some((event(id.clone(), stats), (st, id, ticks)));
            }
        }
    })
}

fn event(server: OwnId, stats: Stats) -> PeersEvent {
    PeersEvent { server, peers: stats.into_iter().map(|(id, stat)| PeerLive { id, stat }).collect() }
}

/// Подписка называет сервер; читается netlink, только пока она открыта — страницу закрыли, чтений нет.
pub async fn stream(State(st): State<St>, Path(id): Path<String>) -> Result<Sse<impl Stream<Item = Result<Event, Infallible>>>, Fail> {
    let id = server_id(&id)?;
    st.store.get().server(&id)?;
    let mut every = interval(TICK);
    every.set_missed_tick_behavior(MissedTickBehavior::Delay);
    let ticks = stream::unfold(every, |mut every| async move {
        every.tick().await;
        Some((unix_now(), every))
    });
    let events = feed(st, id, Box::pin(ticks))
        .map(|e| Ok(Event::default().event(EVENT).json_data(e).expect("событие — числа и строки")));
    // Непрочитанный тик события не даёт, а молчащее соединение роутер рвёт через 60 с.
    Ok(Sse::new(events).keep_alive(KeepAlive::default()))
}

pub async fn reset(State(st): State<St>, Path((id, pid)): Path<(String, String)>) -> Result<StatusCode, Fail> {
    let id = server_id(&id)?;
    st.store.get().server(&id)?.peer(&pid)?;
    read(&st, &id, unix_now(), Some(pid)).await;
    st.changed("traffic-reset").await;
    Ok(StatusCode::NO_CONTENT)
}

#[cfg(test)]
mod tests;
