//! Тесты билетов, выхода, ключа API и настроек входа.

use super::*;

// Мутация: билет вошедшему по ключу → красный.
#[tokio::test(start_paused = true)]
async fn ticket_endpoint_guarded_and_bound() {
    let x = hx().await;
    assert_eq!(x.with("a=1", "POST", "/api/auth/ticket", "").await.brief(), no(401, "auth_required"));
    let c = x.cookie().await;
    let r = x.with(&c, "POST", "/api/auth/ticket", "").await;
    let v = r.json();
    let t = v["ticket"].as_str().unwrap();
    assert_eq!((r.status, t.len(), v.as_object().unwrap().len()), (200, 64, 1));
    // Билет — этой сессии: допускает рукопожатие и кончается вместе с ней.
    let ws = async |t: &str| x.send(LAN, "GET", &format!("/api/m/nope/ws?ticket={t}"), &[("upgrade", "websocket"), ("connection", "Upgrade")], "").await.brief();
    assert_eq!(ws(t).await, no(404, "not_found"));
    assert_eq!(ws(t).await, no(401, "auth_required"));
    let t = x.with(&c, "POST", "/api/auth/ticket", "").await.json()["ticket"].as_str().unwrap().to_owned();
    let key = x.with(&c, "POST", "/api/auth/key", "").await.json()["key"].as_str().unwrap().to_owned();
    assert_eq!(x.by_key(&key, "POST", "/api/auth/ticket").await.brief(), no(400, "invalid_body"));
    let both = [("cookie", c.as_str()), ("authorization", &format!("Bearer {key}"))];
    assert_eq!(x.send(LAN, "POST", "/api/auth/ticket", &both, "").await.brief(), no(400, "invalid_body"));
    x.with(&c, "POST", "/api/auth/logout", "").await;
    assert_eq!(ws(&t).await, no(401, "auth_required"));
}

// Мутация: выход только стирает cookie → красный.
#[tokio::test(start_paused = true)]
async fn logout_ends_session_and_clears_cookie() {
    let x = hx().await;
    let (c, other) = (x.cookie().await, x.cookie().await);
    let r = x.with(&c, "POST", "/api/auth/logout", "").await;
    assert_eq!((r.status, r.set_cookie()), (204, "awgm_session=; HttpOnly; SameSite=Strict; Path=/; Max-Age=0"));
    assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.brief(), no(401, "session_expired"));
    assert_eq!(x.with(&other, "GET", "/api/tunnels", "").await.status, 200);
    assert_eq!(x.with("a=1", "POST", "/api/auth/logout", "").await.status, 204);
}

// Cookie с нашим именем может поставить и соседний сервис. Мутации: смотреть только первую; выход кончает
// одну; вход заменяет первую предъявленную, а не живую; вход заменяет все → красный.
#[tokio::test(start_paused = true)]
async fn login_status_and_logout_look_at_every_cookie() {
    let x = hx().await;
    let (a, b) = (x.cookie().await, x.cookie().await);
    let alive = async |c: &str| x.with(c, "GET", "/api/auth/status", "").await.json()["authenticated"] == true;
    let all = format!("awgm_session=bad; {a}; {b}");
    assert!(alive(&all).await);
    assert_eq!(x.with(&all, "POST", "/api/auth/ticket", "").await.status, 200);
    let new = x.send(LAN, "POST", "/api/auth/login", &[("cookie", &all)], &body(LOGIN, PASSWORD, "router")).await.cookie();
    assert_eq!((alive(&a).await, alive(&b).await, alive(&new).await), (false, true, true));
    assert_eq!(x.with(&format!("awgm_session=bad; {b}; {new}"), "POST", "/api/auth/logout", "").await.status, 204);
    assert_eq!((alive(&b).await, alive(&new).await), (false, false));
}

// Мутация: `lookup` вместо `peek` → красный.
#[tokio::test(start_paused = true)]
async fn status_does_not_slide() {
    let x = hx().await;
    let c = x.cookie().await;
    let status = async || x.with(&c, "GET", "/api/auth/status", "").await.json()["authenticated"].clone();
    advance(hours(23)).await;
    assert_eq!(status().await, true);
    advance(hours(1)).await;
    assert_eq!(status().await, false);
    assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.brief(), no(401, "session_expired"));
}

// Мутация: способы — постоянный список → красный.
#[tokio::test(start_paused = true)]
async fn status_methods_reflect_entware_files() {
    let x = hx().await;
    let status = async || x.with("a=1", "GET", "/api/auth/status", "").await.json();
    assert_eq!(status().await, json!({"authenticated": false, "methods": ["router", "entware"]}));
    std::fs::remove_file(x.d.join("shadow")).unwrap();
    assert_eq!(status().await["methods"], json!(["router"]));
    std::fs::write(x.d.join("passwd"), "root:x:0:0::/:/bin/sh\n").unwrap();
    assert_eq!(status().await["methods"], json!(["router", "entware"]));
}

// Мутации: ключ в файле вместо хэша; ответ настроек с хэшем; ответ с ключом без `no-store` → красный.
#[tokio::test(start_paused = true)]
async fn key_issue_shows_once_then_hash_only() {
    use sha2::Digest;
    let x = hx().await;
    let c = x.cookie().await;
    let issue = async || {
        let r = x.with(&c, "POST", "/api/auth/key", "").await;
        assert_eq!((r.status, r.headers["cache-control"].to_str().unwrap()), (201, "no-store"));
        r.json()["key"].as_str().unwrap().to_owned()
    };
    let key = issue().await;
    let hex = key.strip_prefix("awgk_").unwrap();
    assert!(hex.len() == 64 && hex.bytes().all(|b| b.is_ascii_hexdigit()), "{key}");
    let file = String::from_utf8(x.core_json().0).unwrap();
    let hash: String = sha2::Sha256::digest(&key).iter().map(|b| format!("{b:02x}")).collect();
    let v: Value = serde_json::from_str(&file).unwrap();
    assert_eq!(v["settings"]["auth"]["apiKeyHash"], hash.as_str());
    assert!(!file.contains(hex));
    let s = x.with(&c, "GET", "/api/settings", "").await;
    assert_eq!((s.status, s.json()), (200, json!({"auth": {"sessionTtlHours": 24, "apiKey": true}})));
    assert_eq!(x.by_key(&key, "GET", "/api/tunnels").await.status, 200);
    let new = issue().await;
    assert_eq!(x.by_key(&key, "GET", "/api/tunnels").await.brief(), no(401, "auth_required"));
    assert_eq!(x.by_key(&new, "GET", "/api/tunnels").await.status, 200);
    let log = crate::log::take_lines().concat();
    assert!(!log.contains(hex) && !log.contains(&hash), "{log}");
}

// Мутация: отзыв без записи → красный.
#[tokio::test(start_paused = true)]
async fn key_revoke_closes_key() {
    let x = hx().await;
    let c = x.cookie().await;
    let key = x.with(&c, "POST", "/api/auth/key", "").await.json()["key"].as_str().unwrap().to_owned();
    let lease = x.x.auth.enter_by_key(&key).unwrap();
    assert!(timeout(FAIL_DELAY, lease.ended()).await.is_err());
    assert_eq!(x.with(&c, "DELETE", "/api/auth/key", "").await.status, 204);
    assert!(timeout(FAIL_DELAY, lease.ended()).await.is_ok(), "потоки вошедшего по ключу");
    assert_eq!(x.by_key(&key, "GET", "/api/tunnels").await.brief(), no(401, "auth_required"));
    assert_eq!(x.with(&c, "GET", "/api/settings", "").await.json()["auth"]["apiKey"], false);
    let was = x.core_json();
    assert_eq!(x.with(&c, "DELETE", "/api/auth/key", "").await.status, 204);
    assert_eq!(x.core_json(), was);
}

// Записать не вышло — прежний ключ и прежний срок действуют. Мутация: применить до записи → красный.
#[tokio::test(start_paused = true)]
async fn key_and_ttl_apply_only_after_write() {
    let x = hx().await;
    let c = x.cookie().await;
    let key = x.with(&c, "POST", "/api/auth/key", "").await.json()["key"].as_str().unwrap().to_owned();
    let lease = x.x.auth.enter_by_key(&key).unwrap();
    let mut events = x.w.bus.tap();
    x.break_core_json();
    crate::log::take_lines();
    for (m, p, b) in [("POST", "/api/auth/key", ""), ("DELETE", "/api/auth/key", ""), ("PUT", "/api/settings/auth", r#"{"sessionTtlHours":1}"#)] {
        assert_eq!(x.with(&c, m, p, b).await.brief(), no(500, "internal"), "{m} {p}");
    }
    let log = crate::log::take_lines();
    assert!(log.len() == 3 && log.iter().all(|l| l.starts_with("E настройки входа не записаны: ") && l.contains("core.json")), "{log:?}");
    assert!(timeout(FAIL_DELAY, lease.ended()).await.is_err());
    assert_eq!(x.by_key(&key, "GET", "/api/tunnels").await.status, 200);
    assert_eq!(event(&mut events), None);
    advance(hours(2)).await;
    assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
}

// Клиент ушёл посреди отзыва: записанное всё равно применено. Мутация: запись внутри запроса, а не своей
// задачей → красный.
#[tokio::test(start_paused = true)]
async fn key_revoke_outlives_dropped_client() {
    let x = hx().await;
    let key = x.x.issue_key().await.unwrap();
    let lease = x.x.auth.enter_by_key(&key).unwrap();
    // Один опрос: правка в очереди хранилища, ответа ещё нет.
    assert!(futures_now(x.x.revoke_key()).await.is_none());
    timeout(Duration::from_secs(5), lease.ended()).await.expect("отзыв не применён");
    assert!(!x.x.auth.key_matches(&key));
}

/// Один опрос, затем работа брошена.
async fn futures_now<T>(f: impl Future<Output = T>) -> Option<T> {
    let mut f = std::pin::pin!(f);
    std::future::poll_fn(|cx| {
        std::task::Poll::Ready(match f.as_mut().poll(cx) {
            std::task::Poll::Ready(v) => Some(v),
            std::task::Poll::Pending => None,
        })
    })
    .await
}

#[tokio::test(start_paused = true)]
async fn key_endpoints_guarded() {
    let x = hx().await;
    for (m, p) in [("POST", "/api/auth/key"), ("DELETE", "/api/auth/key"), ("GET", "/api/settings"), ("PUT", "/api/settings/auth")] {
        assert_eq!(x.with("a=1", m, p, r#"{"sessionTtlHours":2}"#).await.brief(), no(401, "auth_required"), "{m} {p}");
    }
    assert!(!x.d.join("core.json").exists());
}

// B12, B13. Мутации: снять `deny_unknown_fields`; снять проверку пределов; не звать `set_ttl` → красный.
#[tokio::test(start_paused = true)]
async fn settings_auth_put_validates_and_applies() {
    let x = hx().await;
    let c = x.cookie().await;
    for (b, path) in [
        (r#"{"sessionTtlHours":0}"#, "settings.auth.sessionTtlHours: 0 вне 1…720"),
        (r#"{"sessionTtlHours":721}"#, "settings.auth.sessionTtlHours: 721 вне 1…720"),
        (r#"{"sessionTtlHours":"24"}"#, "settings.auth.sessionTtlHours: "),
        (r#"{}"#, "sessionTtlHours"),
        (r#"{"sessionTtlHours":2,"bogus":1}"#, "`bogus`"),
        (r#"{"sessionTtlHours":2,"apiKeyHash":"cafebabe"}"#, "`apiKeyHash`"),
        (r#"{"sessionTtlHours":2,"apiKey":false}"#, "`apiKey`"),
    ] {
        let r = x.with(&c, "PUT", "/api/settings/auth", b).await;
        assert_eq!(r.brief(), no(400, "invalid_body"), "{b}");
        assert!(r.json()["message"].as_str().unwrap().contains(path) && !r.text.contains("cafebabe"), "{r:?}");
    }
    assert!(!x.d.join("core.json").exists());
    let r = x.with(&c, "PUT", "/api/settings/auth", r#"{"sessionTtlHours":2}"#).await;
    assert_eq!((r.status, r.json()), (200, json!({"sessionTtlHours": 2, "apiKey": false})));
    assert_eq!(x.with(&c, "GET", "/api/settings", "").await.json(), json!({"auth": {"sessionTtlHours": 2, "apiKey": false}}));
    // Открытой сессии — тоже; срок — от последнего запроса.
    advance(hours(1)).await;
    assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
    advance(hours(2) - Duration::from_secs(1)).await;
    assert_eq!(x.with(&c, "GET", "/api/auth/status", "").await.json()["authenticated"], true);
    advance(Duration::from_secs(1)).await;
    assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.brief(), no(401, "session_expired"));
}

// Новый срок — и после перезапуска. Мутация: `open` с умолчанием вместо прочитанного → красный.
#[tokio::test(start_paused = true)]
async fn settings_auth_ttl_survives_restart() {
    let mut x = hx().await;
    let c = x.cookie().await;
    assert_eq!(x.with(&c, "PUT", "/api/settings/auth", r#"{"sessionTtlHours":48}"#).await.status, 200);
    advance(hours(47)).await;
    x.restart();
    assert_eq!(x.with(&c, "GET", "/api/tunnels", "").await.status, 200);
}

// Мутация: применять и сообщать без записи (`Unchanged` как `Written`) → красный.
#[tokio::test(start_paused = true)]
async fn settings_auth_same_value_not_written() {
    let x = hx().await;
    let c = x.cookie().await;
    let put = async |n: u16| x.with(&c, "PUT", "/api/settings/auth", &json!({"sessionTtlHours": n}).to_string()).await.status;
    // Умолчание — то же значение: файла не появилось.
    assert_eq!(put(24).await, 200);
    assert!(!x.d.join("core.json").exists());
    assert_eq!(put(5).await, 200);
    let (was, mut events) = (x.core_json(), x.w.bus.tap());
    assert_eq!(put(5).await, 200);
    assert_eq!((x.core_json(), event(&mut events)), (was, None));
}

// Мутация: снять публикацию → красный.
#[tokio::test(start_paused = true)]
async fn settings_change_publishes_invalidation() {
    let x = hx().await;
    let c = x.cookie().await;
    let mut events = x.w.bus.tap();
    for (m, p, b) in [("PUT", "/api/settings/auth", r#"{"sessionTtlHours":2}"#), ("POST", "/api/auth/key", ""), ("DELETE", "/api/auth/key", "")] {
        assert!(x.with(&c, m, p, b).await.status < 300);
        assert_eq!(event(&mut events), Some(("settings".to_owned(), "changed".to_owned())), "{m} {p}");
        assert_eq!(event(&mut events), None);
    }
    // До панели событие доходит.
    let mut stream = x.stream(LAN, "GET", "/api/events", &[("cookie", &c)], "").await.into_body();
    let mut frame = async || String::from_utf8(stream.frame().await.unwrap().unwrap().into_data().unwrap().to_vec()).unwrap();
    assert_eq!(frame().await, "retry: 2000\n\n");
    assert!(frame().await.contains("connected"));
    x.with(&c, "POST", "/api/auth/key", "").await;
    assert_eq!(frame().await, "event: resource:invalidated\ndata: {\"reason\":\"changed\",\"resource\":\"settings\"}\n\n");
}
