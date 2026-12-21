//! `awgm-core api` — запрос к HTTP API работающего `serve` (Р2: API только через loopback,
//! на стенде — этой командой). Единственный HTTP-клиент ядра, кроме транспорта RCI.

use std::net::SocketAddr;

use http_body_util::{BodyExt, Full};
use hyper::body::Bytes;
use hyper::{Method, Request, StatusCode, header};

use crate::cli::USAGE;
use crate::ndms::transport::RCI_QUEUE_TIMEOUT;

/// Срок запроса целиком. Ручка ждёт NDMS (снос, перезагрузка модуля), а тот — свою очередь:
/// дольше её срока ответа не будет.
const API_TIMEOUT: std::time::Duration = RCI_QUEUE_TIMEOUT;

/// `args` — всё после `api`: печать статуса и тела. Код ≠ 0 — статус ≥ 400, нет соединения
/// или срок вышел.
pub(crate) fn run(args: &[&str]) -> Result<(), String> {
    let ["--listen", addr, method, path, rest @ ..] = args else { return Err(USAGE.to_owned()) };
    let body = match rest {
        [] => String::new(),
        [json] => (*json).to_owned(),
        _ => return Err(USAGE.to_owned()),
    };
    let addr: SocketAddr = addr.parse().map_err(|e| format!("--listen {addr}: {e}"))?;
    // Как у `serve`: API без авторизации наружу не ходит.
    if !addr.ip().is_loopback() {
        return Err(format!("--listen {addr}: только loopback (127.0.0.1, ::1)"));
    }
    let method: Method = method.parse().map_err(|_| USAGE.to_owned())?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let (status, text) = rt
        .block_on(async { tokio::time::timeout(API_TIMEOUT, request(addr, method, path, body)).await })
        .map_err(|_| format!("api {addr}: нет ответа за {API_TIMEOUT:?}"))??;
    println!("{}", status.as_u16());
    if !text.is_empty() {
        println!("{text}");
    }
    if status.as_u16() >= 400 { Err(format!("api: {status}")) } else { Ok(()) }
}

async fn request(addr: SocketAddr, method: Method, path: &str, body: String) -> Result<(StatusCode, String), String> {
    let fail = |e: &dyn std::fmt::Display| format!("api {addr}: {e}");
    let s = tokio::net::TcpStream::connect(addr).await.map_err(|e| fail(&e))?;
    let (mut send, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(s)).await.map_err(|e| fail(&e))?;
    tokio::spawn(conn);
    let req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, addr.to_string())
        .header(header::CONTENT_TYPE, "application/json")
        .body(Full::new(Bytes::from(body)))
        .map_err(|e| fail(&e))?;
    let resp = send.send_request(req).await.map_err(|e| fail(&e))?;
    let status = resp.status();
    let b = resp.into_body().collect().await.map_err(|e| fail(&e))?.to_bytes();
    Ok((status, String::from_utf8_lossy(&b).into_owned()))
}
