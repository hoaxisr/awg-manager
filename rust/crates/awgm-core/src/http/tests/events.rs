//! Тесты потока событий панели.

use super::*;
use awgm_devkit::within;

// Мутации: без `retry`; `retry` после `connected`; без `version` → красный.
#[tokio::test]
async fn events_first_frames_retry_and_version() {
    let x = hx().await;
    let mut body = x.admitted("GET", "/api/events", ("cookie", &x.login())).await.into_body();
    let mut next = async || String::from_utf8(body.frame().await.unwrap().unwrap().into_data().unwrap().to_vec()).unwrap();
    assert_eq!(next().await, "retry: 2000\n\n");
    let connected = next().await;
    let data = connected.strip_prefix("event: connected\ndata: ").unwrap_or_else(|| panic!("{connected}"));
    assert_eq!(serde_json::from_str::<Value>(data).unwrap(), json!({"instanceId": x.w.bus.instance_id(), "version": crate::VERSION}));
}

// Q2: ядро останавливается — браузер переподключится сам. Мутация: 503 → красный.
#[tokio::test]
async fn events_after_bus_close_is_empty_200() {
    let x = hx().await;
    x.w.bus.close();
    let r = x.admitted("GET", "/api/events", ("cookie", &x.login())).await;
    assert_eq!(r.headers()["content-type"], "text/event-stream");
    assert_eq!(said(r).await, (200, "retry: 2000\n\n".to_owned()));
}

// В7. Мутация: слать в поток все события ядра → после `IfaceChanged` кадр не тот, красный.
#[tokio::test]
async fn http_events_connected_then_invalidated() {
    let x = hx().await;
    let (mut body, mut buf) = (x.events().await, Vec::new());
    let (n, v) = frame(&mut body, &mut buf).await;
    assert_eq!((n.as_str(), v), ("connected", json!({"instanceId": x.w.bus.instance_id(), "version": crate::VERSION})));
    x.w.bus.publish(Event::Invalidated { resource: Key::module("hello.note"), reason: "saved".into() });
    assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "hello.note", "reason": "saved"})));
    let id: TunnelId = "t-abcdef".parse().unwrap();
    x.w.bus.publish(Event::Core(CoreEvent::IfaceChanged { id: "Wireguard2".into(), hook: awgm_proto::events::HookName::IfCreated }));
    x.w.bus.publish(Event::Core(CoreEvent::Viewers { present: true }));
    x.w.bus.publish(Event::Core(CoreEvent::TunnelCheck { id: id.clone().into(), state: awgm_proto::check::CheckEvent::Failed, cause: None, at: None }));
    x.w.bus.publish(Event::Core(CoreEvent::TunnelDeleted { id: id.clone() }));
    assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "tunnels", "reason": "deleted"})));
    // После удаления и о неизвестном id — та же инвалидация.
    x.w.bus.publish(Event::Core(CoreEvent::TunnelChanged { id }));
    assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "tunnels", "reason": "changed"})));
    // Событие одного модуля: панели — инвалидация.
    let port = CoreEvent::PortChanged { proto: awgm_proto::ports::Proto::Tcp, port: 2053.try_into().unwrap(), state: awgm_proto::ports::PortState::NotApplied };
    x.w.bus.publish(Event::Module { to: "hello".parse().unwrap(), event: port });
    assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "ports", "reason": "not_applied"})));
    x.w.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: "hello".parse().unwrap(), state: ModuleState::Failed }));
    assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "modules", "reason": "failed"})));
    x.w.bus.publish(Event::Invalidated { resource: Resource::Publications.into(), reason: "changed".into() });
    assert_eq!(frame(&mut body, &mut buf).await, ("resource:invalidated".into(), json!({"resource": "publications", "reason": "changed"})));
}

// Мутация: потоки модулей как `resource:invalidated` → красный.
#[tokio::test]
async fn http_events_stream_event_passes() {
    let x = hx().await;
    let (mut body, mut buf) = (x.events().await, Vec::new());
    frame(&mut body, &mut buf).await;
    x.w.bus.publish(Event::Stream { name: "hello.s".into(), data: json!({"step": 2}) });
    assert_eq!(frame(&mut body, &mut buf).await, ("hello.s".into(), json!({"step": 2})));
}

// Мутация: подписка `SubKind::Module` → `viewers` не меняется, красный.
#[tokio::test]
async fn http_events_subscriber_counts_as_viewer() {
    let x = hx().await;
    let mut tap = x.w.bus.tap();
    let viewers = |tap: &mut mpsc::UnboundedReceiver<Arc<Event>>| {
        let mut out = Vec::new();
        while let Ok(e) = tap.try_recv() {
            if let Event::Core(CoreEvent::Viewers { present }) = &*e {
                out.push(*present);
            }
        }
        out
    };
    let body = x.events().await;
    assert_eq!(viewers(&mut tap), [true]);
    drop(body);
    assert_eq!(viewers(&mut tap), [false]);
}

pub(super) const HOUR: Duration = Duration::from_secs(3600);

/// Как сервер: читает тело до конца и бросает его. Сколько это длилось и что пришло.
async fn drained(body: Body) -> (Duration, Bytes) {
    let t = Instant::now();
    let b = within("поток не кончился", body.collect()).await.unwrap().to_bytes();
    (t.elapsed(), b)
}

// ADR-0014. Мутации: поток без аренды; сперва события, потом конец входа → красный.
#[tokio::test(start_paused = true)]
async fn events_end_on_logout() {
    let x = hx().await;
    let (c, other) = (x.login(), x.login());
    let (body, mut lives) = (x.events_by(("cookie", &c)).await, x.events_by(("cookie", &other)).await);
    assert_eq!(x.admitted("POST", "/api/auth/logout", ("cookie", &c)).await.status(), StatusCode::NO_CONTENT);
    // Что случилось после выхода, вышедшему не идёт; прочим — идёт.
    x.w.bus.publish(Event::Stream { name: "hello.s".into(), data: json!(1) });
    assert_eq!(drained(body).await, (Duration::ZERO, Bytes::new()));
    assert_eq!(frame(&mut lives, &mut Vec::new()).await, ("hello.s".into(), json!(1)));
    assert!(x.w.bus.viewers());
    x.admitted("POST", "/api/auth/logout", ("cookie", &other)).await;
    drained(lives).await;
    assert!(!x.w.bus.viewers());
}

// Мутация: продлевать сессию на отправке события → красный.
#[tokio::test(start_paused = true)]
async fn events_end_at_session_expiry() {
    let x = hx().await;
    x.access.auth.sessions.set_ttl(HOUR);
    let mut body = x.events_by(("cookie", &x.login())).await;
    sleep(HOUR / 2).await;
    x.w.bus.publish(Event::Stream { name: "hello.s".into(), data: json!(1) });
    assert_eq!(frame(&mut body, &mut Vec::new()).await.0, "hello.s");
    let (t, _) = drained(body).await;
    // Таймер tokio округляет до миллисекунды вверх.
    assert!(t >= HOUR / 2 && t < HOUR / 2 + Duration::from_millis(10), "{t:?}");
}

// Мутация: аренда только у сессии → поток по ключу жив, красный.
#[tokio::test(start_paused = true)]
async fn events_end_on_key_rotation() {
    let x = hx().await;
    let c = x.login();
    let r = x.admitted("POST", "/api/auth/key", ("cookie", &c)).await;
    let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
    let key = format!("Bearer {}", v["key"].as_str().unwrap());
    let (by_key, mut by_session) = (x.events_by(("authorization", &key)).await, x.events_by(("cookie", &c)).await);
    assert_eq!(x.admitted("POST", "/api/auth/key", ("cookie", &c)).await.status(), StatusCode::CREATED);
    assert_eq!(drained(by_key).await, (Duration::ZERO, Bytes::new()));
    assert_eq!(frame(&mut by_session, &mut Vec::new()).await.1["resource"], "settings");
}

// П14. Мутации: без пинга; интервал от открытия, а не от последнего кадра → красный.
#[tokio::test(start_paused = true)]
async fn events_ping_every_25s_of_silence() {
    let x = hx().await;
    let mut body = x.events_by(("cookie", &x.login())).await;
    let t = Instant::now();
    let ping = async |body: &mut Body| {
        let f = within("пинга нет", body.frame()).await;
        assert_eq!(f.unwrap().unwrap().into_data().unwrap(), ":\n\n");
        t.elapsed().as_secs()
    };
    assert_eq!(ping(&mut body).await, 25);
    sleep(Duration::from_secs(20)).await;
    x.w.bus.publish(Event::Stream { name: "hello.s".into(), data: json!(1) });
    assert_eq!(frame(&mut body, &mut Vec::new()).await.0, "hello.s");
    assert_eq!(ping(&mut body).await, 70);
    assert_eq!(ping(&mut body).await, 95);
}
