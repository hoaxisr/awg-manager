//! `awgm-core api` — запрос к HTTP API работающего `serve` через loopback. Ключ API — из файла:
//! аргументы видны в списке процессов. Единственный HTTP-клиент ядра, кроме транспорта RCI.

use std::io::Read;
use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt;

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
    let ["--listen", addr, rest @ ..] = args else { return Err(USAGE.to_owned()) };
    let (key_file, rest) = match rest {
        ["--key-file", f, rest @ ..] => (Some(*f), rest),
        _ => (None, rest),
    };
    // Иначе флаг стал бы методом или путём, а значение ушло бы в запрос. В тексте его нет: им мог быть ключ.
    if let Some(flag) = rest.iter().find(|a| a.starts_with("--")) {
        return Err(format!("api: неизвестный флаг {}", flag.split('=').next().unwrap_or_default()));
    }
    let [method, path, rest @ ..] = rest else { return Err(USAGE.to_owned()) };
    let body = match rest {
        [] => String::new(),
        [json] => (*json).to_owned(),
        _ => return Err(USAGE.to_owned()),
    };
    let addr: SocketAddr = addr.parse().map_err(|e| format!("--listen {addr}: {e}"))?;
    // Ключ и ответы — открытым текстом: в сеть не выходят.
    if !addr.ip().is_loopback() {
        return Err(format!("--listen {addr}: только loopback (127.0.0.1)"));
    }
    let method: Method = method.parse().map_err(|_| USAGE.to_owned())?;
    let key = key_file.map(key).transpose()?;
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().expect("tokio runtime");
    let (status, text) = rt
        .block_on(async { tokio::time::timeout(API_TIMEOUT, request(addr, key.as_deref(), method, path, body)).await })
        .map_err(|_| format!("api {addr}: нет ответа за {API_TIMEOUT:?}"))??;
    println!("{}", status.as_u16());
    if !text.is_empty() {
        println!("{text}");
    }
    if status.as_u16() >= 400 { Err(format!("api: {status}")) } else { Ok(()) }
}

/// Пустой ключ ядро сочло бы неверным: такие отказы закрывают вход. Доступный другим файл — отказ: ключ заменяет
/// пароль панели.
fn key(file: &str) -> Result<String, String> {
    let fail = |e: std::io::Error| format!("--key-file {file}: {e}");
    let mut f = std::fs::File::open(file).map_err(fail)?;
    let mode = f.metadata().map_err(fail)?.permissions().mode() & 0o777;
    if mode & 0o177 != 0 {
        return Err(format!("--key-file {file}: права {mode:o} шире 600, а ключ заменяет пароль панели: выполните chmod 600 {file}"));
    }
    let mut text = String::new();
    f.read_to_string(&mut text).map_err(fail)?;
    match text.trim() {
        "" => Err(format!("--key-file {file}: файл пуст")),
        key => Ok(key.to_owned()),
    }
}

async fn request(addr: SocketAddr, key: Option<&str>, method: Method, path: &str, body: String) -> Result<(StatusCode, String), String> {
    let fail = |e: &dyn std::fmt::Display| format!("api {addr}: {e}");
    let s = tokio::net::TcpStream::connect(addr).await.map_err(|e| fail(&e))?;
    let (mut send, conn) = hyper::client::conn::http1::handshake(hyper_util::rt::TokioIo::new(s)).await.map_err(|e| fail(&e))?;
    tokio::spawn(conn);
    let mut req = Request::builder()
        .method(method)
        .uri(path)
        .header(header::HOST, addr.to_string())
        .header(header::CONTENT_TYPE, "application/json");
    if let Some(key) = key {
        req = req.header(header::AUTHORIZATION, format!("Bearer {key}"));
    }
    let req = req.body(Full::new(Bytes::from(body))).map_err(|e| fail(&e))?;
    let resp = send.send_request(req).await.map_err(|e| fail(&e))?;
    let status = resp.status();
    let b = resp.into_body().collect().await.map_err(|e| fail(&e))?.to_bytes();
    Ok((status, String::from_utf8_lossy(&b).into_owned()))
}
