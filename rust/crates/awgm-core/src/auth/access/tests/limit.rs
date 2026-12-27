//! Тесты ограничения попыток и входа через роутер.

use super::*;

// Порог 3 — по одному отказу локальной сети и прокси. Мутация: порог 5 вместо прочитанного → красный.
#[tokio::test(start_paused = true)]
async fn login_router_limit_follows_router_policy() {
    let x = hx().await;
    x.threshold(Some(3));
    assert_eq!(x.login(LAN, "wrong").await.status, 401);
    assert_eq!(x.login(PROXY, "wrong").await.status, 401);
    let line = |ip: &str, whose: &str| format!("W вход: способ router, клиент {ip}: способ router для {whose} закрыт на 185 с: предел отказов исчерпан");
    assert_eq!(closings(), [line(LAN, "локальной сети"), line(PROXY, "прокси роутера")]);
    let asked = x.a.requests();
    for from in [LAN2, PROXY, LAN] {
        let r = x.login(from, PASSWORD).await;
        assert_eq!(r.brief(), no(429, "too_many_attempts"));
        let secs = r.json()["details"]["retryAfter"].as_u64().unwrap();
        assert!((180..=185).contains(&secs), "{secs}");
        assert_eq!(r.headers["retry-after"], secs.to_string());
    }
    assert_eq!(x.a.requests(), asked, "роутер не спрошен");
    assert_eq!(x.left(LAN2), 5, "чужой предел — не отказ клиента");
    assert_eq!(crate::log::take_lines(), [""; 0], "429 журнал не растят");
    // Открылась и закрылась снова — новая строка.
    advance(Duration::from_secs(186)).await;
    assert_eq!(x.login(LAN2, "wrong").await.status, 401);
    assert_eq!(closings(), [line(LAN2, "локальной сети")]);
    // Без кэша: новая политика — со следующей попытки.
    x.threshold(Some(10));
    assert_eq!(x.login(LAN2, PASSWORD).await.status, 200);
}

// Мутация: `save` не зван → красный.
#[tokio::test(start_paused = true)]
async fn login_router_limit_survives_restart() {
    let mut x = hx().await;
    for from in [LAN, LAN2] {
        assert_eq!(x.login(from, "wrong").await.status, 401);
    }
    assert_eq!(x.stamps().len(), 2);
    x.restart();
    let asked = x.a.requests();
    crate::log::take_lines();
    for _ in 0..3 {
        assert_eq!(x.login("192.168.1.7", PASSWORD).await.brief(), no(429, "too_many_attempts"));
    }
    assert_eq!(x.a.requests(), asked);
    let log = crate::log::take_lines();
    assert!(log.len() == 1 && log[0].starts_with("W вход: способ router, клиент 192.168.1.7: способ router для локальной сети закрыт на 18"), "{log:?}");
    // Окно роутера вышло — вход открыт.
    advance(Duration::from_secs(186)).await;
    assert_eq!(x.login("192.168.1.7", PASSWORD).await.status, 200);
}

// Место занято попыткой в полёте: 429 есть, а закрытой доли ещё нет. Мутация: считать их закрытием → строка до
// отказа роутера, красный.
#[tokio::test(start_paused = true)]
async fn login_router_limit_held_by_flight_is_not_logged() {
    let x = hx().await;
    let (port, mut asked) = slow_router().await;
    x.router_at(port, Some(3));
    let mut first = std::pin::pin!(x.login(LAN, "wrong"));
    let reply = tokio::select! {
        r = &mut first => panic!("{r:?}"),
        r = asked.recv() => r.unwrap(),
    };
    assert_eq!(x.login(LAN2, PASSWORD).await.status, 429);
    assert_eq!(closings(), [""; 0]);
    reply.send(refused()).unwrap();
    assert_eq!(first.await.status, 401);
    assert_eq!(closings().len(), 1);
}

#[tokio::test(start_paused = true)]
async fn login_router_limit_does_not_block_entware() {
    let x = hx().await;
    for from in [LAN, LAN2] {
        assert_eq!(x.login(from, "wrong").await.status, 401);
    }
    assert_eq!(x.login("192.168.1.7", PASSWORD).await.status, 429);
    assert_eq!(x.entware("192.168.1.7", "root", "Hello world!").await.status, 200);
}

// До пароля дело не дошло: счётчики нулевые, причина — в журнале. Мутация: отказ считать → красный.
#[tokio::test(start_paused = true)]
async fn login_router_unavailable_503_not_counted() {
    let x = hx().await;
    let refused = async |why: &str| {
        crate::log::take_lines();
        let r = x.login(LAN, PASSWORD).await;
        assert_eq!(r.brief(), no(503, "router_unavailable"), "{why}");
        assert!(r.json().get("details").is_none(), "{why}: {r:?}");
        assert!(!r.text.contains(why), "{r:?}");
        let log = crate::log::take_lines();
        assert!(log.iter().any(|l| l.starts_with("E вход: способ router, клиент 192.168.1.5: пароль не проверен: ") && l.contains(why)), "{log:?}");
        assert_eq!((x.stamps(), x.left(LAN)), (vec![], 5), "{why}");
    };
    x.a.set_mode(FakeMode::Stall);
    refused("не ответил в срок").await;
    x.a.set_mode(FakeMode::Open200);
    refused("роутер без пароля").await;
    x.a.set_mode(FakeMode::Normal);
    let asked = x.a.requests();
    x.f.clear_rules();
    x.f.get_rule(HTTP, Reply::Transport);
    refused(HTTP).await;
    assert_eq!(x.a.requests(), asked);
}

// Моста в карте нет — его ищет список, адреса нет и там — 503, но не навсегда: адрес приносит хук. Мутации: адрес
// только из списка; без списка, когда в карте адреса нет → красный.
#[tokio::test(start_paused = true)]
async fn login_router_address_comes_with_the_hook() {
    let x = hx().await;
    let hook = |kind, address: &str| Hook { kind, id: "Bridge0".into(), system_name: "br0".into(), layer: String::new(), level: String::new(), address: address.into() };
    x.w.ndms.ifaces().apply(hook(HookKind::IfDestroyed, ""));
    assert_eq!(x.login(LAN, PASSWORD).await.status, 200, "мост — в списке");
    crate::log::take_lines();
    x.f.set_iface("Bridge0", json!({"address": ""}));
    x.w.ndms.ifaces().apply(hook(HookKind::IfDestroyed, ""));
    let asked = x.a.requests();
    assert_eq!(x.login(LAN, PASSWORD).await.brief(), no(503, "router_unavailable"));
    assert_eq!(crate::log::take_lines(), ["E вход: способ router, клиент 192.168.1.5: пароль не проверен: у Bridge0 нет адреса"]);
    assert_eq!((x.a.requests(), x.left(LAN)), (asked, 5));
    x.w.ndms.ifaces().apply(hook(HookKind::IfIpChanged, "127.0.0.1"));
    assert_eq!(x.login(LAN, PASSWORD).await.status, 200);
}

// Адрес из карты уже не роутера — новый берётся из списка один раз; чужой и там — не спрашиваем никого. Мутации:
// без сверки; сверять только адрес из карты → красный.
#[tokio::test(start_paused = true)]
async fn login_router_asks_only_an_own_address() {
    let x = hx().await;
    let moved = || {
        let (id, system_name, address) = ("Bridge0".into(), "br0".into(), "192.0.2.1".into());
        x.w.ndms.ifaces().apply(Hook { kind: HookKind::IfIpChanged, id, system_name, layer: String::new(), level: String::new(), address });
    };
    let lists = || x.f.gets("/rci/show/interface");
    moved();
    for _ in 0..2 {
        assert_eq!(x.login(LAN, PASSWORD).await.status, 200);
        assert_eq!(lists(), 1);
    }
    moved();
    x.f.set_iface("Bridge0", json!({"address": "192.0.2.1"}));
    crate::log::take_lines();
    let (asked, t) = (x.a.requests(), Instant::now());
    assert_eq!(x.login(LAN, PASSWORD).await.brief(), no(503, "router_unavailable"));
    let log = crate::log::take_lines();
    assert!(log.len() == 1 && log[0].contains("адрес Bridge0: 192.0.2.1 не на этом роутере"), "{log:?}");
    // К чужому узлу не ходили: соединение с ним заняло бы срок запроса.
    assert_eq!((x.a.requests(), t.elapsed(), x.stamps(), x.left(LAN)), (asked, Duration::ZERO, vec![], 5));
}

// Отказ «доля закрыта» клиенту не считается, поэтому и роутеру дорогим не бывает: одно чтение `ip http` и ни одного
// списка. Мутация: адрес — свежим списком → красный.
#[tokio::test(start_paused = true)]
async fn login_router_closed_share_reads_no_interface_list() {
    let x = hx().await;
    for from in [LAN, LAN2] {
        assert_eq!(x.login(from, "wrong").await.status, 401);
    }
    x.f.clear();
    let asked = x.a.requests();
    for _ in 0..50 {
        assert_eq!(x.login("192.168.1.7", PASSWORD).await.status, 429);
    }
    let read: Vec<_> = x.f.requests().into_iter().map(|r| r.path).collect();
    assert_eq!(read, [HTTP; 50]);
    assert_eq!(x.a.requests(), asked);
}

// Пароль у роутера был, ответа о нём нет: клиенту — 503 и ни отказа, роутеру — отметка. Мутация: `Unsure`
// как `Unavailable` → красный.
#[tokio::test(start_paused = true)]
async fn login_router_lost_after_proof_marks_only_the_router() {
    let x = hx().await;
    x.threshold(Some(3));
    x.a.set_mode(FakeMode::NoDataPhase2);
    let t = Instant::now();
    assert_eq!(x.login(PROXY, PASSWORD).await.brief(), no(503, "router_unavailable"));
    assert_eq!(t.elapsed(), Duration::ZERO, "задержка — только засчитанному отказу");
    assert_eq!((x.stamps(), x.left(PROXY)), (vec![(boot(), true)], 5));
    assert_eq!(closings().len(), 1, "и такая отметка закрывает долю");
}

// Мутации: `NoBudget` как `Wait` → 429; без `reason` → красный.
#[tokio::test(start_paused = true)]
async fn login_router_no_budget_503() {
    let x = hx().await;
    x.threshold(Some(1));
    let r = x.login(LAN, PASSWORD).await;
    assert_eq!((r.brief(), &r.json()["message"]), (no(503, "router_unavailable"), &json!("политика блокировки роутера не оставляет попыток")));
    assert_eq!(r.json()["details"], json!({"reason": "lockout_policy"}));
    assert_eq!(x.login(LAN2, PASSWORD).await.status, 503);
    assert_eq!((x.a.requests(), x.left(LAN)), (0, 5));
    assert_eq!(crate::log::take_lines(), ["E вход: способ router, клиент 192.168.1.5: пароль не проверен: политика блокировки роутера не оставляет попыток для локальной сети"]);
}
