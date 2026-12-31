//! Ребёнок nativewg и хуки родителя (B18): путь ведёт прошивка, у нас — состояние и снос.

use super::*;
use super::events::drained;
use super::parent::{PARENT, family};

const N: Backend = Backend::NativeWg;

fn told(events: &[BusEvent]) -> bool {
    events.contains(&BusEvent::Core(CoreEvent::TunnelChanged { id: id(A) }))
}

// Родителя выключили и включили: ребёнку — ни команды, состояние меняется, и о нём сказано. Мутация: `tunnel.changed`
// ребёнку не шлётся / хук `conf` разбирается как снос (лишний список) → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_fall_is_shown_without_commands() {
    let mut x = family(N).await;
    x.both_up(N).await;
    let mut tap = x.w.bus.tap();
    for (up, want) in [(false, State::Error(Reason::ParentDown)), (true, State::Starting)] {
        x.conf(N, PARENT, up).await;
        assert_eq!((x.state(A).await, x.reason(), x.sent()), (want, None, (0, 0)), "{up}");
        assert!(told(&drained(&mut tap)), "{up}");
        assert!(!x.f.requests().iter().any(|r| r.path.starts_with("/rci/show/interface")), "{up}: {:?}", x.f.requests());
    }
}

// Запись родителя снесли в веб-морде: ребёнок погашен. «Старт» самого ребёнка его не поднимает, а родителя —
// поднимает обоих, ребёнка — с привязкой к новой записи. Мутация: снос детям не шлётся → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_native_parent_destroyed_and_back() {
    let mut x = family(N).await;
    x.both_up(N).await;
    let (ndms, kernel) = names(N, PARENT);
    x.f.drop_iface(&ndms);
    x.hook(Hook { kind: HookKind::IfDestroyed, ..layer(&ndms, &kernel, "", "") }).await;
    x.sync().await;
    assert_eq!((x.ups(), x.reason(), x.rec_of(A).unwrap().enabled()), (vec![false], Some(Reason::ParentGone), true));
    assert!(x.rec_of(B).unwrap().link().is_none());
    x.conf(N, 3, false).await;
    x.turn(A, true).await;
    assert_eq!((x.ups(), x.reason()), (vec![false], Some(Reason::ParentGone)));
    x.reset();
    // Импорт даёт родителю другую запись.
    x.f.rule("\"import\"", Reply::Imported { created: "Wireguard7", intersects: "" });
    x.f.rule("\"name\":\"Wireguard7\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg7"}}}"#));
    std::fs::create_dir_all(x.w.sysfs.join("nwg7")).unwrap();
    x.t().set_enabled(&id(B), true).await.unwrap();
    until(|| x.posts().iter().any(|p| p.to_string().contains("\"import\""))).await;
    x.ndm(Hook { kind: HookKind::IfCreated, ..layer("Wireguard7", "nwg7", "", "") }).await;
    x.sync().await;
    x.sync().await;
    assert_eq!(x.reason(), None, "{:?}", x.posts());
    let raised = |p: &Value| [r#""connect":{"via":"Wireguard7"}"#, "Wireguard3", r#""up":true"#].iter().all(|w| p.to_string().contains(w));
    assert!(x.posts().iter().any(raised), "{:?}", x.posts());
}

// Хук о сносе родителя потерян, а выключенного ребёнка включили в веб-морде: `down` один и сразу. Мутация: спрашивать о
// родителе только у включённого → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_web_raise_finds_lost_parent() {
    let mut x = family(N).await;
    x.both_up(N).await;
    x.turn(A, false).await;
    x.conf(N, 3, false).await;
    x.f.drop_iface(&names(N, PARENT).0);
    x.reset();
    x.conf(N, 3, true).await;
    x.sync().await;
    x.sync().await;
    assert_eq!((x.ups(), x.reason(), x.rec_of(A).unwrap().enabled()), (vec![false], Some(Reason::ParentGone), true));
}
