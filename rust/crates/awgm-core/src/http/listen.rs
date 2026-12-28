//! `/api/listen`: выбор адреса панели, смена и подтверждение (B7–B13). Всё решает владелец слушателей
//! (`crate::listen`), здесь — разбор тела и форма ответа.

use std::net::{Ipv4Addr, SocketAddrV4};
use std::num::NonZeroU16;
use std::time::Duration;

use awgm_proto::error::Code;
use axum::Json;
use axum::extract::{ConnectInfo, State};
use axum::http::StatusCode;
use axum::http::header::CACHE_CONTROL;
use axum::response::{IntoResponse, Response};
use serde::Deserialize;
use serde_json::{Value, json};

use super::{ApiError, App, Raw, body};
use crate::auth::limit::Peer;
use crate::data;
use crate::listen::Listen;
use crate::listen::change::{Changed, Refusal};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Choose {
    port: i64,
    interfaces: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Confirm {
    token: String,
}

/// Целые секунды с округлением вверх: отсчёт в панели не кончается раньше срока.
fn secs(left: Duration) -> u64 {
    left.as_nanos().div_ceil(1_000_000_000) as u64
}

async fn shown(listen: &Listen) -> Result<Json<Value>, ApiError> {
    let v = listen.view().await.ok_or_else(|| ApiError::new(Code::Internal, "ядро останавливается"))?;
    Ok(Json(json!({
        "port": v.choice.port,
        "interfaces": v.choice.interfaces,
        "addresses": v.addresses,
        "pending": v.pending.map(|left| json!({ "leftSec": secs(left) })),
        "choices": v.choices,
        "fixed": v.fixed,
    })))
}

pub(super) async fn view(State(a): State<App>) -> Result<Json<Value>, ApiError> {
    a.listen.refresh().await;
    shown(&a.listen).await
}

pub(super) async fn put(State(a): State<App>, ConnectInfo(peer): ConnectInfo<Peer>, Raw(b): Raw) -> Result<Response, ApiError> {
    let c: Choose = body(&b)?;
    let port = u16::try_from(c.port).ok().and_then(NonZeroU16::new);
    let port = port.ok_or_else(|| ApiError::new(Code::InvalidBody, "порт — от 1 до 65535").with_details(json!({ "reason": "port" })))?;
    let to = data::Listen { port, interfaces: c.interfaces };
    Ok(match a.listen.change(to, peer.local).await.map_err(refused)? {
        Changed::Same => shown(&a.listen).await?.into_response(),
        Changed::Pending { token, left, addresses, stays } => {
            // `127.0.0.1` браузеру не адрес.
            let url = |at: &SocketAddrV4| (*at.ip() != Ipv4Addr::LOCALHOST).then(|| format!("http://{at}"));
            let urls: Vec<String> = addresses.iter().filter_map(url).collect();
            let out = json!({ "token": token.as_str(), "leftSec": secs(left), "urls": urls, "stays": stays });
            (StatusCode::ACCEPTED, [(CACHE_CONTROL, "no-store")], Json(out)).into_response()
        }
    })
}

/// Открыт без входа: на новом адресе сессии нет. Доказательство — местный адрес соединения, а не `Host` (B10).
pub(super) async fn confirm(State(a): State<App>, ConnectInfo(peer): ConnectInfo<Peer>, Raw(b): Raw) -> Result<StatusCode, ApiError> {
    let c: Confirm = body(&b)?;
    // В своей задаче: обрыв соединения оставил бы запись KeenDNS на закрытом порту.
    let done = tokio::spawn(async move {
        let done = a.listen.confirm(&c.token, peer.local).await;
        if matches!(done, Ok(true)) {
            // Ответ записи не ждёт: роутер может молчать.
            a.publications.panel_moved();
        }
        done
    });
    if done.await.unwrap_or_else(|e| Err(Refusal::Store(e.to_string()))).map_err(refused)? {
        return Ok(StatusCode::NO_CONTENT);
    }
    Err(ApiError::new(Code::Forbidden, "подтверждать нечего: ссылка просрочена или открыта не по новому адресу").with_details(json!({ "reason": "confirm" })))
}

fn refused(r: Refusal) -> ApiError {
    let reason = r.reason();
    let (code, text) = match r {
        Refusal::Empty => (Code::InvalidBody, "выберите хотя бы один интерфейс".to_owned()),
        Refusal::Unknown(id) => (Code::InvalidBody, format!("интерфейса {id} нет")),
        Refusal::External(id) => (Code::InvalidBody, format!("интерфейс {id} выходит в интернет: пароль шёл бы открытым текстом")),
        Refusal::NoAddress(id) => (Code::InvalidBody, format!("у интерфейса {id} нет адреса")),
        Refusal::Unread(id) => (Code::Conflict, format!("уровень доступа интерфейса {id} ещё не прочитан")),
        Refusal::Fixed => (Code::Conflict, "адрес задан флагом --listen".to_owned()),
        Refusal::Pending => (Code::Conflict, "смена уже ждёт подтверждения".to_owned()),
        Refusal::PortBusy(at) => (Code::Conflict, format!("адрес {at} занят")),
        Refusal::PublicationTarget => (Code::Conflict, "порт назван целью публикации KeenDNS".to_owned()),
        Refusal::IngressPort => (Code::Conflict, "порт занят входом публикаций".to_owned()),
        Refusal::ModulePort => (Code::Conflict, "порт открыт модулем".to_owned()),
        Refusal::Router(why) => (Code::Unavailable, format!("роутер не отдал список интерфейсов: {why}")),
        Refusal::Bind(at, why) => (Code::Internal, format!("адрес {at}: {why}")),
        Refusal::Store(why) => (Code::Internal, why),
    };
    ApiError::new(code, text).with_details(json!({ "reason": reason }))
}
