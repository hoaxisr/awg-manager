//! Прокси `/api/m/<имя>/*` к сокету модуля: метод, путь, строка запроса и
//! тело — без изменений; удостоверения клиента (`Cookie`, `Authorization`) и заголовки ядра
//! модулю не уходят. Тела — потоком: SSE модуля доходит до клиента по событию, обрыв
//! клиента закрывает соединение с модулем. WebSocket после ответа 101 — туннель до конца любой
//! из сторон. Ответ модуля приходит на origin панели: куки он
//! не ставит, чужим origin (CORS) его не открывает, а HTML в нём не исполняется (`nosniff`,
//! CSP `sandbox`) — интерфейс модуля идёт только через подписанный канал `ui/`.

use std::path::Path;

use awgm_proto::error::Code;
use awgm_proto::events::ModuleState;
use awgm_proto::{HEADER_CORE_VERSION, HEADER_MODULE};
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode, Uri, Version};
use axum::response::{IntoResponse, Response};
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite, copy, split};
use tokio::net::UnixStream;

use super::Modules;
use crate::http::ApiError;

/// Заголовки одного соединения (RFC 9110 §7.6.1): не пересылаются ни в одну сторону.
const HOP_BY_HOP: [HeaderName; 8] = [
    header::CONNECTION,
    HeaderName::from_static("keep-alive"),
    header::PROXY_AUTHENTICATE,
    header::PROXY_AUTHORIZATION,
    header::TE,
    header::TRAILER,
    header::TRANSFER_ENCODING,
    header::UPGRADE,
];

/// Снимает заголовки соединения, названные в `Connection` (имена собираются до его снятия),
/// и `extra`.
fn strip(h: &mut HeaderMap, extra: &[&str]) {
    let named: Vec<HeaderName> = h
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|t| HeaderName::from_bytes(t.trim().as_bytes()).ok())
        .collect();
    for n in HOP_BY_HOP.iter().chain(&named) {
        h.remove(n);
    }
    for n in extra {
        h.remove(*n);
    }
}

fn unavailable(name: &str, state: ModuleState) -> Response {
    ApiError::new(Code::ModuleUnavailable, format!("модуль {name} не работает"))
        .with_details(serde_json::json!({ "state": state }))
        .into_response()
}

pub async fn forward(modules: &Modules, name: &str, req: Request) -> Response {
    let (Some(state), Some(sock)) = (modules.state(name), modules.sock(name)) else {
        return ApiError::new(Code::NotFound, format!("модуля {name} нет")).into_response();
    };
    let upgrade = req.headers().get(header::UPGRADE);
    let ws = upgrade.is_some();
    // Смены протокола в HTTP/1.0 нет (RFC 9110 §7.8).
    if upgrade.is_some_and(|v| !v.as_bytes().eq_ignore_ascii_case(b"websocket") || req.method() != Method::GET || req.version() != Version::HTTP_11) {
        return ApiError::new(Code::InvalidBody, "Upgrade: только websocket, запросом GET по HTTP/1.1").into_response();
    }
    if state != ModuleState::Running {
        return unavailable(name, state);
    }
    match send(&sock, req, ws).await {
        Some(r) => r,
        None => unavailable(name, modules.state(name).unwrap_or(state)),
    }
}

/// `strip` снимает и эти два: при WebSocket они ставятся заново в обе стороны.
fn set_upgrade(h: &mut HeaderMap) {
    h.insert(header::CONNECTION, HeaderValue::from_static("upgrade"));
    h.insert(header::UPGRADE, HeaderValue::from_static("websocket"));
}

/// Запрос модулю; `None` — сокет не открылся или соединение оборвалось до заголовков ответа.
/// `ws` — рукопожатие WebSocket: ответ 101 открывает туннель, любой другой — обычный.
async fn send(sock: &Path, mut req: Request, ws: bool) -> Option<Response> {
    let stream = UnixStream::connect(sock).await.ok()?;
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.ok()?;
    // Соединение кончается само: ответ прочитан до конца, тело ответа брошено клиентом или
    // брошено ожидание ответа — hyper закрывает сокет, задача выходит.
    tokio::spawn(conn.with_upgrades());
    let client = hyper::upgrade::on(&mut req);
    let (mut parts, body) = req.into_parts();
    strip(&mut parts.headers, &["cookie", "authorization", HEADER_CORE_VERSION, HEADER_MODULE]);
    // `from_bytes` приводит имя к нижнему регистру; `&'static str` с заглавными — паника.
    let core_version = HeaderName::from_bytes(HEADER_CORE_VERSION.as_bytes()).expect("имя заголовка годно");
    parts.headers.insert(core_version, HeaderValue::from_static(crate::VERSION));
    if ws {
        set_upgrade(&mut parts.headers);
    }
    // Только путь и строка запроса: модулю — как клиент их прислал.
    parts.uri = parts.uri.path_and_query().cloned().map_or_else(|| Uri::from_static("/"), Uri::from);
    parts.version = Version::HTTP_11;
    let mut resp = tx.send_request(Request::from_parts(parts, body)).await.ok()?;
    let module = hyper::upgrade::on(&mut resp);
    let (mut parts, body) = resp.into_parts();
    strip(&mut parts.headers, &["set-cookie"]);
    let cors: Vec<HeaderName> = parts.headers.keys().filter(|n| n.as_str().starts_with("access-control-")).cloned().collect();
    for n in &cors {
        parts.headers.remove(n);
    }
    parts.headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    parts.headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
    if ws && parts.status == StatusCode::SWITCHING_PROTOCOLS {
        set_upgrade(&mut parts.headers);
        // Соединение клиента отдаётся после отправки 101. Не отдано (клиент ушёл) — соединение с
        // модулем закрывается.
        tokio::spawn(async move {
            if let (Ok(c), Ok(m)) = (client.await, module.await) {
                tunnel(TokioIo::new(c), TokioIo::new(m)).await;
            }
        });
    }
    Some(Response::from_parts(parts, Body::new(body)))
}

/// Байты в обе стороны, пока жива любая из сторон: конец или ошибка одной — выход, обе закрыты.
/// Не `copy_bidirectional`: тот ждёт конца обеих.
async fn tunnel<A, B>(a: A, b: B)
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let ((mut ar, mut aw), (mut br, mut bw)) = (split(a), split(b));
    tokio::select! {
        _ = copy(&mut ar, &mut bw) => {}
        _ = copy(&mut br, &mut aw) => {}
    }
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::net::SocketAddr;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};
    use std::time::Duration;

    use axum::Router;
    use axum::body::Bytes;
    use axum::response::sse::{self, Sse};
    use axum::routing::{any, get};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::{TcpListener, TcpStream, UnixListener};
    use tokio::sync::{mpsc, oneshot};
    use tokio::task::JoinHandle;
    use tower::ServiceExt;

    use super::*;
    use crate::http::{App, router};
    use crate::module::{Boot, Paths, Registry, test_module};
    use crate::ndms::hooks::{HOOKS_CAP, Hook};
    use crate::testutil::{FakeNdms, TmpDir};
    use crate::tunnel::supervisor;
    use crate::tunnel::world::test_world;

    const KN1810: &str = include_str!("../ndms/testdata/show_interface_kn1810.json");

    /// Запрос, принятый фейковым модулем: метод, путь со строкой запроса, заголовки, тело.
    type Seen = Arc<Mutex<Vec<(Method, String, HeaderMap, Bytes)>>>;

    /// Поток SSE фейкового модуля: событие 1, ожидание `go`, событие 2, конец. `Drop` — признак
    /// «соединение с модулем закрыто» (сервер модуля бросает тело ответа с соединением).
    struct ModSse {
        step: u8,
        go: oneshot::Receiver<()>,
        closed: Option<oneshot::Sender<()>>,
    }

    impl futures_core::Stream for ModSse {
        type Item = Result<sse::Event, Infallible>;

        fn poll_next(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            let ev = |n: u8| Poll::Ready(Some(Ok(sse::Event::default().event("hello.s").data(json!({"step": n}).to_string()))));
            match self.step {
                0 => {
                    self.step = 1;
                    ev(1)
                }
                1 => {
                    let _ = std::task::ready!(Pin::new(&mut self.go).poll(cx));
                    self.step = 2;
                    ev(2)
                }
                _ => Poll::Ready(None),
            }
        }
    }

    impl Drop for ModSse {
        fn drop(&mut self) {
            if let Some(tx) = self.closed.take() {
                let _ = tx.send(());
            }
        }
    }

    type SseSlot = Arc<Mutex<Option<(oneshot::Receiver<()>, oneshot::Sender<()>)>>>;

    struct Px {
        _f: FakeNdms,
        _d: TmpDir,
        m: Modules,
        app: Router,
        seen: Seen,
        sse: SseSlot,
        _hooks: mpsc::Sender<Hook>,
    }

    /// Модули-скрипты: `hello` готов (`running`), `slow` не готов (`starting`), `bad` падает до
    /// готовности (`failed`); на сокете каждого — фейковый сервер модуля.
    async fn px() -> Px {
        let f = FakeNdms::start(KN1810).await;
        let d = TmpDir::new("proxy");
        let (w, _rec, _dns, _wg) = test_world(&f, &d).await;
        let (hooks, rx) = mpsc::channel(HOOKS_CAP);
        let t = supervisor::spawn(w.clone(), rx, Box::new(std::fs::File::open("/dev/urandom").unwrap()), || 1);
        let mods = vec![
            test_module(&d, "hello", "exec sleep 1000"),
            test_module(&d, "slow", "exec sleep 1000"),
            test_module(&d, "bad", "exit 1"),
        ];
        let mut tap = w.bus.tap();
        let m = crate::module::spawn(Registry::of(mods), Paths { run: d.join("run"), data: d.join("data") }, w.bus.clone(), Some(t.clone()), Boot::Run);
        m.ready(&"hello".parse().unwrap(), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
        while m.state("bad") != Some(ModuleState::Failed) {
            tap.recv().await.unwrap();
        }
        assert_eq!(m.state("hello"), Some(ModuleState::Running));
        let (seen, sse): (Seen, SseSlot) = Default::default();
        let (s, slot) = (seen.clone(), sse.clone());
        let record = move |req: Request| async move {
            let (p, body) = req.into_parts();
            let b = body.collect().await.unwrap().to_bytes();
            s.lock().unwrap().push((p.method, p.uri.to_string(), p.headers, b));
            (
                [
                    ("x-mod", "1"),
                    ("connection", "keep-alive, x-hop"),
                    ("x-hop", "1"),
                    ("keep-alive", "timeout=5"),
                    ("set-cookie", "sid=evil"),
                    ("access-control-allow-origin", "*"),
                    ("access-control-allow-credentials", "true"),
                    ("content-type", "text/html"),
                    ("content-security-policy", "default-src *"),
                ],
                "<script>alert(1)</script>",
            )
        };
        let fake = Router::new()
            .route("/api/m/hello/err409", any(|| async { (StatusCode::CONFLICT, r#"{"code":"version_mismatch","message":"m"}"#) }))
            .route("/api/m/hello/err400", any(|| async { (StatusCode::BAD_REQUEST, r#"{"code":"hello.note_too_long","message":"m"}"#) }))
            .route(
                "/api/m/hello/sse",
                get(move || async move {
                    let (go, closed) = slot.lock().unwrap().take().unwrap();
                    Sse::new(ModSse { step: 0, go, closed: Some(closed) })
                }),
            )
            .fallback(record);
        // Фейк слушает и сокеты `slow` и `bad`: запрос в обход проверки состояния дошёл бы.
        for name in ["hello", "slow", "bad"] {
            let l = UnixListener::bind(m.sock(name).unwrap()).unwrap();
            let fake = fake.clone();
            tokio::spawn(async move { axum::serve(l, fake).await });
        }
        let exclusive = crate::module::exclusive::Exclusive::new(w.store.clone(), w.bus.clone(), d.join("root"), Registry::of(Vec::new()));
        let app = router(App { tunnels: t, modules: m.clone(), exclusive, bus: w.bus.clone(), installer: crate::module::install::Installer::idle(crate::module::disk::empty_catalog()) });
        Px { _f: f, _d: d, m, app, seen, sse, _hooks: hooks }
    }

    impl Px {
        async fn send(&self, req: axum::http::request::Builder, body: &str) -> Response {
            self.app.clone().oneshot(req.body(Body::from(body.to_owned())).unwrap()).await.unwrap()
        }

        async fn call(&self, method: &str, path: &str) -> (StatusCode, Value) {
            let r = self.send(Request::builder().method(method).uri(path), "").await;
            let s = r.status();
            let b = r.into_body().collect().await.unwrap().to_bytes();
            (s, serde_json::from_slice(&b).unwrap_or(Value::Null))
        }

        async fn fin(self) {
            self.m.shutdown().await;
        }
    }

    /// Следующий кадр SSE (до `\n\n`) из тела.
    async fn frame(body: &mut Body, buf: &mut Vec<u8>) -> String {
        loop {
            if let Some(i) = buf.windows(2).position(|w| w == b"\n\n") {
                let f: Vec<u8> = buf.drain(..i + 2).collect();
                return String::from_utf8(f).unwrap();
            }
            let f = body.frame().await.expect("поток кончился").unwrap();
            buf.extend_from_slice(f.data_ref().unwrap());
        }
    }

    // Мутация: модулю путь без префикса `/api/m/hello` → путь у модуля другой, красный.
    #[tokio::test]
    async fn proxy_forwards_path_query_method_body_unchanged() {
        let x = px().await;
        let r = x.send(Request::builder().method("PUT").uri("/api/m/hello/note?x=1"), "тело\u{0}байты").await;
        assert_eq!(r.status(), StatusCode::OK);
        assert_eq!(r.headers().get("x-mod").map(|v| v.as_bytes()), Some(&b"1"[..]));
        assert!(r.headers().get("connection").is_none(), "{:?}", r.headers());
        let b = r.into_body().collect().await.unwrap().to_bytes();
        assert_eq!(&b[..], b"<script>alert(1)</script>");
        let seen = x.seen.lock().unwrap().clone();
        assert_eq!(seen.len(), 1);
        let (m, uri, _, body) = &seen[0];
        assert_eq!((m.as_str(), uri.as_str(), &body[..]), ("PUT", "/api/m/hello/note?x=1", "тело\u{0}байты".as_bytes()));
        x.fin().await;
    }

    // Ответ модуля на origin панели: куки не ставятся, HTML не исполняется; hop-by-hop и
    // названные в `Connection` — сняты. Мутация: не снимать `Set-Cookie` / без `nosniff` /
    // без CSP / без разбора `Connection` / не снимать `access-control-*` → красный.
    #[tokio::test]
    async fn proxy_response_cannot_act_on_panel_origin() {
        let x = px().await;
        let r = x.send(Request::builder().uri("/api/m/hello/page"), "").await;
        assert_eq!(r.status(), StatusCode::OK);
        let h = r.headers();
        for gone in ["set-cookie", "x-hop", "keep-alive", "connection", "access-control-allow-origin", "access-control-allow-credentials"] {
            assert!(h.get(gone).is_none(), "{gone}: {h:?}");
        }
        assert_eq!(h.get("content-type").unwrap(), "text/html");
        assert_eq!(h.get("x-content-type-options").unwrap(), "nosniff");
        assert_eq!(h.get_all("content-security-policy").iter().collect::<Vec<_>>(), ["sandbox"]);
        x.fin().await;
    }

    // Мутация: без разбора `Connection` → `x-secret` у модуля; без списка hop-by-hop →
    // `keep-alive`/`te`/`proxy-authorization` у модуля. Красный.
    #[tokio::test]
    async fn proxy_strips_request_hop_by_hop() {
        let x = px().await;
        let req = Request::builder()
            .uri("/api/m/hello/x")
            .header("Connection", "keep-alive, X-Secret")
            .header("X-Secret", "1")
            .header("Keep-Alive", "timeout=5")
            .header("TE", "trailers")
            .header("Proxy-Authorization", "Basic eDp5")
            .header("X-Custom", "1");
        assert_eq!(x.send(req, "").await.status(), StatusCode::OK);
        let h = x.seen.lock().unwrap()[0].2.clone();
        for gone in ["connection", "x-secret", "keep-alive", "te", "proxy-authorization"] {
            assert!(h.get(gone).is_none(), "{gone}: {h:?}");
        }
        assert_eq!(h.get("x-custom").unwrap(), "1");
        x.fin().await;
    }

    // Мутация: не срезать `Authorization` → он у модуля, красный.
    #[tokio::test]
    async fn proxy_strips_auth_headers_and_sets_core_version() {
        let x = px().await;
        let req = Request::builder()
            .uri("/api/m/hello/x")
            .header("Cookie", "sid=1")
            .header("Authorization", "Basic eDp5")
            .header("Awgm-Core-Version", "9")
            .header("Awgm-Module", "x")
            .header("X-Custom", "1");
        assert_eq!(x.send(req, "").await.status(), StatusCode::OK);
        let h = x.seen.lock().unwrap()[0].2.clone();
        for gone in ["cookie", "authorization", "awgm-module"] {
            assert!(h.get(gone).is_none(), "{gone}: {h:?}");
        }
        assert_eq!(h.get_all("awgm-core-version").iter().collect::<Vec<_>>(), [crate::VERSION]);
        assert_eq!(h.get("x-custom").unwrap(), "1");
        x.fin().await;
    }

    // Мутация: без проверки состояния → запрос дошёл до фейка на сокете `slow`, красный.
    #[tokio::test]
    async fn proxy_503_before_ready_and_when_failed() {
        let x = px().await;
        for (name, state) in [("slow", "starting"), ("bad", "failed")] {
            let (s, v) = x.call("GET", &format!("/api/m/{name}/x")).await;
            assert_eq!((s, v["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("module_unavailable")), "{v}");
            assert_eq!(v["details"]["state"], state, "{v}");
        }
        let (s, v) = x.call("GET", "/api/m/nope/x").await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::NOT_FOUND, Some("not_found")), "{v}");
        let (s, _) = x.call("GET", "/api/m/nope").await;
        assert_eq!(s, StatusCode::NOT_FOUND);
        assert!(x.seen.lock().unwrap().is_empty());
        x.fin().await;
    }

    #[tokio::test]
    async fn proxy_module_error_passes_through() {
        let x = px().await;
        for (path, status, code) in [("err409", StatusCode::CONFLICT, "version_mismatch"), ("err400", StatusCode::BAD_REQUEST, "hello.note_too_long")] {
            let (s, v) = x.call("POST", &format!("/api/m/hello/{path}")).await;
            assert_eq!((s, v["code"].as_str()), (status, Some(code)), "{v}");
        }
        x.fin().await;
    }

    // F16: модуль держит поток до `go` — первое событие читается до конца ответа. Мутация:
    // собрать тело (`collect`) перед ответом → чтение первого события ждёт вечно (тест висит).
    #[tokio::test]
    async fn proxy_sse_streams_before_end() {
        let x = px().await;
        let (go_tx, go) = oneshot::channel();
        let (closed, _closed_rx) = oneshot::channel();
        *x.sse.lock().unwrap() = Some((go, closed));
        let r = x.send(Request::builder().uri("/api/m/hello/sse"), "").await;
        assert_eq!(r.status(), StatusCode::OK);
        let (mut body, mut buf) = (r.into_body(), Vec::new());
        assert_eq!(frame(&mut body, &mut buf).await, "event: hello.s\ndata: {\"step\":1}\n\n");
        go_tx.send(()).unwrap();
        assert_eq!(frame(&mut body, &mut buf).await, "event: hello.s\ndata: {\"step\":2}\n\n");
        assert!(body.frame().await.is_none());
        x.fin().await;
    }

    // Review Focus 6. Мутация: тело ответа модуля перекачивается отдельной задачей без отмены
    // → обрыв клиента до модуля не доходит, признак закрытия не приходит (тест висит).
    #[tokio::test]
    async fn proxy_sse_client_drop_closes_upstream() {
        let x = px().await;
        let (_go_tx, go) = oneshot::channel();
        let (closed, closed_rx) = oneshot::channel();
        *x.sse.lock().unwrap() = Some((go, closed));
        let r = x.send(Request::builder().uri("/api/m/hello/sse"), "").await;
        let (mut body, mut buf) = (r.into_body(), Vec::new());
        frame(&mut body, &mut buf).await;
        drop(body);
        closed_rx.await.expect("модуль не увидел закрытия");
        x.fin().await;
    }

    #[tokio::test]
    async fn proxy_socket_gone_is_503() {
        let x = px().await;
        std::fs::remove_file(x.m.sock("hello").unwrap()).unwrap();
        let (s, v) = x.call("GET", "/api/m/hello/x").await;
        assert_eq!((s, v["code"].as_str()), (StatusCode::SERVICE_UNAVAILABLE, Some("module_unavailable")), "{v}");
        assert_eq!(v["details"]["state"], "running", "{v}");
        x.fin().await;
    }

    /// Граница ожидания: без неё зависший туннель — вечный тест, а не красный.
    async fn soon<F: Future>(f: F) -> F::Output {
        tokio::time::timeout(Duration::from_secs(10), f).await.expect("не дождались")
    }

    /// API на порту, как в ядре: с проверкой источника и плавной остановкой по `stop`.
    async fn listen(x: &Px) -> (SocketAddr, oneshot::Sender<()>, JoinHandle<std::io::Result<()>>) {
        let (gated, gate) = crate::http::gated();
        gate.open(x.app.clone());
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let (stop, rx) = oneshot::channel::<()>();
        let served = tokio::spawn(async move {
            axum::serve(l, gated)
                .with_graceful_shutdown(async move {
                    let _ = rx.await;
                })
                .await
        });
        (addr, stop, served)
    }

    /// Рукопожатие страницы с источника `origin` и сразу за ним — `early`.
    async fn shake(addr: SocketAddr, path: &str, origin: &str, early: &str) -> TcpStream {
        let mut c = TcpStream::connect(addr).await.unwrap();
        let req = format!(
            "GET {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nConnection: keep-alive, Upgrade\r\nUpgrade: WebSocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZQ==\r\n\r\n{early}"
        );
        c.write_all(req.as_bytes()).await.unwrap();
        c
    }

    /// Строки до пустой включительно.
    async fn head(s: &mut (impl AsyncRead + Unpin)) -> Vec<String> {
        let mut b = Vec::new();
        while !b.ends_with(b"\r\n\r\n") {
            b.push(soon(s.read_u8()).await.expect("конец до пустой строки"));
        }
        String::from_utf8(b).unwrap().split("\r\n").map(str::to_owned).collect()
    }

    async fn reads(s: &mut (impl AsyncRead + Unpin), want: &str) {
        let mut b = vec![0; want.len()];
        soon(s.read_exact(&mut b)).await.unwrap();
        assert_eq!(String::from_utf8(b).unwrap(), want);
    }

    async fn ends(s: &mut (impl AsyncRead + Unpin)) {
        assert_eq!(soon(s.read(&mut [0; 16])).await.unwrap(), 0, "не конец");
    }

    /// Открытый туннель `hello`: клиент, модуль и то, что каждый из них увидел в рукопожатии.
    async fn opened(x: &Px, addr: SocketAddr) -> (TcpStream, UnixStream, Vec<String>, Vec<String>) {
        let sock = x.m.sock("hello").unwrap();
        std::fs::remove_file(&sock).unwrap();
        let l = UnixListener::bind(&sock).unwrap();
        let mut c = shake(addr, "/api/m/hello/ws?cols=80", &format!("http://{addr}"), "ввод").await;
        let (mut m, _) = soon(l.accept()).await.unwrap();
        let req = head(&mut m).await;
        let resp = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
                    Sec-WebSocket-Accept: x\r\nSet-Cookie: sid=evil\r\n\r\nвывод";
        m.write_all(resp.as_bytes()).await.unwrap();
        let resp = head(&mut c).await;
        // Байты, пришедшие одним куском с рукопожатием, не теряются.
        reads(&mut m, "ввод").await;
        reads(&mut c, "вывод").await;
        (c, m, req, resp)
    }

    fn has(h: &[String], line: &str) -> bool {
        h.iter().any(|l| l == line)
    }

    // Мутации: не ставить `Connection`/`Upgrade` заново модулю; клиенту; соединение с модулем без
    // `with_upgrades` → красный.
    #[tokio::test]
    async fn proxy_upgrade_tunnels_bytes_both_ways() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        let (mut c, mut m, req, resp) = opened(&x, addr).await;
        assert_eq!(req[0], "GET /api/m/hello/ws?cols=80 HTTP/1.1");
        for l in ["connection: upgrade", "upgrade: websocket", "sec-websocket-version: 13", "sec-websocket-key: dGhlIHNhbXBsZQ=="] {
            assert!(has(&req, l), "{l}: {req:?}");
        }
        assert!(has(&req, &format!("awgm-core-version: {}", crate::VERSION)), "{req:?}");
        assert_eq!(resp[0], "HTTP/1.1 101 Switching Protocols");
        for l in ["connection: upgrade", "upgrade: websocket", "sec-websocket-accept: x"] {
            assert!(has(&resp, l), "{l}: {resp:?}");
        }
        assert!(!resp.iter().any(|l| l.starts_with("set-cookie")), "{resp:?}");
        for i in 0..3 {
            c.write_all(format!("к модулю {i}").as_bytes()).await.unwrap();
            reads(&mut m, &format!("к модулю {i}")).await;
            m.write_all(format!("к клиенту {i}").as_bytes()).await.unwrap();
            reads(&mut c, &format!("к клиенту {i}")).await;
        }
        drop(c);
        ends(&mut m).await;
        x.fin().await;
    }

    // Мутация: `Upgrade` мимо `strip` → `Cookie` у модуля, красный.
    #[tokio::test]
    async fn proxy_upgrade_strips_credentials() {
        let x = px().await;
        let req = Request::builder()
            .uri("/api/m/hello/x")
            .header("Connection", "upgrade, X-Secret")
            .header("Upgrade", "websocket")
            .header("X-Secret", "1")
            .header("Cookie", "sid=1")
            .header("Authorization", "Basic eDp5");
        assert_eq!(x.send(req, "").await.status(), StatusCode::OK);
        let h = x.seen.lock().unwrap()[0].2.clone();
        for gone in ["cookie", "authorization", "x-secret"] {
            assert!(h.get(gone).is_none(), "{gone}: {h:?}");
        }
        assert_eq!(h.get_all("connection").iter().collect::<Vec<_>>(), ["upgrade"]);
        x.fin().await;
    }

    // Мутации: снять условие метода, значения или версии → запрос у модуля, красный.
    #[tokio::test]
    async fn proxy_upgrade_non_websocket_refused() {
        let x = px().await;
        for (method, to, version) in [("GET", "h2c", Version::HTTP_11), ("GET", "", Version::HTTP_11), ("POST", "websocket", Version::HTTP_11), ("GET", "websocket", Version::HTTP_10)] {
            let req = Request::builder().method(method).version(version).uri("/api/m/hello/ws").header("Connection", "upgrade").header("Upgrade", to);
            let r = x.send(req, "").await;
            assert_eq!(r.status(), StatusCode::BAD_REQUEST, "{method} {to:?} {version:?}");
            let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
            assert_eq!(v["code"], "invalid_body");
        }
        assert!(x.seen.lock().unwrap().is_empty());
        x.fin().await;
    }

    // Мутация: 101 клиенту при любом ответе модуля → красный.
    #[tokio::test]
    async fn proxy_upgrade_refusal_passes_status() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        let mut c = shake(addr, "/api/m/hello/err409", &format!("http://{addr}"), "").await;
        let h = head(&mut c).await;
        assert_eq!(h[0], "HTTP/1.1 409 Conflict");
        assert!(has(&h, "x-content-type-options: nosniff"), "{h:?}");
        assert!(!h.iter().any(|l| l.starts_with("upgrade:")), "{h:?}");
        reads(&mut c, r#"{"code":"version_mismatch","message":"m"}"#).await;
        x.fin().await;
    }

    // Мутация: `Upgrade` — мимо проверки состояния → запрос у фейка на сокете `slow`, красный.
    #[tokio::test]
    async fn proxy_upgrade_not_running_503() {
        let x = px().await;
        for name in ["slow", "bad"] {
            let req = Request::builder().uri(format!("/api/m/{name}/ws")).header("Connection", "upgrade").header("Upgrade", "websocket");
            assert_eq!(x.send(req, "").await.status(), StatusCode::SERVICE_UNAVAILABLE, "{name}");
        }
        assert!(x.seen.lock().unwrap().is_empty());
        x.fin().await;
    }

    // Мутация: без проверки `Origin` в `http::own` → 200 от фейка, красный.
    #[tokio::test]
    async fn proxy_upgrade_foreign_origin_never_reaches_module() {
        let x = px().await;
        let (addr, _stop, _served) = listen(&x).await;
        let mut c = shake(addr, "/api/m/hello/ws", "http://127.0.0.1:1", "").await;
        assert_eq!(head(&mut c).await[0], "HTTP/1.1 403 Forbidden");
        assert!(x.seen.lock().unwrap().is_empty());
        x.fin().await;
    }

    // Открытый туннель плавную остановку HTTP не держит и её переживает; кончается он концом сокета
    // модуля — его процесс останавливают ядро и установщик. Мутация: туннель не закрывает клиента
    // после конца модуля → красный.
    #[tokio::test]
    async fn proxy_upgrade_tunnel_outlives_http_and_ends_with_module() {
        let x = px().await;
        let (addr, stop, served) = listen(&x).await;
        let (mut c, mut m, ..) = opened(&x, addr).await;
        stop.send(()).unwrap();
        soon(served).await.unwrap().unwrap();
        c.write_all(b"in").await.unwrap();
        reads(&mut m, "in").await;
        m.write_all(b"last").await.unwrap();
        drop(m);
        reads(&mut c, "last").await;
        ends(&mut c).await;
        x.fin().await;
    }

    // RF 4: конец одной стороны закрывает обе, хотя другая открыта и молчит. Мутация:
    // `copy_bidirectional` → ждёт вторую сторону, красный.
    #[tokio::test(start_paused = true)]
    async fn tunnel_returns_when_one_side_ends() {
        for mirrored in [false, true] {
            let ((a, mut gone), (b, mut silent)) = (tokio::io::duplex(64), tokio::io::duplex(64));
            gone.write_all(b"last").await.unwrap();
            drop(gone);
            let t = async {
                if mirrored { tunnel(b, a).await } else { tunnel(a, b).await }
            };
            soon(t).await;
            reads(&mut silent, "last").await;
            ends(&mut silent).await;
        }
    }
}
