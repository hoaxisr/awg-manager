//! Прокси `/api/m/<имя>/*` к сокету модуля: метод, путь, строка запроса и
//! тело — без изменений; удостоверения клиента (`Cookie`, `Authorization`) и заголовки ядра
//! модулю не уходят. Тела — потоком: SSE модуля доходит до клиента по событию, обрыв
//! клиента закрывает соединение с модулем. Ответ модуля приходит на origin панели: куки он
//! не ставит, чужим origin (CORS) его не открывает, а HTML в нём не исполняется (`nosniff`,
//! CSP `sandbox`) — интерфейс модуля идёт только через подписанный канал `ui/`.

use std::path::Path;

use awgm_proto::error::Code;
use awgm_proto::events::ModuleState;
use awgm_proto::{HEADER_CORE_VERSION, HEADER_MODULE};
use axum::body::Body;
use axum::extract::Request;
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Uri, Version};
use axum::response::{IntoResponse, Response};
use hyper_util::rt::TokioIo;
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
    if req.headers().contains_key(header::UPGRADE) {
        return ApiError::new(Code::InvalidBody, "WebSocket через прокси не поддержан").into_response();
    }
    if state != ModuleState::Running {
        return unavailable(name, state);
    }
    match send(&sock, req).await {
        Some(r) => r,
        None => unavailable(name, modules.state(name).unwrap_or(state)),
    }
}

/// Запрос модулю; `None` — сокет не открылся или соединение оборвалось до заголовков ответа.
async fn send(sock: &Path, req: Request) -> Option<Response> {
    let stream = UnixStream::connect(sock).await.ok()?;
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(stream)).await.ok()?;
    // Соединение кончается само: ответ прочитан до конца, тело ответа брошено клиентом или
    // брошено ожидание ответа — hyper закрывает сокет, задача выходит.
    tokio::spawn(conn);
    let (mut parts, body) = req.into_parts();
    strip(&mut parts.headers, &["cookie", "authorization", HEADER_CORE_VERSION, HEADER_MODULE]);
    // `from_bytes` приводит имя к нижнему регистру; `&'static str` с заглавными — паника.
    let core_version = HeaderName::from_bytes(HEADER_CORE_VERSION.as_bytes()).expect("имя заголовка годно");
    parts.headers.insert(core_version, HeaderValue::from_static(crate::VERSION));
    // Только путь и строка запроса: модулю — как клиент их прислал.
    parts.uri = parts.uri.path_and_query().cloned().map_or_else(|| Uri::from_static("/"), Uri::from);
    parts.version = Version::HTTP_11;
    let resp = tx.send_request(Request::from_parts(parts, body)).await.ok()?;
    let (mut parts, body) = resp.into_parts();
    strip(&mut parts.headers, &["set-cookie"]);
    let cors: Vec<HeaderName> = parts.headers.keys().filter(|n| n.as_str().starts_with("access-control-")).cloned().collect();
    for n in &cors {
        parts.headers.remove(n);
    }
    parts.headers.insert(header::X_CONTENT_TYPE_OPTIONS, HeaderValue::from_static("nosniff"));
    parts.headers.insert(header::CONTENT_SECURITY_POLICY, HeaderValue::from_static("sandbox"));
    Some(Response::from_parts(parts, Body::new(body)))
}

#[cfg(test)]
mod tests {
    use std::convert::Infallible;
    use std::pin::Pin;
    use std::sync::{Arc, Mutex};
    use std::task::{Context, Poll};

    use axum::Router;
    use axum::body::Bytes;
    use axum::http::{Method, StatusCode};
    use axum::response::sse::{self, Sse};
    use axum::routing::{any, get};
    use http_body_util::BodyExt;
    use serde_json::{Value, json};
    use tokio::sync::{mpsc, oneshot};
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
        let m = crate::module::spawn(Registry::of(mods), Paths { run: d.join("run"), data: d.join("data"), fetch: d.join("awgm-fetch") }, w.bus.clone(), Some(t.clone()), Boot::Run);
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
            let l = tokio::net::UnixListener::bind(m.sock(name).unwrap()).unwrap();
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

    // Мутация: без проверки `Upgrade` → запрос у модуля, красный.
    #[tokio::test]
    async fn proxy_upgrade_refused() {
        let x = px().await;
        let req = Request::builder().uri("/api/m/hello/ws").header("Connection", "upgrade").header("Upgrade", "websocket");
        let r = x.send(req, "").await;
        assert_eq!(r.status(), StatusCode::BAD_REQUEST);
        let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!(v["code"], "invalid_body");
        assert!(x.seen.lock().unwrap().is_empty());
        x.fin().await;
    }
}
