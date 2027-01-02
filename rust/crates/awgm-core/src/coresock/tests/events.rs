//! Тесты событий модуля.

use super::*;
use awgm_proto::check::{CheckCause, CheckEvent};

pub(super) async fn next(ev: &mut Events) -> CoreEvent {
    awgm_devkit::within("событие не пришло", ev.next()).await.expect("поток оборвался")
}

pub(super) fn changed(n: u32) -> Event {
    Event::Core(CoreEvent::TunnelChanged { id: TunnelId::from_u30(n) })
}

// Мутация: убрать фильтр собственного имени → следующим придёт `module.changed` hello, красный.
#[tokio::test(start_paused = true)]
async fn coresock_events_connected_viewers_then_bus() {
    let c = cx().await;
    let mut ev = c.core("hello").events().await.unwrap();
    assert_eq!(next(&mut ev).await, CoreEvent::Connected { core_version: crate::VERSION.into(), instance_id: c.w.bus.instance_id().into() });
    assert_eq!(next(&mut ev).await, CoreEvent::Viewers { present: false });
    c.w.bus.publish(changed(1));
    assert_eq!(Event::Core(next(&mut ev).await), changed(1));
    c.w.bus.publish(Event::Invalidated { resource: Key::module("hello.note"), reason: "r".into() });
    c.w.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: "hello".parse().unwrap(), state: ModuleState::Running }));
    let ro = CoreEvent::ModuleChanged { name: "ro".parse().unwrap(), state: ModuleState::Failed };
    c.w.bus.publish(Event::Core(ro.clone()));
    assert_eq!(next(&mut ev).await, ro);
}

// pingcheck B17. Мутация: без ветви `Notice::Check` в супервизоре — в `failed_event_after_repair`; здесь —
// байты кадра. Мутации: другое имя события или поле в `CoreEvent` → красный.
#[tokio::test]
async fn module_gets_tunnel_check() {
    let c = cx().await;
    let s = tokio::net::UnixStream::connect(&c.sock).await.unwrap();
    let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
    tokio::spawn(conn);
    let req = hyper::Request::builder().uri("/events").header("host", "localhost").header(HEADER_MODULE, "ro");
    let mut body = tx.send_request(req.body(Full::new(Bytes::new())).unwrap()).await.unwrap().into_body();
    let mut text = String::new();
    let e = Event::Core(CoreEvent::TunnelCheck { id: "t-abcdef".parse().unwrap(), state: CheckEvent::Failed, cause: Some(CheckCause::NoLink), at: Some(7) });
    while !text.contains("tunnel.check") {
        let f = within(body.frame()).await.expect("поток оборвался").unwrap();
        text.push_str(std::str::from_utf8(&f.into_data().unwrap()).unwrap());
        // Подписка есть — первый кадр уже пришёл.
        c.w.bus.publish(e.clone());
    }
    let at = text.find("event: tunnel.check").unwrap();
    let want = "event: tunnel.check\ndata: {\"at\":7,\"cause\":\"no_link\",\"id\":\"t-abcdef\",\"state\":\"failed\"}\n\n";
    assert!(text[at..].starts_with(want), "{text:?}");
}

// Мутация: подписчик без закрытия при переполнении (отбрасывать событие) → после 64
// событий поток ждёт, а не переподключается: срок, красный.
#[tokio::test(start_paused = true)]
async fn coresock_events_overflow_closes_stream() {
    let c = cx().await;
    let mut ev = c.core("hello").events().await.unwrap();
    assert!(matches!(next(&mut ev).await, CoreEvent::Connected { .. }));
    assert!(matches!(next(&mut ev).await, CoreEvent::Viewers { .. }));
    // Без `await` между публикациями: сервер не вычитывает подписку, буфер переполняется.
    for n in 0..=EVENTS_CAP as u32 {
        c.w.bus.publish(changed(n));
    }
    for n in 0..EVENTS_CAP as u32 {
        assert_eq!(Event::Core(next(&mut ev).await), changed(n));
    }
    // Конец потока → одно переподключение: новый `connected`.
    assert!(matches!(next(&mut ev).await, CoreEvent::Connected { .. }));
}

// Мутация: не сверять ключ с манифестом → `hello.other` 204, красный.
#[tokio::test]
async fn coresock_post_events_checks_manifest() {
    let c = cx().await;
    let mut tap = c.w.bus.tap();
    let hello = c.core("hello");
    hello.publish(&Publish::Invalidate { resource: "hello.note".into(), reason: "added".into() }).await.unwrap();
    assert_eq!(*tap.recv().await.unwrap(), Event::Invalidated { resource: Key::module("hello.note"), reason: "added".into() });
    let (s, v) = c.call("POST", "/events", "hello", json!({"stream": "hello.s", "data": {"step": 2}})).await;
    assert_eq!(s, 204, "{v}");
    assert_eq!(*tap.recv().await.unwrap(), Event::Stream { name: "hello.s".into(), data: json!({"step": 2}) });
    for (who, b) in [
        ("hello", json!({"stream": "hello.note", "data": {}})),
        ("hello", json!({"resource": "hello.s", "reason": "r"})),
        ("hello", json!({"resource": "hello.other", "reason": "r"})),
        ("hello", json!({"resource": "ro.x", "reason": "r"})),
        ("hello", json!({"resource": "tunnels", "reason": "r"})),
    ] {
        let (s, v) = c.call("POST", "/events", who, b.clone()).await;
        assert_eq!((s, err(&v)), (400, "unknown_resource"), "{b}: {v}");
    }
    let (s, v) = c.call("POST", "/events", "hello", json!({"resource": "hello.note"})).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
    assert!(tap.try_recv().is_err());
}

// Мутации: `Raw` без своего предела у `/events` → 204; вернуть экстрактор `Bytes` →
// тело 413 — текст — красный.
#[tokio::test]
async fn coresock_post_events_body_limited() {
    let c = cx().await;
    let mut tap = c.w.bus.tap();
    // Хвост из пробелов: JSON годен при любой длине.
    let sized = |n: usize| format!("{:<n$}", json!({"resource": "hello.note", "reason": "r"}).to_string());
    assert_eq!(c.raw("POST", "/events", Some("hello"), &sized(EVENT_BODY_MAX)).await, (204, String::new()));
    assert!(tap.try_recv().is_ok());
    let (s, b) = c.raw("POST", "/events", Some("hello"), &sized(EVENT_BODY_MAX + 1)).await;
    assert_eq!((s, serde_json::from_str(&b).as_ref().map(err).unwrap()), (413, "body_too_large"), "{b}");
    assert!(b.contains("16384 байт"), "{b}");
    assert!(tap.try_recv().is_err());
    // Предел — только у событий.
    let (s, v) = c.call("POST", "/ndms/write", "hello", json!({"cmds": [], "tolerate": ["x".repeat(EVENT_BODY_MAX)]})).await;
    assert_eq!((s, err(&v)), (400, "invalid_body"), "{v}");
}

// Мутации: без отбора по `reads` у `shared.changed`; без `shared::of` на `module.changed` либо без отбора
// по имени соседа; `shares` при объявлении не сверять → красный.
#[tokio::test]
async fn coresock_shared_changed_reaches_only_readers() {
    let keys = |name: &str, f: fn(&mut Manifest) -> &mut Vec<String>, keys: &[&str]| {
        let mut i = installed(name, &[], &[], &[]);
        *f(Arc::make_mut(&mut i.manifest)) = keys.iter().map(|k| k.to_string()).collect();
        (i, me())
    };
    let mods = vec![
        keys("hello", |m| &mut m.reads, &["other.x", "ro.x"]),
        keys("other", |m| &mut m.shares, &["other.x", "other.y"]),
        keys("ro", |m| &mut m.reads, &[]),
    ];
    let c = cx_on(FakeNdms::start(KN1810).await, None, mods).await;
    let (mut hello, mut ro) = (c.core("hello").events().await.unwrap(), c.core("ro").events().await.unwrap());
    for ev in [&mut hello, &mut ro] {
        next(ev).await;
        next(ev).await;
    }
    let other = c.core("other");
    for key in ["other.y", "other.x"] {
        other.publish(&Publish::Shared { shared: key.into() }).await.unwrap();
    }
    let x = CoreEvent::SharedChanged { key: "other.x".into() };
    assert_eq!(next(&mut hello).await, x);
    let stopped = CoreEvent::ModuleChanged { name: "other".parse().unwrap(), state: ModuleState::Stopped };
    c.w.bus.publish(Event::Core(stopped.clone()));
    c.w.bus.publish(changed(1));
    for want in [stopped.clone(), x] {
        assert_eq!(next(&mut hello).await, want);
    }
    assert_eq!(Event::Core(next(&mut hello).await), changed(1));
    assert_eq!(next(&mut ro).await, stopped);
    assert_eq!(Event::Core(next(&mut ro).await), changed(1));
    for (who, key) in [("other", "other.z"), ("hello", "other.x")] {
        let (s, v) = c.call("POST", "/events", who, json!({ "shared": key })).await;
        assert_eq!((s, err(&v)), (400, "unknown_resource"), "{who} {key}: {v}");
    }
}
