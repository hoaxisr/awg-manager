//! Установка стороннего компонента из локального файла (`POST /api/modules/probe-file`): общее
//! для тестов пути HTTP.

use std::convert::Infallible;
use std::net::SocketAddr;
use std::pin::Pin;
use std::task::{Context, Poll};

use axum::body::Bytes;
use axum::http::StatusCode;
use sha2::{Digest, Sha256};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpStream;

use super::*;
use crate::auth::session::{COOKIE, Method, Who};
use crate::conn::{Conns, Limits};
use crate::sys::accept::Acceptor;
use crate::testutil::guarded;

/// Помощник `awgm-fetch` для локального файла: настоящие `zstd` и `tar`, строки протокола — свои.
const REAL_FILE_FETCH: &str = r#"file=${req##*\"file\":\"}
file=${file%%\"*}
if ! zstd -q -t "$file" 2>/dev/null; then
  echo "не zstd" >&2
  exit 12
fi
size=$(wc -c < "$file" | tr -d ' ')
hash=$(sha256sum "$file" | awk '{print $1}')
mkdir -p "$dir"
if ! zstd -q -d -c "$file" | tar -xf - -C "$dir" 2>/dev/null; then
  rm -rf "$dir"
  echo "битый tar" >&2
  exit 12
fi
unpacked=$(find "$dir" -type f -exec cat {} + | wc -c | tr -d ' ')
echo "download $size $size"
echo "verify"
echo "unpack $unpacked $unpacked"
echo "done $hash $size $unpacked"
"#;

/// Есть ли в `mods/` временные файлы `.upload*`.
fn has_uploads(x: &Ix) -> bool {
    let Ok(rd) = std::fs::read_dir(x.d.join("mods")) else { return false };
    rd.filter_map(Result::ok).any(|e| e.file_name().to_str().is_some_and(|n| n.starts_with(".upload")))
}

/// Стандартный `POST /api/modules/probe-file` с `Content-Type: application/octet-stream`.
fn probe_file_req(body: Body) -> Request<Body> {
    Request::builder()
        .method("POST")
        .uri("/api/modules/probe-file")
        .header("content-type", "application/octet-stream")
        .body(body)
        .unwrap()
}

/// Выполнить `oneshot`-запрос и разобрать `(статус, JSON | Null)`.
async fn send_json(app: axum::Router, req: Request<Body>) -> (u16, Value) {
    let r = app.oneshot(req).await.unwrap();
    let s = r.status().as_u16();
    let b = r.into_body().collect().await.unwrap().to_bytes();
    (s, if b.is_empty() { Value::Null } else { serde_json::from_slice(&b).unwrap() })
}

/// Запустить фоновую потоковую загрузку `probe-file` с первым фрагментом и дождаться события `probe`.
async fn start_stream_upload(x: &mut Ix, first: &'static [u8]) -> (mpsc::Sender<Bytes>, tokio::task::JoinHandle<(u16, Value)>) {
    let (tx, rx) = mpsc::channel::<Bytes>(1);
    tx.send(Bytes::from_static(first)).await.unwrap();
    let app = x.app.clone();
    let task = tokio::spawn(async move { send_json(app, probe_file_req(Body::from_stream(ChannelBody(rx)))).await });
    while *x.tap.recv().await.unwrap() != changed("probe") {}
    (tx, task)
}

/// Загрузить архив через `probe-file`, дождаться завершения и сверить `pending`.
async fn upload_and_expect_pending(x: &mut Ix, archive: Vec<u8>, name: &str, version: &str) {
    assert_eq!(x.app.clone().oneshot(probe_file_req(Body::from(archive))).await.unwrap().status(), StatusCode::ACCEPTED);
    x.finished().await;
    assert!(x.inst.view().operation.is_none());
    assert_eq!(x.pending(), Some((name.into(), version.into())));
}

/// Запустить штатный URL `probe` с фикстурой `third_archive` и дождаться завершения.
async fn probe_url_ok(x: &mut Ix, name: &str, version: &str, ch: char) {
    x.fetch(&third_archive(&x.d, name, version, ch));
    assert_eq!(x.call("POST", "/api/modules/probe", &json!({"url": URL}).to_string()).await, (202, Value::Null));
    x.finished().await;
}

/// Упаковать сторонний модуль `n` версии `v` в настоящий `.tar.zst` с правкой манифеста `f`.
fn build_pkg(d: &Path, n: &str, v: &str, f: impl FnOnce(&mut Manifest, &Path)) -> (Vec<u8>, String) {
    let src = d.join("tree").join(n);
    let _ = std::fs::remove_dir_all(&src);
    tree(d, n, |m| {
        third(m, v);
        f(m, &src);
    });
    let bytes = awgm_devkit::tar_zst(&src);
    let sum = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    (bytes, sum)
}

/// Два фрагмента через канал ёмкости 1: возврат гарантирует, что временный файл создан и тело
/// уже читается.
async fn reading(tx: &mpsc::Sender<Bytes>) {
    for part in [b"b", b"c"] {
        tx.send(Bytes::from_static(part)).await.unwrap();
    }
}

/// Поднять реальный HTTP/1.1 сервер с допуском `guard::admit` и сессией администратора.
fn start_http(x: &Ix) -> (SocketAddr, String, Conns, tokio::task::JoinHandle<()>) {
    let stack = guarded(x.app.clone(), x.access.auth.clone(), x.m.clone());
    let at = Acceptor::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = at.local_addr().unwrap();
    let conns = Conns::new(stack, Limits::PANEL);
    let accept = conns.accept(at);
    let token = x.access.auth.sessions.create(Who { login: "admin".into(), method: Method::Router }, None);
    (addr, format!("{COOKIE}={token}"), conns, accept)
}

/// Выполнить настоящий HTTP/1.1 запрос по TCP с `Connection: close`.
async fn http_req(addr: SocketAddr, method: &str, path: &str, headers: &[(&str, &str)], body: &[u8]) -> (u16, Value) {
    let mut raw = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\nContent-Length: {}\r\n", body.len()).into_bytes();
    for (k, v) in headers {
        raw.extend_from_slice(format!("{k}: {v}\r\n").as_bytes());
    }
    raw.extend_from_slice(b"\r\n");
    raw.extend_from_slice(body);
    let mut s = TcpStream::connect(addr).await.unwrap();
    s.write_all(&raw).await.unwrap();
    let mut out = Vec::new();
    s.read_to_end(&mut out).await.unwrap();
    let end = out.windows(4).position(|w| w == b"\r\n\r\n").expect("нет конца заголовков ответа");
    let head = std::str::from_utf8(&out[..end]).unwrap();
    let status: u16 = head.lines().next().unwrap().split_whitespace().nth(1).unwrap().parse().unwrap();
    let payload = &out[end + 4..];
    (status, if payload.is_empty() { Value::Null } else { serde_json::from_slice(payload).unwrap() })
}

struct ChannelBody(mpsc::Receiver<Bytes>);

impl futures_core::Stream for ChannelBody {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        self.0.poll_recv(cx).map(|c| c.map(Ok))
    }
}

mod cancel;
mod flow;
mod refusals;
