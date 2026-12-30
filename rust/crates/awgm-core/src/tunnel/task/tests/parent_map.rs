//! Подъём родителя (B18) — только по карте: `ParentUp` раньше хука, позднее второго падения и при молчащем NDMS.

use super::*;
use super::parent_order::{child, path_once_edit_waits, waits_dns};
use super::refusals::{child_with, via};
use super::stale::peer_edit;

/// Карта одним разом: `None` — NDMS списка не отдаёт.
fn map_is(x: &Fx, conf: Option<&str>) {
    x.f.clear_rules();
    match conf {
        Some(c) => x.parent_conf_is(c),
        None => {
            x.f.rule("", Reply::FailList);
            x.w.ndms.ifaces().mark_dirty();
        }
    }
}

// Задача родителя сообщила о подъёме, а карта его не видит: хук ещё в пути либо родитель упал снова. Роутеру —
// ничего, падение помнится, и путь ставит настоящий подъём, один раз, чем бы о нём ни сообщили первым.
// Мутация: `ParentUp` принят без карты / падение забыто → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_parent_up_waits_for_map() {
    for hook_first in [true, false] {
        let mut x = child(Be::K, |_| {}).await;
        map_is(&x, Some("disabled"));
        x.on(parent_hook(false)).await;
        x.count_from_here();
        x.on(parent_up()).await;
        assert_eq!((x.sent(), x.reason()), ((0, 0), Some(Reason::ParentDown)));
        map_is(&x, Some("running"));
        let (a, b) = if hook_first { (parent_hook(true), parent_up()) } else { (parent_up(), parent_hook(true)) };
        x.on(a).await;
        x.on(b).await;
        assert_eq!((x.paths(4), x.reason()), (1, None), "{hook_first}: {:?}", x.lines());
    }
}

/// Родитель упал и поднялся, а списка NDMS в этот миг не отдал — причина в нём; теперь отдаёт.
async fn risen_unheard(x: &mut Fx) {
    x.on(parent_hook(false)).await;
    x.count_from_here();
    map_is(x, None);
    x.on(parent_hook(true)).await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}: {:?}", x.be, x.reason());
    map_is(x, Some("running"));
}

/// Своя причина ребёнка, под которой родитель упал.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Under {
    Nothing,
    /// Правка сервера ждёт DNS.
    Dns,
    /// Правка ждёт другого, лежащего родителя.
    Next,
    /// Правка ждёт WAN, которого нет.
    Wan,
    /// То же, но сменили один WAN: ждущей правки, чью причину вернуть, нет.
    WanOnly,
}

// Родитель поднялся, а NDMS в этот миг список не отдал: причина — NDMS, и первый же хук роутера ставит путь,
// один раз. Правка, если ждёт, ждёт и дальше, со своей причиной. Мутация: молча выйти / падение забыто /
// отказ правки потерян / повтор мимо родителя / у ушедшего от него — «родитель не поднят» → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_silent_list_at_parent_rise_repeats_path() {
    for under in [Under::Nothing, Under::Dns, Under::Next, Under::Wan, Under::WanOnly] {
        let case = format!("{under:?}");
        let mut x = match under {
            Under::Dns => waits_dns(Be::K).await.0,
            _ => child(Be::K, |_| {}).await,
        };
        if under == Under::Next {
            x.edit(via(&x.other("disabled").await)).await;
        }
        if matches!(under, Under::Wan | Under::WanOnly) {
            x.no_wan();
            let rest = if under == Under::Wan { x.new_mtu() } else { record::TunnelEdit::default() };
            x.edit(record::TunnelEdit { wan: Some(WanRef::Auto), ..rest }).await;
            assert_eq!(x.reason(), Some(Reason::WanDown));
        }
        tokio::time::sleep(OWN_WINDOW * 2).await;
        risen_unheard(&mut x).await;
        x.on(Event::World).await;
        x.on(Event::World).await;
        x.on(parent_hook(true)).await;
        assert_eq!(x.paths(4), 1, "{case}: {:?} {:?}", x.posts(), x.lines());
        // Правка одного WAN — не перезапуск.
        let waits = matches!(under, Under::Dns | Under::Wan);
        assert_eq!(x.t().restart_pending(), waits, "{case}");
        match under {
            Under::Nothing => assert_eq!(x.reason(), None, "{case}"),
            Under::Dns => assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{case}: {:?}", x.reason()),
            Under::Next => assert_eq!(x.reason(), Some(Reason::ParentDown), "{case}"),
            Under::Wan | Under::WanOnly => assert_eq!(x.reason(), Some(Reason::WanDown), "{case}"),
        }
    }
}

// Правка одного WAN ждала его, NDMS промолчал на подъёмах и прежнего родителя, и WAN: туннель переходит на WAN по
// первым же хукам. Мутация: «родитель не поднят» и тогда → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r131_left_parent_rise_does_not_hold_back_from_wan() {
    let mut x = child(Be::K, |_| {}).await;
    x.no_wan();
    x.edit(record::TunnelEdit { wan: Some(WanRef::Auto), ..Default::default() }).await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    risen_unheard(&mut x).await;
    x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("ppp0".into()));
    map_is(&x, None);
    x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
    map_is(&x, Some("running"));
    x.on(Event::World).await;
    x.on(Event::World).await;
    assert_eq!(x.reason(), None, "{:?}", x.lines());
    assert!(has(&x.lines(), "route replace 192.0.2.1/32 via 10.1.1.1 dev ppp0"), "{:?}", x.lines());
}

// Ребёнок ушёл от упавшего родителя и вернулся, когда тот уже поднят: падение забыто вместе с уходом, подъём
// без нового падения путь не переставляет. Мутация: `fallen` при уходе не чистить → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_fall_of_left_parent_is_forgotten() {
    let mut x = child(Be::K, |_| {}).await;
    x.on(parent_hook(false)).await;
    x.edit(record::TunnelEdit { wan: Some(WanRef::Auto), ..Default::default() }).await;
    x.edit(via(&PARENT.parse().unwrap())).await;
    assert_eq!(x.reason(), None);
    x.count_from_here();
    x.on(parent_up()).await;
    x.on(parent_hook(true)).await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.lines());
}

// Имя устройства родителя значится и у другой записи: в маршруте — тот, через кого шли. Мутация: родитель
// ищется по имени устройства → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_route_remembers_parent_not_device_owner() {
    let x = child(Be::K, |_| {}).await;
    x.owned(|d, _| {
        let twin: TunnelId = "t-aaaaab".parse().unwrap();
        record::create(d, twin.clone(), sample("twin"), None, 1)?;
        record::set_link(d, &twin, Some(Link::from_system(Backend::Kernel, "OpkgTun4".into(), "opkgtun4".into())))
    })
    .await;
    x.parent_restarted().await;
    assert_eq!(x.paths(4), 1, "{:?}", x.lines());
    assert_eq!(x.t().endpoint_route().unwrap().parent, Some(PARENT.parse().unwrap()));
}

// kernel не поднят: путь в родителя не встал. Причина видна, а следующий подъём родителя старт повторяет.
// Мутация: `ParentUp` — не повод причине `Kernel` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_kernel_start_without_path_retried_on_parent_up() {
    const REPLACE: &str = "route replace 192.0.2.1/32 dev";
    let x = child_with(&PARENT.parse().unwrap(), "running", "disabled", None).await;
    x.rec.rule(REPLACE, Run::FailWith("RTNETLINK answers: Network is down"));
    x.on(Event::Enable).await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    assert_eq!(x.ups(), Vec::<bool>::new());
    x.rec.unrule(REPLACE);
    // Перезапуск родителя, чьего `disabled` ребёнок не застал: карта ещё без него.
    map_is(&x, Some("disabled"));
    x.on(parent_up()).await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    map_is(&x, Some("running"));
    x.on(parent_hook(true)).await;
    assert_eq!((x.reason(), x.ups()), (None, vec![true]), "{:?}", x.lines());
}

// Поднялись оба, прежний и новый, а список молчал: первый же хук применяет правку, и путь через прежнего уже не
// ставится. Мутация: второго разбирать по записи до правки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_silent_list_at_both_rises_leaves_new_path() {
    let mut x = child(Be::K, |_| {}).await;
    // Идёт раньше прежнего: `t-aaaaac` < `t-bbbbbb`.
    let next: TunnelId = "t-aaaaac".parse().unwrap();
    x.iface("OpkgTun5", "next [awgm:t-aaaaac]", "disabled");
    x.dev("opkgtun5", "amneziawg");
    x.w.ndms.ifaces().mark_dirty();
    let n = next.clone();
    x.owned(move |d, _| {
        let l = Link::from_system(Backend::Kernel, "OpkgTun5".into(), "opkgtun5".into());
        enrol(d, &n, sample("next"), Some(l))
    })
    .await;
    x.edit(via(&next)).await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.on(parent_hook(false)).await;
    map_is(&x, None);
    x.on(parent_hook(true)).await;
    x.on(Event::Parent(next, true)).await;
    x.iface("OpkgTun5", "next [awgm:t-aaaaac]", "running");
    x.count_from_here();
    map_is(&x, Some("running"));
    x.on(Event::World).await;
    assert_eq!((x.reason(), x.paths(5), x.paths(4)), (None, 1, 0), "{:?}", x.lines());
}

// Карта родителя видит, а замолчал NDMS уже внутри шага: на свежем списке, пока хук о подъёме самого ребёнка ещё в
// пути. Причина чужая. Подъём не забыт и тогда. Мутация: падение забыто с началом шага / отказ списка внутри шага —
// молча выйти → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_silent_step_at_parent_rise_repeats_path() {
    let mut x = child_with(&PARENT.parse().unwrap(), "running", "disabled", None).await;
    x.swap_dns().set(Err("нет ответа"));
    x.go();
    x.on(Event::Enable).await;
    assert_eq!((x.reason(), x.ups().last()), (None, Some(&true)));
    x.conf("running");
    x.edit(peer_edit(&x.t(), |p| p.endpoint = "other.example:443".into())).await;
    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    // Карту правка могла обновить свежим списком.
    x.conf("disabled");
    x.w.ndms.ifaces().mark_dirty();
    x.w.ndms.ifaces().snapshot(Duration::MAX).await.unwrap();
    x.on(parent_hook(false)).await;
    x.count_from_here();
    x.f.rule("", Reply::FailList);
    x.on(parent_hook(true)).await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.conf("running");
    map_is(&x, Some("running"));
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.on(Event::World).await;
    path_once_edit_waits(&x);
}

// Список не отдан, а к следующей команде NDMS ожил: попытка на хук — одна, иначе обычный шаг вернул бы причину
// правки, а путь забылся. Мутация: после неудачного повтора — ещё и обычный шаг → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_silent_retry_is_one_per_hook() {
    let (mut x, _) = waits_dns(Be::K).await;
    risen_unheard(&mut x).await;
    x.f.get_rule("/rci/show/interface", Reply::Delay(Duration::from_secs(5), Box::new(Reply::Http { status: 500, detail: "" })));
    x.ev(Event::World);
    tokio::time::sleep(Duration::from_secs(2)).await;
    x.f.clear_rules();
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.on(Event::World).await;
    assert_eq!(x.paths(4), 1, "{:?}", x.posts());
    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
}

// Пока NDMS молчит, туннель переименовали: повтор подъёма правку не съедает. Мутация: после неудачного повтора
// событие дальше не идёт → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_silent_list_keeps_edit() {
    let mut x = child(Be::K, |_| {}).await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.on(parent_hook(false)).await;
    map_is(&x, None);
    x.on(parent_hook(true)).await;
    x.edit(x.rename()).await;
    x.count_from_here();
    map_is(&x, Some("running"));
    x.on(Event::World).await;
    x.on(Event::World).await;
    assert!(x.posts().iter().any(|p| p.to_string().contains("renamed")), "{:?}", x.posts());
    assert_eq!((x.reason(), x.t().stale()), (None, false));
}
