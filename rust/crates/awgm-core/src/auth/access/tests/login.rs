//! Тесты входа: ответы, отказы, пароли и остановка.

use super::*;

#[tokio::test(start_paused = true)]
async fn login_router_sets_cookie_and_status() {
    let x = hx().await;
    let r = x.login(LAN, PASSWORD).await;
    assert_eq!((r.status, r.json()), (200, json!({"login": LOGIN, "method": "router"})));
    let (token, rest) = r.set_cookie().strip_prefix("awgm_session=").unwrap().split_once("; ").unwrap();
    assert!(token.len() == 64 && token.bytes().all(|b| b.is_ascii_hexdigit()), "{token}");
    assert_eq!(rest, "HttpOnly; SameSite=Strict; Path=/; Max-Age=2592000");
    let s = x.with(&r.cookie(), "GET", "/api/auth/status", "").await;
    assert_eq!((s.status, s.json()), (200, json!({"authenticated": true, "who": {"login": LOGIN, "method": "router"}, "methods": ["router", "entware"]})));
    assert_eq!(x.with(&r.cookie(), "GET", "/api/tunnels", "").await.status, 200);
    assert_eq!(x.with("a=1", "GET", "/api/tunnels", "").await.brief(), no(401, "auth_required"));
    assert_eq!((x.a.rejections(), x.stamps(), x.left(LAN)), (0, vec![], 5));
}

#[tokio::test(start_paused = true)]
async fn login_entware_ok() {
    let x = hx().await;
    let r = x.entware(LAN, "root", "Hello world!").await;
    assert_eq!((r.status, r.json()), (200, json!({"login": "root", "method": "entware"})));
    assert_eq!(x.with(&r.cookie(), "GET", "/api/tunnels", "").await.status, 200);
    assert_eq!((x.a.requests(), x.f.gets(HTTP)), (0, 0), "роутер ни при чём");
}

// Мутация: `method` по умолчанию — router → красный.
#[tokio::test(start_paused = true)]
async fn login_method_required() {
    let x = hx().await;
    let r = x.send(LAN, "POST", "/api/auth/login", &[], &json!({"login": LOGIN, "password": PASSWORD}).to_string()).await;
    assert_eq!(r.brief(), no(400, "invalid_body"));
    assert_eq!(x.a.requests(), 0);
}

// B4. Мутация: убрать задержку → красный.
#[tokio::test(start_paused = true)]
async fn login_wrong_password_401_after_delay() {
    let x = hx().await;
    for (n, entware) in [false, true].into_iter().enumerate() {
        let t = Instant::now();
        let r = if entware { x.entware(LAN, "root", "wrong").await } else { x.login(LAN, "wrong").await };
        assert_eq!(r.brief(), no(401, "auth_failed"));
        assert!(delayed(t), "{:?}", t.elapsed());
        assert!(!r.headers.contains_key("set-cookie"));
        assert_eq!(x.left(LAN), 4 - n);
    }
    // Отметка роутера — одна: пароль Entware он не видел.
    assert_eq!((x.a.rejections(), x.stamps()), (1, vec![(boot(), false)]));
}

// Мутация: свой текст любому из отказов → красный.
#[tokio::test(start_paused = true)]
async fn login_entware_rejections_collapse() {
    let x = hx().await;
    let mut seen = Vec::new();
    for (login, password) in [("root", "wrong"), ("nosuch", "Hello world!"), ("locked", "Hello world!")] {
        let t = Instant::now();
        let r = x.entware(LAN, login, password).await;
        assert!(delayed(t));
        seen.push((r.status, r.headers, r.text));
    }
    assert_eq!(seen[0].0, 401);
    assert!(seen.iter().all(|r| *r == seen[0]), "{seen:?}");
    assert_eq!(x.x.kdf.started(), 3);
}

// B3. Хэш — от `keenetic` (md5-crypt, `openssl passwd -1`).
#[tokio::test(start_paused = true)]
async fn login_weak_password_403_counts_failure() {
    let x = hx().await;
    std::fs::write(x.d.join("shadow"), "root:$1$KEEN$4l9jukOt7bnM8Y0ZqAcTP1:1::::::\n").unwrap();
    let t = Instant::now();
    assert_eq!(x.entware(LAN, "root", "keenetic").await.brief(), no(403, "weak_password"));
    assert!(delayed(t));
    assert_eq!((x.left(LAN), x.stamps()), (4, vec![]));
}

// B5. Мутации: порядок «роутер, потом ограничитель» → RCI спрошен; без заголовка → красный.
#[tokio::test(start_paused = true)]
async fn login_blocked_client_429_with_retry_after() {
    let x = hx().await;
    x.threshold(None);
    for _ in 0..5 {
        assert_eq!(x.login(LAN, "wrong").await.status, 401);
    }
    let closed = "W вход: способ router, клиент 192.168.1.5: отказов подряд — 5, клиент закрыт на 30 с";
    assert_eq!(closings(), [closed]);
    let (asked, rci, counted, t) = (x.a.requests(), x.f.requests().len(), x.x.kdf.started(), Instant::now());
    for r in [x.login(LAN, PASSWORD).await, x.entware(LAN, "root", "Hello world!").await] {
        assert_eq!((r.brief(), &r.json()["details"]), (no(429, "too_many_attempts"), &json!({"retryAfter": 30})));
        assert_eq!(r.headers["retry-after"], "30");
    }
    assert_eq!((x.a.requests(), x.f.requests().len(), x.x.kdf.started()), (asked, rci, counted));
    assert_eq!(t.elapsed(), Duration::ZERO);
    // Допуск отвечает тем же: неверный ключ того же клиента.
    let r = x.by_key("no", "GET", "/api/tunnels").await;
    assert_eq!((r.status, r.headers["retry-after"].to_str().unwrap()), (429, "30"));
    assert_eq!(crate::log::take_lines(), [""; 0], "429 журнал не растят");
    assert_eq!(x.login(LAN2, PASSWORD).await.status, 200);
    // Новый блок — новая строка.
    advance(Duration::from_secs(30)).await;
    assert_eq!(x.login(LAN, "wrong").await.status, 401);
    assert_eq!(closings(), [closed]);
}

// Сами неверные ключи журнал не растят, блок виден. Мутации: без строки; ключ в строке → красный.
#[tokio::test(start_paused = true)]
async fn wrong_keys_block_is_logged_once() {
    let x = hx().await;
    for status in [401, 401, 401, 401, 401, 429, 429] {
        assert_eq!(x.by_key("wrong-key", "GET", "/api/tunnels").await.status, status);
    }
    assert_eq!(crate::log::take_lines(), ["W ключ API: клиент 192.168.1.5: отказов подряд — 5, клиент закрыт на 30 с"]);
}

// Непроверенный пароль клиенту не считается, и строка на попытку растила бы журнал без предела. Мутации: строка на
// каждую; причина не сверяется; проверка — и отказом — не забывает прежнюю; память одна на оба способа → красный.
#[tokio::test(start_paused = true)]
async fn login_not_checked_is_logged_once_per_reason() {
    let x = hx().await;
    let lines = || -> Vec<String> { crate::log::take_lines().into_iter().filter(|l| l.starts_with("E ")).collect() };
    let line = |method: &str, why: &str| format!("E вход: способ {method}, клиент 192.168.1.5: пароль не проверен: {why}");
    let (open, slow) = (line("router", "роутер без пароля"), line("router", "/auth роутера не ответил в срок"));
    let shadow = line("entware", "базы учёток Entware не читаются");
    let router = async |mode: FakeMode, password: &str, status: u16| {
        x.a.set_mode(mode);
        assert_eq!(x.login(LAN, password).await.status, status);
    };
    let entware = async |status: u16| assert_eq!(x.entware(LAN, "root", "Hello world!").await.status, status);
    std::fs::remove_file(x.d.join("shadow")).unwrap();
    for _ in 0..5 {
        router(FakeMode::Open200, PASSWORD, 503).await;
        entware(503).await;
    }
    assert_eq!(lines(), [open.clone(), shadow.clone()]);
    router(FakeMode::Stall, PASSWORD, 503).await;
    router(FakeMode::Open200, PASSWORD, 503).await;
    assert_eq!(lines(), [slow, open.clone()], "причина сменилась");
    for (password, status) in [(PASSWORD, 200), ("wrong", 401)] {
        router(FakeMode::Normal, password, status).await;
        router(FakeMode::Open200, PASSWORD, 503).await;
        assert_eq!(lines(), std::slice::from_ref(&open), "пароль проверялся: {status}");
    }
    entware(503).await;
    assert_eq!(lines(), [""; 0], "способы — порознь");
    std::fs::write(x.d.join("shadow"), SHADOW).unwrap();
    entware(200).await;
    std::fs::remove_file(x.d.join("shadow")).unwrap();
    entware(503).await;
    assert_eq!(lines(), [shadow]);
}

// Скрипт на роутере с отозванным ключом. Мутации: считать и loopback; не считать всё, что с роутера → красный.
#[tokio::test(start_paused = true)]
async fn revoked_key_on_the_router_does_not_close_the_proxy() {
    let x = hx().await;
    let key = x.x.issue_key().await.unwrap();
    x.x.revoke_key().await.unwrap();
    let bearer = format!("Bearer {key}");
    for (from, status) in [("127.0.0.1", 200), (PROXY, 429)] {
        for _ in 0..5 {
            assert_eq!(x.send(from, "GET", "/api/tunnels", &[("authorization", &bearer)], "").await.status, 401);
        }
        assert_eq!(x.login(PROXY, PASSWORD).await.status, status, "{from}");
    }
}

// Клиент ушёл, пока роутер думал: отказ роутера всё равно записан — временем ответа, а не начала, — и
// клиенту засчитан. Мутации: проверка внутри запроса, а не своей задачей; `now` до обмена → красный.
#[tokio::test(start_paused = true)]
async fn login_dropped_client_still_records_failure() {
    let x = hx().await;
    let (port, mut asked) = slow_router().await;
    x.router_at(port, Some(5));
    let started = boot();
    let reply = tokio::select! {
        r = x.login(LAN, "wrong") => panic!("{r:?}"),
        r = asked.recv() => r.unwrap(),
    };
    advance(Duration::from_secs(7)).await;
    assert_eq!(x.left(LAN), 4, "попытка ещё в полёте");
    reply.send(refused()).unwrap();
    x.x.settle().await;
    assert_eq!(x.stamps(), [(started + 7, false)]);
    tokio::time::sleep(FAIL_DELAY).await;
    assert_eq!(x.left(LAN), 4);
}

// Мутации: `settle` не ждёт; новые обмены не закрыты → красный.
#[tokio::test(start_paused = true)]
async fn stop_waits_for_started_exchange_and_starts_no_new() {
    let x = hx().await;
    let (port, mut asked) = slow_router().await;
    x.router_at(port, Some(5));
    let reply = tokio::select! {
        r = x.login(LAN, "wrong") => panic!("{r:?}"),
        r = asked.recv() => r.unwrap(),
    };
    let mut stop = std::pin::pin!(x.x.settle());
    // Закрыто самим вызовом, а не ожиданием.
    assert_eq!(x.login(LAN2, PASSWORD).await.brief(), no(503, "unavailable"));
    assert!(timeout(Duration::from_secs(1), &mut stop).await.is_err());
    assert!(asked.try_recv().is_err());
    reply.send(refused()).unwrap();
    stop.await;
    assert_eq!(x.stamps().len(), 1);
    // Начатых нет — ждать нечего.
    x.x.settle().await;
}

// Обращения продлевают сессию только в памяти: срок после перезапуска идёт от последнего, а не от входа.
// Мутация: `settle` не пишет файл → 401, красный.
#[tokio::test(start_paused = true)]
async fn stop_saves_last_use_of_sessions() {
    let mut x = hx().await;
    let c = x.cookie().await;
    advance(Duration::from_secs(20 * 3600)).await;
    assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
    x.x.settle().await;
    x.restart();
    advance(Duration::from_secs(10 * 3600)).await;
    assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
}

// Обмен стоит в очереди счёта, доказательства у роутера нет: остановка его прекращает, а не ждёт очереди.
// Мутация: не прекращать → остановка висит, красный.
#[tokio::test(start_paused = true)]
async fn stop_drops_exchange_before_proof() {
    let x = hx().await;
    let _turn = x.x.kdf.hold().await;
    let mut login = std::pin::pin!(x.login(LAN, PASSWORD));
    assert!(timeout(Duration::from_secs(1), &mut login).await.is_err());
    assert_eq!(x.a.requests(), 2, "ждёт счёта");
    let t = Instant::now();
    let (r, ()) = timeout(Duration::from_secs(60), async { tokio::join!(login, x.x.settle()) }).await.expect("остановка ждёт очереди счёта");
    assert_eq!((r.brief(), t.elapsed()), (no(503, "unavailable"), Duration::ZERO));
    assert_eq!((x.stamps(), x.left(LAN)), (vec![], 5));
    // Ответ — тот же, что у входа после остановки; отказа в журнале нет.
    assert_eq!(r.text, x.login(LAN, PASSWORD).await.text);
    assert_eq!(crate::log::take_lines(), [] as [&str; 0]);
}

#[tokio::test(start_paused = true)]
async fn login_entware_unavailable_503() {
    let x = hx().await;
    std::fs::remove_file(x.d.join("shadow")).unwrap();
    let t = Instant::now();
    assert_eq!(x.entware(LAN, "root", "Hello world!").await.brief(), no(503, "entware_unavailable"));
    assert_eq!((t.elapsed(), x.left(LAN)), (Duration::ZERO, 5));
    assert!(crate::log::take_lines().iter().any(|l| l.starts_with("E вход: способ entware, клиент 192.168.1.5: ")));
}

// Мутация: запись `core.json` на входе → красный.
#[tokio::test(start_paused = true)]
async fn login_writes_no_flash() {
    let x = hx().await;
    let c = x.cookie().await;
    assert_eq!(x.with(&c, "PUT", "/api/settings/auth", r#"{"sessionTtlHours":5}"#).await.status, 200);
    let was = x.core_json();
    let c = x.login(LAN, PASSWORD).await.cookie();
    for _ in 0..50 {
        assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
    }
    assert_eq!(x.login(LAN, "wrong").await.status, 401);
    assert_eq!(x.with(&c, "POST", "/api/auth/logout", "").await.status, 204);
    assert_eq!(x.core_json(), was);
}

// Мутация: логин в строке журнала → красный.
#[tokio::test(start_paused = true)]
async fn login_log_has_no_secrets() {
    let x = hx().await;
    let token = x.login(LAN, PASSWORD).await.cookie();
    assert_eq!(x.login(PROXY, "wrong-secret").await.status, 401);
    x.entware(LAN, "root", "wrong-secret").await;
    let log = crate::log::take_lines();
    assert_eq!(log, [
        "I вход: способ router, клиент 192.168.1.5: пароль принят",
        "W вход: способ router, клиент 192.168.1.1: отказ: неверный логин или пароль",
        "W вход: способ entware, клиент 192.168.1.5: отказ: неверный логин или пароль",
    ]);
    let token = token.strip_prefix("awgm_session=").unwrap();
    for secret in [LOGIN, PASSWORD, "root", "wrong-secret", token] {
        assert!(!log.concat().contains(secret), "{secret}");
    }
}

// Мутация: предел экстрактора как есть → 413, красный.
#[tokio::test(start_paused = true)]
async fn login_oversize_body_400() {
    let x = hx().await;
    let good = body(LOGIN, PASSWORD, "router");
    let pad = |n: usize| format!("{}{good}", " ".repeat(n - good.len()));
    assert_eq!(x.send(LAN, "POST", "/api/auth/login", &[], &pad(4097)).await.brief(), no(400, "invalid_body"));
    assert_eq!(x.send(LAN, "POST", "/api/auth/login", &[], &pad(4096)).await.status, 200);
}

// Мутации: предел длиннее; пустые принимаются → счёт начат, красный.
#[tokio::test(start_paused = true)]
async fn login_long_password_400() {
    let x = hx().await;
    let (long, edge) = ("п".repeat(129), "п".repeat(128));
    for (login, password) in [("root", long.as_str()), ("root", ""), ("", "x"), (&"л".repeat(33), "x")] {
        for method in ["entware", "router"] {
            let r = x.send(LAN, "POST", "/api/auth/login", &[], &body(login, password, method)).await;
            assert_eq!(r.brief(), no(400, "invalid_body"), "{} {}", login.len(), password.len());
            assert!(password.is_empty() || !r.text.contains(&format!("\"{password}")), "{r:?}");
        }
    }
    assert_eq!((x.x.kdf.started(), x.a.requests(), x.left(LAN)), (0, 0, 5));
    assert_eq!(x.entware(LAN, &"л".repeat(32), &edge).await.status, 401);
    assert_eq!(x.x.kdf.started(), 1);
}

// Go: `TestAuthLogin_MalformedBodyNotCounted`. Мутация: разбор после `begin` с отказом в счёт → красный.
#[tokio::test(start_paused = true)]
async fn login_malformed_body_not_counted() {
    let x = hx().await;
    let bad = [
        "", "{", "[]", "null", r#""s3cret""#, r#"{"login":"admin","password":"s3cret"}"#, r#"{"login":"admin","password":["s3cret"],"method":"router"}"#,
        r#"{"login":"admin","password":"s3cret","method":"s3cret"}"#, r#"{"login":"admin","password":"s3cret","method":"router","s3cret":1}"#, r#"{"login":"s3cret","method":"router"}"#,
    ];
    for b in bad {
        let r = x.send(LAN, "POST", "/api/auth/login", &[], b).await;
        assert_eq!(r.brief(), no(400, "invalid_body"), "{b}");
        assert!(!r.text.contains("s3cret"), "{r:?}");
    }
    assert_eq!(x.login(LAN, PASSWORD).await.status, 200);
}

// Мутация: `create` без прежнего токена → красный.
#[tokio::test(start_paused = true)]
async fn login_with_live_cookie_replaces_session() {
    let x = hx().await;
    let (old, other) = (x.cookie().await, x.cookie().await);
    let again = async |password: &str| x.send(LAN, "POST", "/api/auth/login", &[("cookie", &old)], &body(LOGIN, password, "router")).await;
    assert_eq!(again("wrong").await.status, 401);
    assert_eq!(x.with(&old, "GET", "/api/tunnels", "").await.status, 200, "отказ прежнюю не кончает");
    let new = again(PASSWORD).await.cookie();
    assert_eq!(x.with(&old, "GET", "/api/tunnels", "").await.brief(), no(401, "session_expired"));
    for c in [&new, &other] {
        assert_eq!(x.with(c, "GET", "/api/tunnels", "").await.status, 200);
    }
}
