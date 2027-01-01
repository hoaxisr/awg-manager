use super::*;
use awgm_devkit::TmpDir;
use awgm_proto::{events::Publish, testkit::FakeCore};
use axum::Router;
use axum::extract::Request as AxumRequest;
use axum::http::{HeaderMap, StatusCode};
use axum::response::Response;
use http_body_util::BodyExt;
use serde_json::{Value, json};
use std::io;
use std::sync::{Arc, Mutex, PoisonError};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;
use tokio::sync::oneshot;

mod daemon_error;
mod forward;
mod groups;
mod invalidation;
mod meter;
mod sse;

#[derive(Clone)]
struct Hit {
    method: String,
    path: String,
    query: Option<String>,
    headers: HeaderMap,
    body: Bytes,
}

struct Fx {
    _dir: TmpDir,
    sock: PathBuf,
    hits: Arc<Mutex<Vec<Hit>>>,
    core: Core,
    fake: FakeCore,
}

async fn start_fircd(
    dir: &TmpDir,
    respond: impl Fn(AxumRequest) -> Response + Send + Sync + 'static,
) -> (PathBuf, Arc<Mutex<Vec<Hit>>>) {
    let sock = dir.join("firc.sock");
    let _ = std::fs::remove_file(&sock);
    let listener = tokio::net::UnixListener::bind(&sock).expect("сокет fircd");
    let hits = Arc::new(Mutex::new(Vec::new()));
    let hits_handler = hits.clone();
    let respond = Arc::new(respond);
    let app = Router::new().fallback(move |req: AxumRequest| {
        let hits = hits_handler.clone();
        let respond = respond.clone();
        async move {
            let (parts, body) = req.into_parts();
            let bytes = body.collect().await.expect("тело запроса").to_bytes();
            hits.lock()
                .unwrap_or_else(PoisonError::into_inner)
                .push(Hit {
                    method: parts.method.as_str().to_owned(),
                    path: parts.uri.path().to_owned(),
                    query: parts.uri.query().map(str::to_owned),
                    headers: parts.headers.clone(),
                    body: bytes.clone(),
                });
            respond(AxumRequest::from_parts(parts, Body::from(bytes)))
        }
    });
    tokio::spawn(async move {
        let _ = axum::serve(listener, app).await;
    });
    (sock, hits)
}

async fn fx(name: &str, respond: impl Fn(AxumRequest) -> Response + Send + Sync + 'static) -> Fx {
    let dir = TmpDir::new(name);
    let (sock, hits) = start_fircd(&dir, respond).await;
    let fake = FakeCore::start(&dir.join("core.sock")).await;
    let core = Core::new(dir.join("core.sock"), "firc".parse().expect("имя модуля"));
    Fx { _dir: dir, sock, hits, core, fake }
}

/// Прокси к отдельному сокету без запущенного fircd (для проверки недоступности).
async fn core_only(name: &str) -> (TmpDir, Core, FakeCore) {
    let dir = TmpDir::new(name);
    let fake = FakeCore::start(&dir.join("core.sock")).await;
    let core = Core::new(dir.join("core.sock"), "firc".parse().expect("имя модуля"));
    (dir, core, fake)
}

fn request(method: &str, uri: &str, headers: &[(&str, &str)], body: &str) -> Request {
    let mut builder = Request::builder().method(method).uri(uri);
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    builder.body(Body::from(body.to_owned())).expect("запрос собирается")
}

async fn read_json(resp: Response) -> (StatusCode, HeaderMap, Value) {
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.expect("тело ответа").to_bytes();
    let value = serde_json::from_slice(&bytes).unwrap_or(Value::Null);
    (parts.status, parts.headers, value)
}

async fn read_all(resp: Response) -> (StatusCode, HeaderMap, Bytes) {
    let (parts, body) = resp.into_parts();
    let bytes = body.collect().await.expect("тело ответа").to_bytes();
    (parts.status, parts.headers, bytes)
}

fn invalidations(fake: &FakeCore) -> Vec<Value> {
    fake.requests()
        .into_iter()
        .filter(|r| r.method == "POST" && r.path == "/events")
        .filter_map(|r| {
            let body = r.body;
            (body["resource"] == "firc.data").then_some(body)
        })
        .collect()
}
