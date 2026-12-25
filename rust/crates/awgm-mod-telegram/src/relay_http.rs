//! HTTP/1.1-транспорт `tproxy`: строгий ограниченный разбор запросов по TCP,
//! маршрутизация публичных и служебных путей, мост, carrier-эндпоинты и
//! интеграция WebSocket-апгрейда. Порт `tproxy/server/server.go`.

use std::borrow::Cow;
use std::io::{self, ErrorKind, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::Arc;
use std::time::{Duration, Instant};

use crate::config::{CarrierMode, ValidatedTproxyConfig};
use crate::relay_manager::Manager;
use crate::relay_session::Session;
use crate::relay_types::{Fault, Profile};
use crate::{relay_web, relay_ws};

/// Максимальный размер тела `POST /api/v1/session` (один кадр HELLO).
const MAX_CREATE_BODY_BYTES: usize = 64;
/// Предел ожидания тела запроса (как `bodyReadDeadline` в Go).
const BODY_READ_DEADLINE: Duration = Duration::from_secs(30);
/// Предел записи ответа в сокет.
const WRITE_TIMEOUT: Duration = Duration::from_secs(30);
/// Максимальный 24-битный идентификатор потока/полосы (`frame.MaxStreamID`).
const MAX_STREAM_ID: u64 = 0x00ff_ffff;
/// Пределы строки chunked-заголовка и суммарных trailer-полей.
const MAX_CHUNK_LINE_BYTES: usize = 8192;
const MAX_TRAILER_BYTES: usize = 16 * 1024;

/// HTTP-запрос, передаваемый диспетчеру и обработчикам.
#[derive(Clone)]
pub struct Request {
    pub method: String,
    pub uri: String,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
    pub ip: String,
}

/// HTTP-ответ обработчика.
#[derive(Clone)]
pub struct Response {
    pub status: u16,
    pub headers: Vec<(String, String)>,
    pub body: Vec<u8>,
}

/// Сервер веб-прокси: конфигурация и менеджер сессий.
pub struct Server {
    cfg: ValidatedTproxyConfig,
    manager: Arc<Manager>,
}

impl Server {
    /// Создаёт сервер и его менеджер сессий.
    pub fn new(
        cfg: ValidatedTproxyConfig,
        profiles: Vec<Profile>,
        key: [u8; 32],
    ) -> Result<Arc<Self>, Fault> {
        crate::relay_session::validate_budget(&cfg.limits)?;
        let manager = Manager::new(cfg.clone(), profiles, key)?;
        Ok(Arc::new(Self { cfg, manager }))
    }

    /// Доступ к менеджеру сессий.
    pub fn manager(&self) -> &Arc<Manager> {
        &self.manager
    }

    /// Обновляет набор профилей у менеджера.
    pub fn update_profiles(self: &Arc<Self>, profiles: Vec<Profile>) -> Result<(), Fault> {
        self.manager.update_profiles(profiles)
    }

    /// Останавливает менеджер и закрывает все сессии.
    pub fn shutdown(self: &Arc<Self>) {
        self.manager.shutdown();
    }

    /// Обрабатывает один запрос без TCP-сокета.
    pub fn handle(self: &Arc<Self>, mut req: Request, admin: bool) -> Response {
        for (name, _) in &mut req.headers {
            let canonical = canonical_header_name(name);
            *name = canonical;
        }
        let route = self.classify(&mut req, admin);
        match self.execute(&req, route) {
            Dispatch::Respond(response) => response,
            Dispatch::Upgrade { .. } => {
                let protocol = request_subprotocols(&req.headers)
                    .into_iter()
                    .next()
                    .unwrap_or_default();
                let mut headers = vec![
                    ("Cache-Control".to_owned(), "no-store".to_owned()),
                    ("Upgrade".to_owned(), "websocket".to_owned()),
                    ("Connection".to_owned(), "Upgrade".to_owned()),
                ];
                if !protocol.is_empty() {
                    headers.push(("Sec-WebSocket-Protocol".to_owned(), protocol));
                }
                Response {
                    status: 101,
                    headers,
                    body: Vec::new(),
                }
            }
        }
    }

    /// Обслуживает TCP-соединение с HTTP/1.1 keep-alive и WebSocket-апгрейдом.
    pub fn serve(self: &Arc<Self>, mut stream: TcpStream, admin: bool) -> Result<(), Fault> {
        let read_header = parse_timeout(&self.cfg.timeouts.read_header, Duration::from_secs(10));
        let idle = parse_timeout(&self.cfg.timeouts.idle, Duration::from_secs(75));
        let max_header = self.cfg.limits.max_header_bytes as usize;
        let max_body = self.cfg.limits.max_body_bytes as usize;
        let mut first_request = true;

        loop {
            let wait = if first_request { read_header } else { idle };
            let wait_deadline = Instant::now() + wait;
            let first_byte = match read_byte_deadline(&mut stream, wait_deadline) {
                Ok(value) => value,
                Err(_) => return Ok(()),
            };
            let header_deadline = if first_request {
                wait_deadline
            } else {
                Instant::now() + read_header
            };
            first_request = false;

            let mut head = vec![first_byte];
            loop {
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
                if head.len() >= max_header {
                    let _ =
                        write_wire_response(&mut stream, &error_response(431), false, true, false);
                    drain_available(&mut stream);
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                    return Ok(());
                }
                match read_byte_deadline(&mut stream, header_deadline) {
                    Ok(value) => head.push(value),
                    Err(error) => {
                        if is_timeout(&error) {
                            let _ = write_wire_response(
                                &mut stream,
                                &error_response(408),
                                false,
                                true,
                                false,
                            );
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                        }
                        return Ok(());
                    }
                }
            }
            if head.len() > max_header {
                let _ = write_wire_response(&mut stream, &error_response(431), false, true, false);
                drain_available(&mut stream);
                let _ = stream.shutdown(std::net::Shutdown::Write);
                return Ok(());
            }

            let parsed = match parse_head(&head) {
                Ok(value) => value,
                Err(error) => {
                    let _ = write_wire_response(
                        &mut stream,
                        &error_response(error.status),
                        false,
                        true,
                        false,
                    );
                    drain_available(&mut stream);
                    let _ = stream.shutdown(std::net::Shutdown::Write);
                    return Ok(());
                }
            };

            let ip = client_ip(&stream, &parsed.headers);
            let mut req = Request {
                method: parsed.method,
                uri: parsed.target,
                headers: parsed.headers,
                body: Vec::new(),
                ip,
            };
            let route = self.classify(&mut req, admin);
            let mut close_after = !parsed.keep_alive;
            let mut unread_body = false;
            let mut pending_response: Option<Response> = None;

            match &route {
                Route::Admin | Route::Immediate(_) | Route::Bridge(_) => {
                    if parsed.framing.has_body() {
                        close_after = true;
                        unread_body = true;
                    }
                }
                Route::Public => {
                    let outcome = read_body_limited(
                        &mut stream,
                        parsed.framing,
                        parsed.expect_continue,
                        max_body,
                    );
                    match outcome {
                        BodyOutcome::Body(body) => req.body = body,
                        BodyOutcome::TooLarge => {
                            pending_response = Some(error_response(413));
                            close_after = true;
                            unread_body = true;
                        }
                        BodyOutcome::BadRequest => {
                            pending_response = Some(error_response(400));
                            close_after = true;
                            unread_body = true;
                        }
                        BodyOutcome::Timeout => {
                            pending_response = Some(error_response(408));
                            close_after = true;
                            unread_body = true;
                        }
                        BodyOutcome::Disconnected => return Ok(()),
                    }
                }
                Route::SessionCreate { .. } => {
                    if matches!(parsed.framing, Framing::Length(n) if n > MAX_CREATE_BODY_BYTES as u64)
                    {
                        pending_response = Some(not_found_private());
                        close_after = true;
                        unread_body = true;
                    } else {
                        let outcome = read_body_limited(
                            &mut stream,
                            parsed.framing,
                            parsed.expect_continue,
                            MAX_CREATE_BODY_BYTES,
                        );
                        match outcome {
                            BodyOutcome::Body(body) => req.body = body,
                            BodyOutcome::TooLarge
                            | BodyOutcome::BadRequest
                            | BodyOutcome::Timeout => {
                                pending_response = Some(not_found_private());
                                close_after = true;
                                unread_body = true;
                            }
                            BodyOutcome::Disconnected => return Ok(()),
                        }
                    }
                }
                Route::Up { .. } => {
                    if matches!(parsed.framing, Framing::Length(n) if n > max_body as u64) {
                        pending_response = Some(not_found_private());
                        close_after = true;
                        unread_body = true;
                    } else {
                        let outcome = read_body_limited(
                            &mut stream,
                            parsed.framing,
                            parsed.expect_continue,
                            max_body,
                        );
                        match outcome {
                            BodyOutcome::Body(body) => req.body = body,
                            BodyOutcome::TooLarge
                            | BodyOutcome::BadRequest
                            | BodyOutcome::Timeout => {
                                pending_response = Some(not_found_private());
                                close_after = true;
                                unread_body = true;
                            }
                            BodyOutcome::Disconnected => return Ok(()),
                        }
                    }
                }
                Route::Down { .. } | Route::Ws { .. } | Route::SessionDelete { .. } => {
                    if matches!(parsed.framing, Framing::Length(n) if n > 0) {
                        req.body = vec![0];
                        close_after = true;
                        unread_body = true;
                    } else {
                        let outcome = read_body_limited(
                            &mut stream,
                            parsed.framing,
                            parsed.expect_continue,
                            max_body,
                        );
                        match outcome {
                            BodyOutcome::Body(body) => req.body = body,
                            BodyOutcome::TooLarge
                            | BodyOutcome::BadRequest
                            | BodyOutcome::Timeout => {
                                pending_response = Some(not_found_private());
                                close_after = true;
                                unread_body = true;
                            }
                            BodyOutcome::Disconnected => return Ok(()),
                        }
                    }
                }
            }

            if let Some(response) = pending_response {
                let _ = write_wire_response(
                    &mut stream,
                    &response,
                    req.method == "HEAD",
                    true,
                    parsed.version == HttpVersion::Http10,
                );
                if unread_body {
                    drain_available(&mut stream);
                }
                let _ = stream.shutdown(std::net::Shutdown::Write);
                return Ok(());
            }

            if matches!(&route, Route::Public) {
                stream
                    .set_write_timeout(Some(WRITE_TIMEOUT))
                    .map_err(|_| Fault::Io)?;
                let headers = public_request_headers(&req.headers);
                let http10 = parsed.version == HttpVersion::Http10;
                if let Some(outcome) = relay_web::stream_public(
                    &self.cfg,
                    &req,
                    headers.as_ref(),
                    &mut stream,
                    close_after,
                    http10,
                ) {
                    match outcome {
                        Ok(must_close) if !close_after && !must_close => continue,
                        Ok(_) => {
                            drain_available(&mut stream);
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                            return Ok(());
                        }
                        Err(_) => {
                            drain_available(&mut stream);
                            let _ = stream.shutdown(std::net::Shutdown::Write);
                            return Err(Fault::Io);
                        }
                    }
                }
            }

            match self.execute(&req, route) {
                Dispatch::Respond(response) => {
                    write_wire_response(
                        &mut stream,
                        &response,
                        req.method == "HEAD",
                        close_after,
                        parsed.version == HttpVersion::Http10,
                    )
                    .map_err(|_| Fault::Io)?;
                    if close_after {
                        if unread_body {
                            drain_available(&mut stream);
                        }
                        let _ = stream.shutdown(std::net::Shutdown::Write);
                        return Ok(());
                    }
                }
                Dispatch::Upgrade { session, lane } => {
                    let _ = stream.set_read_timeout(None);
                    let _ = stream.set_write_timeout(None);
                    return relay_ws::upgrade(stream, &req, session, lane, &self.cfg.limits);
                }
            }
        }
    }

    fn classify(&self, req: &mut Request, admin: bool) -> Route {
        if admin {
            return Route::Admin;
        }
        let scan = relay_web::scan_with_base(
            &self.cfg.base_path,
            &req.method,
            &req.uri,
            &req.headers,
            &self.manager.profiles(),
            self.manager.tokens(),
        );
        match scan {
            Ok(None) => Route::Public,
            Ok(Some(profile)) => self.classify_private(req, Some(profile)),
            Err(_) => self.classify_private(req, None),
        }
    }

    fn classify_private(&self, req: &mut Request, bridge: Option<Profile>) -> Route {
        let host = header_first(&req.headers, "Host").unwrap_or("");
        if host != self.cfg.public_hostname
            && host.strip_suffix(":443") != Some(self.cfg.public_hostname.as_str())
        {
            return reject_private();
        }
        let base = base_prefix(&self.cfg.base_path);
        let suffix = {
            let (path, _) = split_target(&req.uri);
            transport_suffix(path, &base).map(str::to_owned)
        };
        if let Some(suffix) = suffix {
            return self.classify_api(req, &suffix);
        }
        if let Some(profile) = bridge {
            return Route::Bridge(Box::new(profile));
        }
        reject_private()
    }

    fn classify_api(&self, req: &mut Request, suffix: &str) -> Route {
        let (_, query) = split_target(&req.uri);
        if query.is_some()
            || header_count(&req.headers, "Authorization") > 1
            || header_count(&req.headers, "Sec-WebSocket-Protocol") > 1
            || (suffix != "api/v1/ws"
                && header_first(&req.headers, "Cookie").is_some_and(|value| !value.is_empty()))
        {
            return reject_private();
        }
        if suffix == "api/v1/ws" {
            return self.classify_ws(req);
        }
        let Some(authorization) = header_first(&req.headers, "Authorization") else {
            return reject_private();
        };
        let Some(token) = bearer_token(authorization) else {
            return reject_private();
        };
        match suffix {
            "api/v1/session" => self.classify_session(req, token),
            "api/v1/up" => self.classify_up(req, token),
            "api/v1/down" => self.classify_down(req, token),
            _ => reject_private(),
        }
    }

    fn classify_session(&self, req: &Request, token: &str) -> Route {
        if req.method == "DELETE" {
            if header_first(&req.headers, "Content-Type").is_some_and(|value| !value.is_empty()) {
                return reject_private();
            }
            return Route::SessionDelete {
                token: token.to_owned(),
            };
        }
        if req.method != "POST" {
            return reject_private();
        }
        let content_type = header_first(&req.headers, "Content-Type").unwrap_or("");
        if !binary_content_type(content_type) || !self.manager.has_bootstrap(token) {
            return reject_private();
        }
        Route::SessionCreate {
            token: token.to_owned(),
        }
    }

    fn classify_up(&self, req: &Request, token: &str) -> Route {
        if req.method != "POST" {
            return reject_private();
        }
        let content_type = header_first(&req.headers, "Content-Type").unwrap_or("");
        if !binary_content_type(content_type) {
            return reject_private();
        }
        let Some(sequence) = header_first(&req.headers, "X-Up-Seq").and_then(canonical_uint) else {
            return reject_private();
        };
        if sequence == 0 {
            return reject_private();
        }
        let Ok(session) = self.manager.get(token) else {
            return reject_private();
        };
        if !self.manager.observe_client_ip(&session, &request_ip(req)) {
            return reject_private();
        }
        let lane = match session.carrier_mode() {
            CarrierMode::Https => {
                if header_first(&req.headers, "X-Lane-ID").is_some_and(|value| !value.is_empty()) {
                    return reject_private();
                }
                0
            }
            CarrierMode::HttpsLanes => {
                let Some(lane) = header_first(&req.headers, "X-Lane-ID").and_then(canonical_uint)
                else {
                    return reject_private();
                };
                if lane > MAX_STREAM_ID {
                    return reject_private();
                }
                match u32::try_from(lane) {
                    Ok(value) => value,
                    Err(_) => return reject_private(),
                }
            }
            _ => return reject_private(),
        };
        Route::Up {
            session,
            sequence,
            lane,
        }
    }

    fn classify_down(&self, req: &Request, token: &str) -> Route {
        if req.method != "POST" {
            return reject_private();
        }
        if header_first(&req.headers, "Content-Type").is_some_and(|value| !value.is_empty()) {
            return reject_private();
        }
        let Some(cursor) = header_first(&req.headers, "X-Down-Cursor").and_then(canonical_uint)
        else {
            return reject_private();
        };
        let Ok(session) = self.manager.get(token) else {
            return reject_private();
        };
        if !self.manager.observe_client_ip(&session, &request_ip(req)) {
            return reject_private();
        }
        let lane = match session.carrier_mode() {
            CarrierMode::Https => {
                if header_first(&req.headers, "X-Lane-ID").is_some_and(|value| !value.is_empty()) {
                    return reject_private();
                }
                0
            }
            CarrierMode::HttpsLanes => {
                let Some(lane) = header_first(&req.headers, "X-Lane-ID").and_then(canonical_uint)
                else {
                    return reject_private();
                };
                if lane > MAX_STREAM_ID {
                    return reject_private();
                }
                match u32::try_from(lane) {
                    Ok(value) => value,
                    Err(_) => return reject_private(),
                }
            }
            _ => return reject_private(),
        };
        Route::Down {
            session,
            cursor,
            lane,
        }
    }

    fn classify_ws(&self, req: &mut Request) -> Route {
        normalize_ws_headers(req);
        if req.method != "GET" {
            return reject_private();
        }
        if header_first(&req.headers, "Authorization").is_some_and(|value| !value.is_empty()) {
            return reject_private();
        }
        let protocols = request_subprotocols(&req.headers);
        if protocols.len() != 1 {
            return reject_private();
        }
        let Some((token, lane, lanes)) = ws_credentials(&protocols[0]) else {
            return reject_private();
        };
        if !canonical_token(token) {
            return reject_private();
        }
        let Ok(session) = self.manager.get(token) else {
            return reject_private();
        };
        if !self.manager.observe_client_ip(&session, &request_ip(req)) {
            return reject_private();
        }
        let mode = session.carrier_mode();
        if (lanes && mode != CarrierMode::WebSocketLanes)
            || (!lanes && mode != CarrierMode::WebSocket)
        {
            return reject_private();
        }
        Route::Ws { session, lane }
    }

    fn execute(&self, req: &Request, route: Route) -> Dispatch {
        match route {
            Route::Admin => Dispatch::Respond(self.handle_admin(req)),
            Route::Public => {
                let headers = public_request_headers(&req.headers);
                Dispatch::Respond(relay_web::public_with_body(
                    &self.cfg,
                    &req.method,
                    &req.uri,
                    headers.as_ref(),
                    &req.body,
                ))
            }
            Route::Immediate(response) => Dispatch::Respond(*response),
            Route::Bridge(profile) => Dispatch::Respond(self.serve_bridge(req, profile.as_ref())),
            Route::SessionDelete { token } => {
                if !body_is_empty(req) || self.manager.close_token(&token).is_err() {
                    return Dispatch::Respond(not_found_private());
                }
                Dispatch::Respond(Response {
                    status: 204,
                    headers: vec![("Cache-Control".to_owned(), "no-store".to_owned())],
                    body: Vec::new(),
                })
            }
            Route::SessionCreate { token } => {
                if req.body.is_empty() || req.body.len() > MAX_CREATE_BODY_BYTES {
                    return Dispatch::Respond(not_found_private());
                }
                let created = match self.manager.create(&token, &request_ip(req), &req.body) {
                    Ok(value) => value,
                    Err(Fault::Limit) => return Dispatch::Respond(retry_unavailable()),
                    Err(_) => return Dispatch::Respond(not_found_private()),
                };
                let mode = created.session.carrier_mode().as_str().to_owned();
                let len = created.welcome.len();
                Dispatch::Respond(Response {
                    status: 200,
                    headers: vec![
                        (
                            "Content-Type".to_owned(),
                            "application/octet-stream".to_owned(),
                        ),
                        ("Cache-Control".to_owned(), "no-store".to_owned()),
                        ("X-Session-Token".to_owned(), created.token),
                        ("X-Carrier-Mode".to_owned(), mode),
                        ("X-Down-Cursor".to_owned(), "0".to_owned()),
                        ("Content-Length".to_owned(), len.to_string()),
                    ],
                    body: created.welcome,
                })
            }
            Route::Up {
                session,
                sequence,
                lane,
            } => {
                if req.body.is_empty() || req.body.len() > self.cfg.limits.max_body_bytes as usize {
                    return Dispatch::Respond(not_found_private());
                }
                match session.process_up(lane, sequence, &req.body) {
                    Ok(ack) => Dispatch::Respond(Response {
                        status: 204,
                        headers: vec![
                            ("Cache-Control".to_owned(), "no-store".to_owned()),
                            ("X-Up-Ack".to_owned(), ack.to_string()),
                        ],
                        body: Vec::new(),
                    }),
                    Err(Fault::Backpressure | Fault::Concurrent) => {
                        Dispatch::Respond(retry_unavailable())
                    }
                    Err(_) => Dispatch::Respond(not_found_private()),
                }
            }
            Route::Down {
                session,
                cursor,
                lane,
            } => {
                if !body_is_empty(req) {
                    return Dispatch::Respond(not_found_private());
                }
                match session.poll(lane, cursor) {
                    Ok((body, next, lane_closed)) => {
                        let mut headers = vec![
                            ("Cache-Control".to_owned(), "no-store".to_owned()),
                            ("X-Down-Cursor".to_owned(), next.to_string()),
                        ];
                        if lane_closed {
                            headers.push(("X-Lane-Closed".to_owned(), "1".to_owned()));
                        }
                        if body.is_empty() {
                            return Dispatch::Respond(Response {
                                status: 204,
                                headers,
                                body,
                            });
                        }
                        headers.push((
                            "Content-Type".to_owned(),
                            "application/octet-stream".to_owned(),
                        ));
                        headers.push(("Content-Length".to_owned(), body.len().to_string()));
                        Dispatch::Respond(Response {
                            status: 200,
                            headers,
                            body,
                        })
                    }
                    Err(Fault::Concurrent) => Dispatch::Respond(retry_unavailable()),
                    Err(_) => Dispatch::Respond(not_found_private()),
                }
            }
            Route::Ws { session, lane } => {
                if !body_is_empty(req) {
                    return Dispatch::Respond(not_found_private());
                }
                Dispatch::Upgrade { session, lane }
            }
        }
    }

    fn serve_bridge(&self, req: &Request, profile: &Profile) -> Response {
        let Ok(token) = self.manager.issue_bootstrap(profile, &request_ip(req)) else {
            return not_found_private();
        };
        let Ok(page) = relay_web::render(
            &self.cfg.public_hostname,
            &self.cfg.base_path,
            &token,
            profile.carrier_mode.as_str(),
            self.cfg.limits.carrier_batch_bytes as usize,
        ) else {
            return not_found_private();
        };
        let csp = page.csp;
        let html = page.html;
        let len = html.len();
        Response {
            status: 200,
            headers: vec![
                (
                    "Content-Type".to_owned(),
                    "text/html; charset=utf-8".to_owned(),
                ),
                ("Content-Security-Policy".to_owned(), csp),
                ("Cache-Control".to_owned(), "no-store".to_owned()),
                ("Referrer-Policy".to_owned(), "no-referrer".to_owned()),
                ("X-Content-Type-Options".to_owned(), "nosniff".to_owned()),
                ("X-DNS-Prefetch-Control".to_owned(), "off".to_owned()),
                (
                    "Permissions-Policy".to_owned(),
                    relay_web::PERMISSIONS_POLICY.to_owned(),
                ),
                ("Content-Length".to_owned(), len.to_string()),
            ],
            body: html,
        }
    }

    fn handle_admin(&self, req: &Request) -> Response {
        let (path, _) = split_target(&req.uri);
        match path {
            "/healthz" => {
                if req.method != "GET" {
                    return plain_error(405, "method not allowed");
                }
                let body = "ok\n".to_owned();
                let headers = vec![
                    (
                        "Content-Type".to_owned(),
                        "text/plain; charset=utf-8".to_owned(),
                    ),
                    ("Content-Length".to_owned(), body.len().to_string()),
                ];
                Response {
                    status: 200,
                    headers,
                    body: body.into_bytes(),
                }
            }
            "/readyz" => {
                if req.method != "GET" {
                    return plain_error(405, "method not allowed");
                }
                let timeout =
                    parse_timeout(&self.cfg.timeouts.backend_dial, Duration::from_secs(5));
                for profile in self.manager.profiles() {
                    let Ok(address) = profile.backend.parse::<SocketAddr>() else {
                        return plain_error(503, "backend unavailable");
                    };
                    if TcpStream::connect_timeout(&address, timeout).is_err() {
                        return plain_error(503, "backend unavailable");
                    }
                }
                let body = "ready\n".to_owned();
                Response {
                    status: 200,
                    headers: vec![
                        (
                            "Content-Type".to_owned(),
                            "text/plain; charset=utf-8".to_owned(),
                        ),
                        ("Content-Length".to_owned(), body.len().to_string()),
                    ],
                    body: body.into_bytes(),
                }
            }
            "/metrics" => {
                if req.method != "GET" {
                    return plain_error(405, "method not allowed");
                }
                let metrics = self.manager.metrics();
                let capacity = self.manager.capacity();
                let body = format!(
                    "tproxy_sessions_live {}\n\
tproxy_streams_live {}\n\
tproxy_backend_dials_in_flight {}\n\
tproxy_pending_bytes {}\n\
tproxy_pending_items {}\n\
tproxy_sessions_created_total {}\n\
tproxy_sessions_closed_total {}\n\
tproxy_streams_opened_total {}\n\
tproxy_streams_rejected_total {}\n\
tproxy_backend_dial_failures_total {}\n\
tproxy_bytes_up_total {}\n\
tproxy_bytes_down_total {}\n\
tproxy_limit_hits_total {}\n",
                    capacity.sessions,
                    capacity.streams,
                    capacity.backend_dials_in_flight,
                    capacity.pending_bytes,
                    capacity.pending_items,
                    metrics.sessions_created,
                    metrics.sessions_closed,
                    metrics.streams_opened,
                    metrics.streams_rejected,
                    metrics.backend_dial_failures,
                    metrics.bytes_up,
                    metrics.bytes_down,
                    metrics.limit_hits,
                );
                Response {
                    status: 200,
                    headers: vec![
                        (
                            "Content-Type".to_owned(),
                            "text/plain; version=0.0.4".to_owned(),
                        ),
                        ("Content-Length".to_owned(), body.len().to_string()),
                    ],
                    body: body.into_bytes(),
                }
            }
            _ => not_found_plain(),
        }
    }
}

enum Route {
    Admin,
    Public,
    Immediate(Box<Response>),
    Bridge(Box<Profile>),
    SessionCreate {
        token: String,
    },
    SessionDelete {
        token: String,
    },
    Up {
        session: Arc<Session>,
        sequence: u64,
        lane: u32,
    },
    Down {
        session: Arc<Session>,
        cursor: u64,
        lane: u32,
    },
    Ws {
        session: Arc<Session>,
        lane: u32,
    },
}

enum Dispatch {
    Respond(Response),
    Upgrade { session: Arc<Session>, lane: u32 },
}

fn reject_private() -> Route {
    Route::Immediate(Box::new(not_found_private()))
}

fn split_target(uri: &str) -> (&str, Option<&str>) {
    match uri.split_once('?') {
        Some((path, query)) => (path, Some(query)),
        None => (uri, None),
    }
}

fn base_prefix(base_path: &str) -> String {
    if base_path.is_empty() {
        "/".to_owned()
    } else {
        format!("/{base_path}/")
    }
}

fn transport_suffix<'a>(path: &'a str, base: &str) -> Option<&'a str> {
    let suffix = path.strip_prefix(base)?;
    match suffix {
        "api/v1/session" | "api/v1/up" | "api/v1/down" | "api/v1/ws" => Some(suffix),
        _ => None,
    }
}

fn request_ip(req: &Request) -> String {
    if req.ip.is_empty() {
        "127.0.0.1".to_owned()
    } else {
        req.ip.clone()
    }
}

fn body_is_empty(req: &Request) -> bool {
    if !req.body.is_empty() {
        return false;
    }
    header_first(&req.headers, "Content-Length")
        .and_then(|value| value.trim().parse::<u64>().ok())
        .is_none_or(|length| length == 0)
}

fn is_public_framing_header(name: &str) -> bool {
    name.eq_ignore_ascii_case("Content-Length")
        || name.eq_ignore_ascii_case("Transfer-Encoding")
        || name.eq_ignore_ascii_case("Trailer")
        || name.eq_ignore_ascii_case("Expect")
}

fn public_request_headers(headers: &[(String, String)]) -> Cow<'_, [(String, String)]> {
    if headers
        .iter()
        .any(|(name, _)| is_public_framing_header(name))
    {
        Cow::Owned(
            headers
                .iter()
                .filter(|(name, _)| !is_public_framing_header(name))
                .cloned()
                .collect(),
        )
    } else {
        Cow::Borrowed(headers)
    }
}

fn header_first<'a>(headers: &'a [(String, String)], name: &str) -> Option<&'a str> {
    headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case(name))
        .map(|(_, value)| value.as_str())
}

fn header_count(headers: &[(String, String)], name: &str) -> usize {
    headers
        .iter()
        .filter(|(key, _)| key.eq_ignore_ascii_case(name))
        .count()
}

fn set_header(headers: &mut Vec<(String, String)>, name: &str, value: &str) {
    headers.retain(|(key, _)| !key.eq_ignore_ascii_case(name));
    headers.push((name.to_owned(), value.to_owned()));
}

fn canonical_uint(value: &str) -> Option<u64> {
    if value.is_empty() {
        return None;
    }
    let bytes = value.as_bytes();
    if bytes.len() > 1 && bytes[0] == b'0' {
        return None;
    }
    if !bytes.iter().all(u8::is_ascii_digit) {
        return None;
    }
    value.parse::<u64>().ok()
}

fn b64_value(byte: u8) -> Option<u8> {
    match byte {
        b'A'..=b'Z' => Some(byte - b'A'),
        b'a'..=b'z' => Some(byte - b'a' + 26),
        b'0'..=b'9' => Some(byte - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}

fn canonical_token(token: &str) -> bool {
    let bytes = token.as_bytes();
    if bytes.len() != 43 {
        return false;
    }
    let mut last = 0;
    for (index, byte) in bytes.iter().enumerate() {
        let Some(value) = b64_value(*byte) else {
            return false;
        };
        if index == 42 {
            last = value;
        }
    }
    last.is_multiple_of(4)
}

fn bearer_token(value: &str) -> Option<&str> {
    let token = value.strip_prefix("Bearer ")?;
    if token.contains(' ') || !canonical_token(token) {
        return None;
    }
    Some(token)
}

fn binary_content_type(value: &str) -> bool {
    let trimmed = value.trim_matches([' ', '\t']);
    !trimmed.is_empty()
        && !trimmed.contains(';')
        && trimmed.eq_ignore_ascii_case("application/octet-stream")
}

fn request_subprotocols(headers: &[(String, String)]) -> Vec<String> {
    let mut out = Vec::new();
    for (key, value) in headers {
        if !key.eq_ignore_ascii_case("Sec-WebSocket-Protocol") {
            continue;
        }
        for part in value.split(',') {
            let trimmed = part.trim();
            if !trimmed.is_empty() {
                out.push(trimmed.to_owned());
            }
        }
    }
    out
}

fn normalize_ws_headers(req: &mut Request) {
    let has_key =
        header_first(&req.headers, "Sec-Websocket-Key").is_some_and(|value| !value.is_empty());
    if !has_key {
        return;
    }
    if header_first(&req.headers, "Upgrade").is_none_or(|value| value.is_empty()) {
        set_header(&mut req.headers, "Upgrade", "websocket");
    }
    let has_upgrade = header_first(&req.headers, "Connection")
        .is_some_and(|value| value.to_ascii_lowercase().contains("upgrade"));
    if !has_upgrade {
        set_header(&mut req.headers, "Connection", "Upgrade");
    }
}

fn ws_credentials(protocol: &str) -> Option<(&str, u32, bool)> {
    if let Some(token) = protocol.strip_prefix("tproxy-v1.") {
        if token.is_empty() {
            return None;
        }
        return Some((token, 0, false));
    }
    let rest = protocol.strip_prefix("tproxy-lane-v1.")?;
    let (token, lane_text) = rest.split_once('.')?;
    if token.is_empty() {
        return None;
    }
    let lane = canonical_uint(lane_text)?;
    if lane == 0 || lane > MAX_STREAM_ID {
        return None;
    }
    Some((token, u32::try_from(lane).ok()?, true))
}

fn client_ip(stream: &TcpStream, headers: &[(String, String)]) -> String {
    if let Some(value) = header_first(headers, "X-Forwarded-For")
        && let Some(first) = value.split(',').next()
        && let Ok(parsed) = first.trim().parse::<IpAddr>()
    {
        return parsed.to_string();
    }
    if let Some(value) = header_first(headers, "X-Real-IP")
        && let Ok(parsed) = value.trim().parse::<IpAddr>()
    {
        return parsed.to_string();
    }
    if let Ok(peer) = stream.peer_addr() {
        return peer.ip().to_string();
    }
    "127.0.0.1".to_owned()
}

fn not_found_private() -> Response {
    let body = b"404 page not found\n".to_vec();
    Response {
        status: 404,
        headers: vec![
            ("Cache-Control".to_owned(), "no-store".to_owned()),
            (
                "Content-Type".to_owned(),
                "text/plain; charset=utf-8".to_owned(),
            ),
            ("X-Content-Type-Options".to_owned(), "nosniff".to_owned()),
            ("Content-Length".to_owned(), body.len().to_string()),
        ],
        body,
    }
}

fn not_found_plain() -> Response {
    let body = b"404 page not found\n".to_vec();
    Response {
        status: 404,
        headers: vec![
            (
                "Content-Type".to_owned(),
                "text/plain; charset=utf-8".to_owned(),
            ),
            ("X-Content-Type-Options".to_owned(), "nosniff".to_owned()),
            ("Content-Length".to_owned(), body.len().to_string()),
        ],
        body,
    }
}

fn plain_error(status: u16, message: &str) -> Response {
    let mut body = String::from(message);
    body.push('\n');
    let body = body.into_bytes();
    Response {
        status,
        headers: vec![
            (
                "Content-Type".to_owned(),
                "text/plain; charset=utf-8".to_owned(),
            ),
            ("X-Content-Type-Options".to_owned(), "nosniff".to_owned()),
            ("Content-Length".to_owned(), body.len().to_string()),
        ],
        body,
    }
}

fn error_response(status: u16) -> Response {
    plain_error(status, reason(status))
}

fn retry_unavailable() -> Response {
    Response {
        status: 503,
        headers: vec![
            ("Cache-Control".to_owned(), "no-store".to_owned()),
            ("Retry-After".to_owned(), "1".to_owned()),
        ],
        body: Vec::new(),
    }
}

fn reason(status: u16) -> &'static str {
    match status {
        100 => "Continue",
        101 => "Switching Protocols",
        102 => "Processing",
        103 => "Early Hints",
        200 => "OK",
        201 => "Created",
        202 => "Accepted",
        203 => "Non-Authoritative Information",
        204 => "No Content",
        205 => "Reset Content",
        206 => "Partial Content",
        207 => "Multi-Status",
        208 => "Already Reported",
        226 => "IM Used",
        300 => "Multiple Choices",
        301 => "Moved Permanently",
        302 => "Found",
        303 => "See Other",
        304 => "Not Modified",
        305 => "Use Proxy",
        307 => "Temporary Redirect",
        308 => "Permanent Redirect",
        400 => "Bad Request",
        401 => "Unauthorized",
        402 => "Payment Required",
        403 => "Forbidden",
        404 => "Not Found",
        405 => "Method Not Allowed",
        406 => "Not Acceptable",
        407 => "Proxy Authentication Required",
        408 => "Request Timeout",
        409 => "Conflict",
        410 => "Gone",
        411 => "Length Required",
        412 => "Precondition Failed",
        413 => "Content Too Large",
        414 => "URI Too Long",
        415 => "Unsupported Media Type",
        416 => "Range Not Satisfiable",
        417 => "Expectation Failed",
        418 => "I'm a teapot",
        421 => "Misdirected Request",
        422 => "Unprocessable Content",
        423 => "Locked",
        424 => "Failed Dependency",
        425 => "Too Early",
        426 => "Upgrade Required",
        428 => "Precondition Required",
        429 => "Too Many Requests",
        431 => "Request Header Fields Too Large",
        451 => "Unavailable For Legal Reasons",
        500 => "Internal Server Error",
        501 => "Not Implemented",
        502 => "Bad Gateway",
        503 => "Service Unavailable",
        504 => "Gateway Timeout",
        505 => "HTTP Version Not Supported",
        506 => "Variant Also Negotiates",
        507 => "Insufficient Storage",
        508 => "Loop Detected",
        510 => "Not Extended",
        511 => "Network Authentication Required",
        _ => "Status",
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HttpVersion {
    Http10,
    Http11,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Framing {
    None,
    Length(u64),
    Chunked,
}

impl Framing {
    fn has_body(self) -> bool {
        match self {
            Self::None => false,
            Self::Length(length) => length != 0,
            Self::Chunked => true,
        }
    }
}

struct Head {
    method: String,
    target: String,
    version: HttpVersion,
    headers: Vec<(String, String)>,
    framing: Framing,
    keep_alive: bool,
    expect_continue: bool,
}

#[derive(Debug)]
struct HeadError {
    status: u16,
}

fn head_error(status: u16) -> HeadError {
    HeadError { status }
}

fn is_tchar(byte: u8) -> bool {
    byte.is_ascii_alphanumeric()
        || matches!(
            byte,
            b'!' | b'#'
                | b'$'
                | b'%'
                | b'&'
                | b'\''
                | b'*'
                | b'+'
                | b'-'
                | b'.'
                | b'^'
                | b'_'
                | b'`'
                | b'|'
                | b'~'
        )
}

fn canonical_header_name(name: &str) -> String {
    let mut out = String::with_capacity(name.len());
    let mut upper = true;
    for byte in name.bytes() {
        let value = if upper {
            byte.to_ascii_uppercase()
        } else {
            byte.to_ascii_lowercase()
        };
        out.push(char::from(value));
        upper = byte == b'-';
    }
    out
}

fn trim_ows(value: &str) -> &str {
    value.trim_matches([' ', '\t'])
}

fn valid_header_line(line: &[u8]) -> bool {
    if line.is_empty() || line[0] == b' ' || line[0] == b'\t' {
        return false;
    }
    let Some(colon) = line.iter().position(|&byte| byte == b':') else {
        return false;
    };
    let name = &line[..colon];
    if name.is_empty() || !name.iter().all(|&byte| is_tchar(byte)) {
        return false;
    }
    line[colon + 1..]
        .iter()
        .all(|&byte| !((byte < 0x20 && byte != b'\t') || byte == 0x7f))
}

fn parse_head(raw: &[u8]) -> Result<Head, HeadError> {
    if raw.len() < 4 || !raw.ends_with(b"\r\n\r\n") {
        return Err(head_error(400));
    }
    let block = &raw[..raw.len() - 4];
    let text = std::str::from_utf8(block).map_err(|_| head_error(400))?;
    let mut lines = text.split("\r\n");
    let request_line = lines.next().ok_or_else(|| head_error(400))?;
    let mut parts = request_line.split(' ');
    let method = parts.next().ok_or_else(|| head_error(400))?;
    let target = parts.next().ok_or_else(|| head_error(400))?;
    let version_text = parts.next().ok_or_else(|| head_error(400))?;
    if parts.next().is_some()
        || method.is_empty()
        || target.is_empty()
        || version_text.is_empty()
        || !method.bytes().all(is_tchar)
    {
        return Err(head_error(400));
    }
    let version = match version_text {
        "HTTP/1.1" => HttpVersion::Http11,
        "HTTP/1.0" => HttpVersion::Http10,
        value if value.starts_with("HTTP/") => return Err(head_error(505)),
        _ => return Err(head_error(400)),
    };
    if target
        .chars()
        .any(|ch| ch <= ' ' || ch == '\u{7f}' || ch == '#')
    {
        return Err(head_error(400));
    }
    let allowed_target = target.starts_with('/') || (method == "OPTIONS" && target == "*");
    if !allowed_target {
        return Err(head_error(400));
    }

    let mut headers = Vec::new();
    for line in lines {
        if line.is_empty() || line.starts_with(' ') || line.starts_with('\t') {
            return Err(head_error(400));
        }
        let Some((name, value)) = line.split_once(':') else {
            return Err(head_error(400));
        };
        if name.is_empty() || !name.bytes().all(is_tchar) {
            return Err(head_error(400));
        }
        let value = trim_ows(value);
        if value
            .bytes()
            .any(|byte| (byte < 0x20 && byte != b'\t') || byte == 0x7f)
        {
            return Err(head_error(400));
        }
        headers.push((canonical_header_name(name), value.to_owned()));
    }

    let host_count = header_count(&headers, "Host");
    if host_count > 1 || (version == HttpVersion::Http11 && host_count == 0) {
        return Err(head_error(400));
    }
    if let Some((_, host)) = headers
        .iter()
        .find(|(key, _)| key.eq_ignore_ascii_case("Host"))
        && (host.is_empty()
            || host
                .bytes()
                .any(|byte| byte <= b' ' || byte == 0x7f || byte == b','))
    {
        return Err(head_error(400));
    }

    let mut content_length: Option<u64> = None;
    for (name, value) in &headers {
        if !name.eq_ignore_ascii_case("Content-Length") {
            continue;
        }
        if content_length.is_some()
            || value.is_empty()
            || !value.bytes().all(|byte| byte.is_ascii_digit())
        {
            return Err(head_error(400));
        }
        let parsed = value.parse::<u64>().map_err(|_| head_error(400))?;
        content_length = Some(parsed);
    }

    let mut transfer_codings: Vec<String> = Vec::new();
    let mut has_transfer_encoding = false;
    for (name, value) in &headers {
        if !name.eq_ignore_ascii_case("Transfer-Encoding") {
            continue;
        }
        has_transfer_encoding = true;
        for part in value.split(',') {
            let trimmed = trim_ows(part);
            if trimmed.is_empty() || !trimmed.bytes().all(is_tchar) {
                return Err(head_error(400));
            }
            transfer_codings.push(trimmed.to_ascii_lowercase());
        }
    }

    let framing = if has_transfer_encoding {
        if version != HttpVersion::Http11 || content_length.is_some() {
            return Err(head_error(400));
        }
        if transfer_codings.len() > 1 {
            for coding in &transfer_codings[..transfer_codings.len() - 1] {
                if coding == "chunked" {
                    return Err(head_error(400));
                }
            }
        }
        if transfer_codings.len() != 1 || transfer_codings[0] != "chunked" {
            return Err(head_error(501));
        }
        Framing::Chunked
    } else if let Some(length) = content_length {
        Framing::Length(length)
    } else {
        Framing::None
    };

    let mut close = false;
    let mut keep_alive_token = false;
    for (name, value) in &headers {
        if !name.eq_ignore_ascii_case("Connection") {
            continue;
        }
        for part in value.split(',') {
            let token = trim_ows(part).to_ascii_lowercase();
            if token == "close" {
                close = true;
            } else if token == "keep-alive" {
                keep_alive_token = true;
            }
        }
    }
    let keep_alive = match version {
        HttpVersion::Http11 => !close,
        HttpVersion::Http10 => keep_alive_token && !close,
    };

    let mut expect_continue = false;
    if version == HttpVersion::Http11 {
        for (name, value) in &headers {
            if !name.eq_ignore_ascii_case("Expect") {
                continue;
            }
            for part in value.split(',') {
                let token = trim_ows(part);
                if token.eq_ignore_ascii_case("100-continue") {
                    expect_continue = true;
                } else if !token.is_empty() {
                    return Err(head_error(417));
                }
            }
        }
    }
    let expect_continue = expect_continue && framing.has_body();

    Ok(Head {
        method: method.to_owned(),
        target: target.to_owned(),
        version,
        headers,
        framing,
        keep_alive,
        expect_continue,
    })
}

fn parse_timeout(raw: &str, fallback: Duration) -> Duration {
    parse_go_duration(raw)
        .filter(|value| !value.is_zero())
        .unwrap_or(fallback)
}

fn parse_go_duration(raw: &str) -> Option<Duration> {
    let mut rest = raw.strip_prefix('+').unwrap_or(raw);
    if rest.is_empty() || rest.starts_with('-') {
        return None;
    }
    let mut total_ns: u128 = 0;
    let max_ns = i64::MAX as u128;
    while !rest.is_empty() {
        let int_len = rest.bytes().take_while(u8::is_ascii_digit).count();
        let int_text = &rest[..int_len];
        rest = &rest[int_len..];
        let frac_text = if let Some(after_dot) = rest.strip_prefix('.') {
            let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
            let frac = &after_dot[..frac_len];
            rest = &after_dot[frac_len..];
            frac
        } else {
            ""
        };
        if int_text.is_empty() && frac_text.is_empty() {
            return None;
        }
        let int_value: u128 = if int_text.is_empty() {
            0
        } else {
            int_text.parse().ok()?
        };
        let unit_len = rest
            .char_indices()
            .find(|&(_, ch)| ch.is_ascii_digit() || ch == '.')
            .map_or(rest.len(), |(index, _)| index);
        let unit = &rest[..unit_len];
        rest = &rest[unit_len..];
        let mult: u128 = match unit {
            "ns" => 1,
            "us" | "µs" | "μs" => 1_000,
            "ms" => 1_000_000,
            "s" => 1_000_000_000,
            "m" => 60_000_000_000,
            "h" => 3_600_000_000_000,
            _ => return None,
        };
        let int_ns = int_value.checked_mul(mult)?;
        let mut frac_ns: u128 = 0;
        let mut scale = mult;
        for byte in frac_text.bytes() {
            if scale == 0 {
                break;
            }
            scale /= 10;
            frac_ns = frac_ns.checked_add(u128::from(byte - b'0').checked_mul(scale)?)?;
        }
        total_ns = total_ns.checked_add(int_ns)?.checked_add(frac_ns)?;
        if total_ns > max_ns {
            return None;
        }
    }
    (total_ns > 0).then_some(Duration::from_nanos(total_ns as u64))
}

fn timeout_error() -> io::Error {
    io::Error::new(ErrorKind::TimedOut, "read timeout")
}

fn is_timeout(error: &io::Error) -> bool {
    matches!(error.kind(), ErrorKind::TimedOut | ErrorKind::WouldBlock)
}

fn set_deadline(stream: &TcpStream, deadline: Instant) -> io::Result<()> {
    let Some(remaining) = deadline.checked_duration_since(Instant::now()) else {
        return Err(timeout_error());
    };
    if remaining.is_zero() {
        return Err(timeout_error());
    }
    stream.set_read_timeout(Some(remaining))
}

fn read_byte_deadline(stream: &mut TcpStream, deadline: Instant) -> io::Result<u8> {
    let mut byte = [0u8; 1];
    loop {
        set_deadline(stream, deadline)?;
        match stream.read(&mut byte) {
            Ok(0) => {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "connection closed",
                ));
            }
            Ok(_) => return Ok(byte[0]),
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
}

fn read_exact_deadline(
    stream: &mut TcpStream,
    buffer: &mut [u8],
    deadline: Instant,
) -> io::Result<()> {
    let mut offset = 0;
    while offset < buffer.len() {
        set_deadline(stream, deadline)?;
        match stream.read(&mut buffer[offset..]) {
            Ok(0) => {
                return Err(io::Error::new(
                    ErrorKind::UnexpectedEof,
                    "connection closed",
                ));
            }
            Ok(count) => offset += count,
            Err(error) if error.kind() == ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

enum BodyOutcome {
    Body(Vec<u8>),
    TooLarge,
    BadRequest,
    Timeout,
    Disconnected,
}

enum LineError {
    Malformed,
    Timeout,
    Disconnected,
}

fn read_line(
    stream: &mut TcpStream,
    limit: usize,
    deadline: Instant,
) -> Result<Vec<u8>, LineError> {
    let mut line = Vec::new();
    loop {
        let byte = match read_byte_deadline(stream, deadline) {
            Ok(value) => value,
            Err(error) if is_timeout(&error) => return Err(LineError::Timeout),
            Err(_) => return Err(LineError::Disconnected),
        };
        if byte == b'\n' {
            if line.pop() != Some(b'\r') {
                return Err(LineError::Malformed);
            }
            if line.contains(&b'\r') || line.contains(&b'\n') {
                return Err(LineError::Malformed);
            }
            return Ok(line);
        }
        line.push(byte);
        if line.len() > limit {
            return Err(LineError::Malformed);
        }
    }
}

fn io_outcome(error: &io::Error) -> BodyOutcome {
    if is_timeout(error) {
        BodyOutcome::Timeout
    } else {
        BodyOutcome::Disconnected
    }
}

fn read_fixed(stream: &mut TcpStream, length: usize, deadline: Instant) -> BodyOutcome {
    let mut body = vec![0u8; length];
    match read_exact_deadline(stream, &mut body, deadline) {
        Ok(()) => BodyOutcome::Body(body),
        Err(error) => io_outcome(&error),
    }
}

fn read_chunked(stream: &mut TcpStream, limit: usize, deadline: Instant) -> BodyOutcome {
    let mut body = Vec::new();
    loop {
        let line = match read_line(stream, MAX_CHUNK_LINE_BYTES, deadline) {
            Ok(value) => value,
            Err(LineError::Malformed) => return BodyOutcome::BadRequest,
            Err(LineError::Timeout) => return BodyOutcome::Timeout,
            Err(LineError::Disconnected) => return BodyOutcome::Disconnected,
        };
        if line
            .iter()
            .any(|&byte| (byte < 0x20 && byte != b'\t') || byte == 0x7f)
        {
            return BodyOutcome::BadRequest;
        }
        let size_text: &[u8] = match line.iter().position(|&byte| byte == b';') {
            Some(index) => &line[..index],
            None => line.as_slice(),
        };
        if size_text.is_empty() || !size_text.iter().all(u8::is_ascii_hexdigit) {
            return BodyOutcome::BadRequest;
        }
        let Ok(size_str) = std::str::from_utf8(size_text) else {
            return BodyOutcome::BadRequest;
        };
        let Ok(size) = u64::from_str_radix(size_str, 16) else {
            return BodyOutcome::BadRequest;
        };
        if size == 0 {
            let mut trailer_bytes = 0usize;
            loop {
                let trailer = match read_line(stream, MAX_CHUNK_LINE_BYTES, deadline) {
                    Ok(value) => value,
                    Err(LineError::Malformed) => return BodyOutcome::BadRequest,
                    Err(LineError::Timeout) => return BodyOutcome::Timeout,
                    Err(LineError::Disconnected) => return BodyOutcome::Disconnected,
                };
                if trailer.is_empty() {
                    return BodyOutcome::Body(body);
                }
                trailer_bytes = match trailer_bytes.checked_add(trailer.len() + 2) {
                    Some(value) => value,
                    None => return BodyOutcome::BadRequest,
                };
                if trailer_bytes > MAX_TRAILER_BYTES || !valid_header_line(&trailer) {
                    return BodyOutcome::BadRequest;
                }
            }
        }
        let Ok(size_usize) = usize::try_from(size) else {
            return BodyOutcome::TooLarge;
        };
        let Some(new_len) = body.len().checked_add(size_usize) else {
            return BodyOutcome::TooLarge;
        };
        if new_len > limit {
            return BodyOutcome::TooLarge;
        }
        let start = body.len();
        body.resize(new_len, 0);
        if let Err(error) = read_exact_deadline(stream, &mut body[start..], deadline) {
            return io_outcome(&error);
        }
        let mut crlf = [0u8; 2];
        if let Err(error) = read_exact_deadline(stream, &mut crlf, deadline) {
            return io_outcome(&error);
        }
        if crlf != *b"\r\n" {
            return BodyOutcome::BadRequest;
        }
    }
}

fn write_continue(stream: &mut TcpStream) -> io::Result<()> {
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    stream.write_all(b"HTTP/1.1 100 Continue\r\n\r\n")
}

fn read_body_limited(
    stream: &mut TcpStream,
    framing: Framing,
    expect_continue: bool,
    limit: usize,
) -> BodyOutcome {
    let deadline = Instant::now() + BODY_READ_DEADLINE;
    match framing {
        Framing::None | Framing::Length(0) => BodyOutcome::Body(Vec::new()),
        Framing::Length(length) => {
            if length > limit as u64 {
                return BodyOutcome::TooLarge;
            }
            if expect_continue && write_continue(stream).is_err() {
                return BodyOutcome::Disconnected;
            }
            match usize::try_from(length) {
                Ok(length) => read_fixed(stream, length, deadline),
                Err(_) => BodyOutcome::TooLarge,
            }
        }
        Framing::Chunked => {
            if expect_continue && write_continue(stream).is_err() {
                return BodyOutcome::Disconnected;
            }
            read_chunked(stream, limit, deadline)
        }
    }
}

fn drain_available(stream: &mut TcpStream) {
    if stream.set_nonblocking(true).is_err() {
        return;
    }
    let mut buffer = [0u8; 4096];
    let mut total = 0usize;
    while total < 64 * 1024 {
        match stream.read(&mut buffer) {
            Ok(0) => break,
            Ok(count) => total += count,
            Err(error) if error.kind() == ErrorKind::Interrupted => continue,
            Err(_) => break,
        }
    }
    let _ = stream.set_nonblocking(false);
}

fn write_wire_response(
    stream: &mut TcpStream,
    response: &Response,
    head_only: bool,
    close: bool,
    http10_keep_alive: bool,
) -> io::Result<()> {
    stream.set_write_timeout(Some(WRITE_TIMEOUT))?;
    let suppress_body = response.status < 200 || response.status == 204 || response.status == 304;
    let mut out = Vec::new();
    let status_line = format!(
        "HTTP/1.1 {} {}\r\n",
        response.status,
        reason(response.status)
    );
    out.extend_from_slice(status_line.as_bytes());
    let mut has_length = false;
    for (name, value) in &response.headers {
        if name.is_empty()
            || !name.bytes().all(is_tchar)
            || value.contains('\r')
            || value.contains('\n')
        {
            continue;
        }
        if name.eq_ignore_ascii_case("Connection") || name.eq_ignore_ascii_case("Transfer-Encoding")
        {
            continue;
        }
        if name.eq_ignore_ascii_case("Content-Length") {
            if suppress_body {
                continue;
            }
            has_length = true;
        }
        out.extend_from_slice(name.as_bytes());
        out.extend_from_slice(b": ");
        out.extend_from_slice(value.as_bytes());
        out.extend_from_slice(b"\r\n");
    }
    if !suppress_body && !has_length {
        let length = response.body.len();
        out.extend_from_slice(format!("Content-Length: {length}\r\n").as_bytes());
    }
    if close {
        out.extend_from_slice(b"Connection: close\r\n");
    } else if http10_keep_alive {
        out.extend_from_slice(b"Connection: keep-alive\r\n");
    }
    out.extend_from_slice(b"\r\n");
    stream.write_all(&out)?;
    if !head_only && !suppress_body && !response.body.is_empty() {
        stream.write_all(&response.body)?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::TproxyLimits;
    use crate::relay_frame;
    use std::net::{Shutdown, TcpListener};
    use std::thread;

    const HOST: &str = "proxy.example.com";

    fn test_config() -> ValidatedTproxyConfig {
        ValidatedTproxyConfig {
            public_hostname: HOST.to_owned(),
            base_path: String::new(),
            listen: "127.0.0.1:8080".to_owned(),
            admin_listen: "127.0.0.1:8081".to_owned(),
            public_dir: String::new(),
            public_upstream: String::new(),
            public_fallback: "builtin".to_owned(),
            static_routes: "exact".to_owned(),
            token_key_file: "token.key".to_owned(),
            profiles_file: "profiles.json".to_owned(),
            enable_pprof: false,
            limits: TproxyLimits::default(),
            timeouts: crate::config::TproxyTimeouts::default(),
        }
    }

    fn test_profiles(cfg: &ValidatedTproxyConfig) -> Vec<Profile> {
        let raw = br#"{"profiles":[{"name":"default","secret":"000102030405060708090a0b0c0d0e0f","backend":"127.0.0.1:1","carrier_mode":"https"}]}"#;
        crate::relay_token::profiles(cfg, raw).expect("test profiles")
    }

    fn test_server() -> Arc<Server> {
        let cfg = test_config();
        let profiles = test_profiles(&cfg);
        Server::new(cfg, profiles, [7u8; 32]).expect("test server")
    }

    fn b64url(input: &[u8]) -> String {
        const ALPHABET: &[u8; 64] =
            b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789-_";
        let mut out = String::new();
        let mut index = 0;
        while index < input.len() {
            let b0 = input[index];
            let b1 = if index + 1 < input.len() {
                input[index + 1]
            } else {
                0
            };
            let b2 = if index + 2 < input.len() {
                input[index + 2]
            } else {
                0
            };
            let value = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
            out.push(ALPHABET[((value >> 18) & 63) as usize] as char);
            out.push(ALPHABET[((value >> 12) & 63) as usize] as char);
            if index + 1 < input.len() {
                out.push(ALPHABET[((value >> 6) & 63) as usize] as char);
            }
            if index + 2 < input.len() {
                out.push(ALPHABET[(value & 63) as usize] as char);
            }
            index += 3;
        }
        out
    }

    fn request(method: &str, uri: &str, headers: Vec<(&str, String)>, body: Vec<u8>) -> Request {
        Request {
            method: method.to_owned(),
            uri: uri.to_owned(),
            headers: headers
                .into_iter()
                .map(|(name, value)| (name.to_owned(), value))
                .collect(),
            body,
            ip: "198.51.100.8".to_owned(),
        }
    }

    fn read_response(client: &mut TcpStream, output: &mut Vec<u8>) {
        loop {
            let mut head = Vec::new();
            loop {
                let mut byte = [0u8; 1];
                match client.read(&mut byte) {
                    Ok(1) => head.push(byte[0]),
                    Ok(_) => panic!("connection closed before response headers completed"),
                    Err(error) => panic!("failed reading response headers: {error}"),
                }
                if head.ends_with(b"\r\n\r\n") {
                    break;
                }
                assert!(head.len() <= 64 * 1024, "response headers too large");
            }
            let head_text = String::from_utf8_lossy(&head);
            let mut lines = head_text.split("\r\n");
            let status_line = lines.next().unwrap_or("");
            let status: u16 = status_line
                .split(' ')
                .nth(1)
                .and_then(|value| value.parse().ok())
                .unwrap_or_else(|| panic!("invalid status line: {status_line:?}"));
            if (100..200).contains(&status) {
                output.extend_from_slice(&head);
                continue;
            }
            let mut content_length = 0usize;
            for line in lines {
                if line.is_empty() {
                    break;
                }
                if let Some((name, value)) = line.split_once(':')
                    && name.eq_ignore_ascii_case("Content-Length")
                {
                    content_length = value.trim().parse::<usize>().expect("valid content length");
                }
            }
            let body_length = if status == 204 || status == 304 {
                0
            } else {
                content_length
            };
            let mut body = vec![0u8; body_length];
            if body_length != 0 {
                client.read_exact(&mut body).expect("response body");
            }
            output.extend_from_slice(&head);
            output.extend_from_slice(&body);
            return;
        }
    }

    fn raw_roundtrip(
        server: Arc<Server>,
        admin: bool,
        payload: &[u8],
        expected_responses: usize,
    ) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").expect("bind listener");
        let address = listener.local_addr().expect("local address");
        let worker = thread::spawn(move || {
            let (stream, _) = listener.accept().expect("accept connection");
            let _ = server.serve(stream, admin);
        });
        let mut client = TcpStream::connect(address).expect("connect");
        client
            .set_read_timeout(Some(Duration::from_secs(3)))
            .expect("read timeout");
        client.write_all(payload).expect("write request");
        let _ = client.shutdown(Shutdown::Write);
        let mut response = Vec::new();
        for _ in 0..expected_responses {
            read_response(&mut client, &mut response);
        }
        let _ = client.shutdown(Shutdown::Both);
        worker.join().expect("server thread");
        String::from_utf8_lossy(&response).into_owned()
    }

    #[test]
    fn bridge_create_and_delete_flow() {
        let server = test_server();
        let profile = server.manager().profiles()[0].clone();
        let capability = b64url(&profile.capability);
        let bridge = server.handle(
            request(
                "GET",
                &format!("/?bridge={capability}"),
                vec![("Host", HOST.to_owned())],
                Vec::new(),
            ),
            false,
        );
        assert_eq!(bridge.status, 200);
        assert_eq!(response_header(&bridge, "Cache-Control"), Some("no-store"));
        assert_eq!(
            response_header(&bridge, "X-DNS-Prefetch-Control"),
            Some("off")
        );
        assert_eq!(
            response_header(&bridge, "X-Content-Type-Options"),
            Some("nosniff")
        );
        assert_eq!(
            response_header(&bridge, "Referrer-Policy"),
            Some("no-referrer")
        );
        let policy = response_header(&bridge, "Permissions-Policy").unwrap_or("");
        assert!(policy.contains("autoplay=()"));
        assert!(policy.contains("clipboard-read=()"));
        let csp = response_header(&bridge, "Content-Security-Policy").unwrap_or("");
        assert!(csp.contains("frame-ancestors http://127.0.0.1:*"));
        assert!(csp.contains("worker-src 'none'"));
        let page = String::from_utf8(bridge.body).expect("bridge page utf8");
        assert!(page.contains("tproxy-init"));
        let marker = "bootstrap=\"";
        let start = page.find(marker).expect("bootstrap marker") + marker.len();
        let bootstrap = page[start..start + 43].to_owned();

        let hello = relay_frame::encode(relay_frame::HELLO, 0, &[1]);
        let oversized = server.handle(
            request(
                "POST",
                "/api/v1/session",
                vec![
                    ("Host", HOST.to_owned()),
                    ("Authorization", format!("Bearer {bootstrap}")),
                    ("Content-Type", "application/octet-stream".to_owned()),
                ],
                vec![1u8; MAX_CREATE_BODY_BYTES + 1],
            ),
            false,
        );
        assert_eq!(oversized.status, 404);
        assert_eq!(
            response_header(&oversized, "Cache-Control"),
            Some("no-store")
        );
        let created = server.handle(
            request(
                "POST",
                "/api/v1/session",
                vec![
                    ("Host", HOST.to_owned()),
                    ("Authorization", format!("Bearer {bootstrap}")),
                    ("Content-Type", "application/octet-stream".to_owned()),
                ],
                hello.clone(),
            ),
            false,
        );
        assert_eq!(created.status, 200);
        assert_eq!(
            response_header(&created, "Content-Type"),
            Some("application/octet-stream")
        );
        assert_eq!(response_header(&created, "X-Carrier-Mode"), Some("https"));
        assert_eq!(response_header(&created, "X-Down-Cursor"), Some("0"));
        assert_eq!(response_header(&created, "Cache-Control"), Some("no-store"));
        assert_eq!(
            created.body,
            relay_frame::encode(relay_frame::WELCOME, 0, &[])
        );
        let session_token = response_header(&created, "X-Session-Token")
            .expect("session token")
            .to_owned();
        assert_eq!(session_token.len(), 43);

        let wrong_host = server.handle(
            request(
                "POST",
                "/api/v1/session",
                vec![
                    ("Host", "wrong.example".to_owned()),
                    ("Authorization", format!("Bearer {bootstrap}")),
                    ("Content-Type", "application/octet-stream".to_owned()),
                ],
                hello,
            ),
            false,
        );
        assert_eq!(wrong_host.status, 404);
        assert_eq!(
            response_header(&wrong_host, "Cache-Control"),
            Some("no-store")
        );

        let malformed_delete = server.handle(
            request(
                "DELETE",
                "/api/v1/session",
                vec![
                    ("Host", HOST.to_owned()),
                    ("Authorization", format!("Bearer {session_token}")),
                ],
                b"unexpected".to_vec(),
            ),
            false,
        );
        assert_eq!(malformed_delete.status, 404);
        assert_eq!(
            response_header(&malformed_delete, "Cache-Control"),
            Some("no-store")
        );

        for _ in 0..2 {
            let deleted = server.handle(
                request(
                    "DELETE",
                    "/api/v1/session",
                    vec![
                        ("Host", HOST.to_owned()),
                        ("Authorization", format!("Bearer {session_token}")),
                    ],
                    Vec::new(),
                ),
                false,
            );
            assert_eq!(deleted.status, 204);
            assert!(deleted.body.is_empty());
            assert_eq!(response_header(&deleted, "Cache-Control"), Some("no-store"));
        }

        let signed = server
            .manager()
            .issue_bootstrap(&profile, "198.51.100.8")
            .expect("signed bootstrap");
        let ws_rejected = server.handle(
            request(
                "GET",
                "/api/v1/ws",
                vec![
                    ("Host", HOST.to_owned()),
                    ("Authorization", format!("Bearer {signed}")),
                    ("Sec-WebSocket-Protocol", format!("tproxy-v1.{signed}")),
                ],
                Vec::new(),
            ),
            false,
        );
        assert_eq!(ws_rejected.status, 404);
        assert_eq!(
            response_header(&ws_rejected, "Cache-Control"),
            Some("no-store")
        );
    }

    fn response_header<'a>(response: &'a Response, name: &str) -> Option<&'a str> {
        header_first(&response.headers, name)
    }

    #[test]
    fn admin_surface_reports_health_and_metrics() {
        let server = test_server();
        let health = server.handle(request("GET", "/healthz", Vec::new(), Vec::new()), true);
        assert_eq!(health.status, 200);
        assert_eq!(health.body.as_slice(), &b"ok\n"[..]);
        assert_eq!(
            response_header(&health, "Content-Type"),
            Some("text/plain; charset=utf-8")
        );
        let wrong_method = server.handle(request("POST", "/healthz", Vec::new(), Vec::new()), true);
        assert_eq!(wrong_method.status, 405);
        assert_eq!(wrong_method.body.as_slice(), &b"method not allowed\n"[..]);
        let metrics = server.handle(request("GET", "/metrics", Vec::new(), Vec::new()), true);
        assert_eq!(metrics.status, 200);
        assert_eq!(
            response_header(&metrics, "Content-Type"),
            Some("text/plain; version=0.0.4")
        );
        let body = String::from_utf8(metrics.body).expect("metrics utf8");
        for name in [
            "tproxy_sessions_live 0",
            "tproxy_streams_live 0",
            "tproxy_backend_dials_in_flight 0",
            "tproxy_pending_bytes 0",
            "tproxy_pending_items 0",
            "tproxy_streams_rejected_total 0",
            "tproxy_backend_dial_failures_total 0",
        ] {
            assert!(body.contains(name), "missing metric {name}");
        }
        let unknown = server.handle(
            request("GET", "/debug/pprof/", Vec::new(), Vec::new()),
            true,
        );
        assert_eq!(unknown.status, 404);
        assert_eq!(response_header(&unknown, "Cache-Control"), None);
    }

    #[test]
    fn parse_rejects_ambiguous_framing() {
        let duplicate_length = b"POST / HTTP/1.1\r\nHost: proxy.example.com\r\nContent-Length: 1\r\nContent-Length: 1\r\n\r\n";
        assert_eq!(
            parse_head(duplicate_length).err().map(|e| e.status),
            Some(400)
        );
        let length_and_encoding = b"POST / HTTP/1.1\r\nHost: proxy.example.com\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n";
        assert_eq!(
            parse_head(length_and_encoding).err().map(|e| e.status),
            Some(400)
        );
        let folded = b"GET / HTTP/1.1\r\nHost: proxy.example.com\r\nX-A: b\r\n c\r\n\r\n";
        assert_eq!(parse_head(folded).err().map(|e| e.status), Some(400));
        let missing_host = b"GET / HTTP/1.1\r\n\r\n";
        assert_eq!(parse_head(missing_host).err().map(|e| e.status), Some(400));
        let duplicate_host =
            b"GET / HTTP/1.1\r\nHost: proxy.example.com\r\nHost: other.example\r\n\r\n";
        assert_eq!(
            parse_head(duplicate_host).err().map(|e| e.status),
            Some(400)
        );
        let unsupported_version = b"GET / HTTP/2.0\r\nHost: proxy.example.com\r\n\r\n";
        assert_eq!(
            parse_head(unsupported_version).err().map(|e| e.status),
            Some(505)
        );
        let bad_expect =
            b"POST / HTTP/1.1\r\nHost: proxy.example.com\r\nExpect: something\r\nContent-Length: 1\r\n\r\n";
        assert_eq!(parse_head(bad_expect).err().map(|e| e.status), Some(417));
        let chunked = parse_head(
            b"POST / HTTP/1.1\r\nHost: proxy.example.com\r\nTransfer-Encoding: chunked\r\nConnection: keep-alive\r\n\r\n",
        )
        .expect("valid chunked head");
        assert_eq!(chunked.framing, Framing::Chunked);
        assert!(chunked.keep_alive);
    }

    #[test]
    fn wire_keepalive_and_malformed_requests() {
        let server = test_server();
        let pipeline = b"GET / HTTP/1.1\r\nHost: proxy.example.com\r\n\r\nGET /missing HTTP/1.1\r\nHost: proxy.example.com\r\nConnection: close\r\n\r\n";
        let response = raw_roundtrip(server.clone(), false, pipeline, 2);
        assert_eq!(response.matches("HTTP/1.1 200 OK").count(), 1);
        assert!(response.contains("HTTP/1.1 404 Not Found"));

        let malformed = b"POST / HTTP/1.1\r\nHost: proxy.example.com\r\nContent-Length: 1\r\nTransfer-Encoding: chunked\r\n\r\n";
        let response = raw_roundtrip(server.clone(), false, malformed, 1);
        assert!(response.contains("HTTP/1.1 400 Bad Request"));
        assert!(response.contains("Connection: close"));

        let mut oversized = Vec::new();
        oversized.extend_from_slice(b"GET / HTTP/1.1\r\nHost: proxy.example.com\r\nX-Fill: ");
        oversized.extend_from_slice(&[b'a'; 17000]);
        oversized.extend_from_slice(b"\r\n\r\n");
        let response = raw_roundtrip(server, false, &oversized, 1);
        assert!(response.contains("HTTP/1.1 431 Request Header Fields Too Large"));
    }

    #[test]
    fn wire_chunked_body_keeps_connection_framing() {
        let server = test_server();
        let payload = b"POST /upload HTTP/1.1\r\nHost: proxy.example.com\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nbody\r\n0\r\nX-Trailer: v\r\n\r\nGET / HTTP/1.1\r\nHost: proxy.example.com\r\nConnection: close\r\n\r\n";
        let response = raw_roundtrip(server, false, payload, 2);
        assert_eq!(response.matches("HTTP/1.1 ").count(), 2);
        assert!(response.contains("HTTP/1.1 200 OK"));
    }

    #[test]
    fn public_headers_drop_body_framing_but_keep_credentials() {
        let headers = vec![
            ("Host".to_owned(), HOST.to_owned()),
            ("Authorization".to_owned(), "Bearer public".to_owned()),
            ("Content-Type".to_owned(), "text/plain".to_owned()),
            ("Content-Length".to_owned(), "4".to_owned()),
            ("Transfer-Encoding".to_owned(), "chunked".to_owned()),
            ("Trailer".to_owned(), "X-Trailer".to_owned()),
            ("Expect".to_owned(), "100-continue".to_owned()),
            ("X-Test".to_owned(), "yes".to_owned()),
        ];
        let out = public_request_headers(&headers);
        let out_slice: &[(String, String)] = out.as_ref();
        assert!(header_first(out_slice, "Host").is_some());
        assert_eq!(
            header_first(out_slice, "Authorization"),
            Some("Bearer public")
        );
        assert_eq!(header_first(out_slice, "Content-Type"), Some("text/plain"));
        assert_eq!(header_first(out_slice, "X-Test"), Some("yes"));
        for name in ["Content-Length", "Transfer-Encoding", "Trailer", "Expect"] {
            assert!(header_first(out_slice, name).is_none());
        }
    }

    #[test]
    fn token_and_header_syntax_is_canonical() {
        let token = "A".repeat(43);
        assert!(canonical_token(&token));
        let mut noncanonical = token.clone();
        noncanonical.pop();
        noncanonical.push('B');
        assert!(!canonical_token(&noncanonical));
        let short = "A".repeat(42);
        assert!(!canonical_token(&short));
        let bearer = format!("Bearer {token}");
        assert!(bearer_token(&bearer).is_some());
        let bearer_space = format!("Bearer {token} ");
        assert!(bearer_token(&bearer_space).is_none());
        assert!(canonical_uint("0").is_some());
        assert!(canonical_uint("01").is_none());
        assert!(canonical_uint("+1").is_none());
        assert!(binary_content_type("application/octet-stream"));
        assert!(!binary_content_type(
            "application/octet-stream; charset=binary"
        ));
        let protocol = format!("tproxy-v1.{token}");
        assert_eq!(ws_credentials(&protocol), Some((token.as_str(), 0, false)));
        let lane_protocol = format!("tproxy-lane-v1.{token}.17");
        assert_eq!(
            ws_credentials(&lane_protocol),
            Some((token.as_str(), 17, true))
        );
        let zero_lane = format!("tproxy-lane-v1.{token}.0");
        assert!(ws_credentials(&zero_lane).is_none());
        let oversized_lane = format!("tproxy-lane-v1.{token}.16777216");
        assert!(ws_credentials(&oversized_lane).is_none());
    }
}

#[cfg(test)]
#[path = "relay_stream_tests.rs"]
mod relay_stream_tests;
