//! Подставной API ProtonVPN: ответы и готовые обработчики `awgm-fetch`.

use super::*;

/// Ответ `/vpn/v1/certificate` со сроками сертификата.
pub(super) fn cert_ok(expires: i64, refresh: i64) -> (u16, String) {
    (200, json!({"Code": 1000, "ExpirationTime": expires, "RefreshTime": refresh}).to_string())
}

/// Отказ API ProtonVPN.
pub(super) fn api_fail(status: u16, code: u32, error: &str) -> (u16, String) {
    (status, json!({"Code": code, "Error": error}).to_string())
}

/// Выданная гостевая сессия.
pub(super) fn session_ok(uid: &str, access: &str, refresh: &str) -> (u16, String) {
    let body = json!({"Code": 1000, "UID": uid, "AccessToken": access, "RefreshToken": refresh});
    (200, body.to_string())
}

/// Список из одного сервера `NL-FREE#1` на ключе `key`.
pub(super) fn nl_logicals(load: u32, key: &str) -> (u16, String) {
    let row = ("NL-FREE#1", "NL", "Amsterdam", load, 0, 1, "203.0.113.10", key, 1);
    (200, sample_logicals_json(&[row]))
}

/// Новый список: один сервер `CH-FREE#9`.
pub(super) fn ch_logicals(key: &str) -> (u16, String) {
    let row = ("CH-FREE#9", "CH", "Zurich", 5, 0, 1, "203.0.113.99", key, 1);
    (200, sample_logicals_json(&[row]))
}

/// Продление: `/certificate` отвечает `certificate`, список — `NL-FREE#1`; прочее — провал теста.
pub(super) fn nl_api(
    req: &Value,
    load: u32,
    key: &str,
    certificate: impl FnOnce() -> (u16, String),
) -> (u16, String) {
    let url = req["url"].as_str().unwrap_or("");
    if url.ends_with("/vpn/v1/certificate") {
        certificate()
    } else if url.contains("/vpn/v1/logicals") {
        nl_logicals(load, key)
    } else {
        panic!("неожиданный запрос: {req}");
    }
}

/// То же с гостевым входом: на открытие сессии выдаётся `session`.
pub(super) fn guest_nl_api(
    req: &Value,
    session: (&str, &str, &str),
    load: u32,
    key: &str,
    certificate: impl FnOnce() -> (u16, String),
) -> (u16, String) {
    let url = req["url"].as_str().unwrap_or("");
    if url.ends_with("/auth/v4/sessions") || url.ends_with("/auth/v4/credentialless") {
        session_ok(session.0, session.1, session.2)
    } else {
        nl_api(req, load, key, certificate)
    }
}

/// Сертификат отвергает токен, `/auth/v4/refresh` отвечает `refresh`; прочее — провал теста.
pub(super) fn expired_token_api(
    req: &Value,
    refresh: impl FnOnce() -> (u16, String),
) -> (u16, String) {
    let url = req["url"].as_str().unwrap_or("");
    if url.ends_with("/vpn/v1/certificate") {
        api_fail(401, 401, "expired")
    } else if url.ends_with("/auth/v4/refresh") {
        refresh()
    } else {
        panic!("неожиданный запрос: {req}");
    }
}

/// Ручное продление, чей `/auth/v4/refresh` держит шлюз: модуль запущен, запрос ушёл, клиент
/// оборван. Связывать по порядку: страж шлюза падает раньше подставного `awgm-fetch`.
pub(super) async fn start_held_refresh(
    h: &mut H,
    reply: (u16, String),
) -> (FetchServer, Gate, GateGuard, Running) {
    let (entered_tx, mut entered_rx) = mpsc::unbounded_channel::<()>();
    let gate = Gate::new();
    let gate_in = gate.clone();
    let fs = FetchServer::install(h, move |req| {
        expired_token_api(req, || {
            let _ = entered_tx.send(());
            gate_in.wait();
            reply.clone()
        })
    });
    let guard = gate.guard();
    let m = h.started().await;
    let sock = h.send_and_hold("/api/m/freevpn/proton/refresh", &json!({})).await;
    recv_timeout(&mut entered_rx, "вход в /auth/v4/refresh").await;
    drop(sock);
    (fs, gate, guard, m)
}

/// Продление, у которого первый отказ `/logicals`, а с `certificate_down` — и первый отказ
/// `/certificate`. Отдаёт счётчики запросов сертификата и списка.
pub(super) fn flaky_renew_api(
    h: &mut H,
    certificate_down: Option<&'static str>,
    logicals_down: &'static str,
) -> (Arc<AtomicUsize>, Arc<AtomicUsize>, FetchServer) {
    let cert_calls = Arc::new(AtomicUsize::new(0));
    let log_calls = Arc::new(AtomicUsize::new(0));
    let cert_in = cert_calls.clone();
    let log_in = log_calls.clone();
    let k9 = b64_key(9);
    let fs = FetchServer::install(h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        if url.ends_with("/vpn/v1/certificate") {
            let n = cert_in.fetch_add(1, Ordering::SeqCst);
            match certificate_down {
                Some(error) if n == 0 => api_fail(503, 503, error),
                _ => cert_ok(1_701_200_000i64, 1_701_100_000i64),
            }
        } else if url.contains("/vpn/v1/logicals") {
            let n = log_in.fetch_add(1, Ordering::SeqCst);
            if n == 0 { api_fail(503, 503, logicals_down) } else { ch_logicals(&k9) }
        } else {
            panic!("неожиданный запрос: {req}");
        }
    });
    (cert_calls, log_calls, fs)
}

/// Старт при недоступном API ProtonVPN, пока не взведён `online`: автопродление отказало, проход
/// исполнителя закончен.
pub(super) async fn start_with_api_down(
    h: &mut H,
    error: &'static str,
    load: u32,
) -> (Arc<AtomicUsize>, FetchServer, mpsc::UnboundedReceiver<Recorded>, Running, u64) {
    let online = Arc::new(AtomicUsize::new(0));
    let online_in = online.clone();
    let k1 = b64_key(1);
    let fs = FetchServer::install(h, move |req| {
        if online_in.load(Ordering::SeqCst) == 0 {
            return api_fail(503, 503, error);
        }
        nl_api(req, load, &k1, || cert_ok(1_701_200_000i64, 1_701_100_000i64))
    });
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    wait_event_reason(&mut events, "proton_renew_failed").await;
    let pass = h.wait_worker_pass(1).await;
    (online, fs, events, m, pass)
}

/// Продление со счётчиком `/certificate`.
pub(super) fn counted_cert_api(
    h: &mut H,
    expires: i64,
    refresh: i64,
) -> (Arc<AtomicUsize>, FetchServer) {
    let cert_calls = Arc::new(AtomicUsize::new(0));
    let cert_in = cert_calls.clone();
    let k1 = b64_key(1);
    let fs = FetchServer::install(h, move |req| {
        nl_api(req, 10, &k1, || {
            cert_in.fetch_add(1, Ordering::SeqCst);
            cert_ok(expires, refresh)
        })
    });
    (cert_calls, fs)
}

/// Гостевой API, где `/certificate` ждёт `Gate`; о входе в него сообщает канал.
pub(super) fn guest_api_holding_cert(
    h: &mut H,
    session: (&'static str, &'static str, &'static str),
    expires: i64,
    refresh: i64,
) -> (FetchServer, Gate, mpsc::UnboundedReceiver<()>) {
    let (cert_tx, cert_rx) = mpsc::unbounded_channel::<()>();
    let gate = Gate::new();
    let gate_in = gate.clone();
    let k1 = b64_key(1);
    let fs = FetchServer::install(h, move |req| {
        guest_nl_api(req, session, 10, &k1, || {
            let _ = cert_tx.send(());
            gate_in.wait();
            cert_ok(expires, refresh)
        })
    });
    (fs, gate, cert_rx)
}

/// Модуль поднят, автопродление не удалось, проход воркера окончен.
pub(super) async fn started_renew_failed(h: &mut H) -> (Running, mpsc::UnboundedReceiver<Recorded>, u64) {
    let mut events = h.hits("POST", "/events");
    let m = h.started().await;
    wait_event_reason(&mut events, "proton_renew_failed").await;
    let pass = h.wait_worker_pass(1).await;
    (m, events, pass)
}

/// [`start_with_api_down`] при туннелях `tunnels` в ядре: старт сделал один запрос к API.
pub(super) async fn start_down_with_tunnels(
    h: &mut H,
    tunnels: Value,
) -> (Arc<AtomicUsize>, FetchServer, mpsc::UnboundedReceiver<Recorded>, Running) {
    h.fake.rule("GET", "/tunnels", 200, tunnels);
    let (online, fs, events, m, _) = start_with_api_down(h, "offline", 10).await;
    assert_eq!(fs.calls().len(), 1);
    (online, fs, events, m)
}
