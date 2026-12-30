//! Выключенный через родителя (B18): включить его могут и в веб-морде, без нашего старта, — путь у него должен
//! стоять заранее (nativewg) или не стоять прежний (kernel).

use super::*;
use super::refusals::via;

fn parent() -> TunnelId {
    PARENT.parse().unwrap()
}

/// Выключенный nativewg на WAN; родитель есть, поднят, задача разобрала старт ядра.
async fn off() -> Fx {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.add_parent(&parent(), "running").await;
    x.intent(false).await;
    x.go();
    x.on(Event::Boot).await;
    x.f.clear();
    x
}

fn binds(x: &Fx, n: u8) -> usize {
    x.posts().iter().filter(|p| p.to_string().contains(&format!(r#""connect":{{"via":"Wireguard{n}"}}"#))).count()
}

// Правку пути NDMS не принял — молчал список, оборвалась сама команда: правка ждёт, первый же хук ставит
// привязку, следующий — ничего. Мутация: у выключенного не повторять → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_off_native_edit_repeated_after_silence() {
    for reply in [Reply::FailList, Reply::Transport] {
        let x = off().await;
        x.f.rule("", reply.clone());
        x.edit(via(&parent())).await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{reply:?}: {:?}", x.reason());
        assert!(x.t().on_router().is_some(), "{reply:?}");
        x.f.clear_rules();
        x.f.clear();
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.on(Event::World).await;
        // Обрыв команды — ещё и полное применение, привязка есть и в нём.
        assert!(binds(&x, 4) > 0 && x.ups().is_empty(), "{reply:?}: {:?}", x.posts());
        assert_eq!((x.reason(), x.t().on_router().is_some(), x.t().stale()), (None, false, false), "{reply:?}");
        x.f.clear();
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.on(Event::World).await;
        assert_eq!(x.posts(), Vec::<Value>::new(), "{reply:?}");
    }
}

// Правка поднятого ждёт, а туннель выключили: «Стоп» её не ждёт. Погашен — ставится по своему поводу, хотя хук о
// `down` ещё в пути. Мутация: ждущая правка раньше «Стоп» / смотреть отставшую карту → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b13_stop_beats_waiting_edit() {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    let dns = x.swap_dns();
    dns.set(Ok("192.0.2.9"));
    x.adopted().await;
    x.f.rule("192.0.2.9", Reply::Status("nope"));
    x.edit(x.new_server()).await;
    assert!(matches!(x.reason(), Some(Reason::Rejected(_))) && x.t().restart_pending(), "{:?}", x.reason());
    x.f.clear();
    x.intent(false).await;
    x.on(Event::Disable).await;
    assert!(x.posts()[0].to_string().contains("\"up\":false"), "{:?}", x.posts());

    let mut x = fx(Be::N, "running", None, |_| {}).await;
    let dns = x.swap_dns();
    dns.set(Err("нет ответа"));
    x.adopted().await;
    x.edit(x.new_server()).await;
    x.intent(false).await;
    x.on(Event::Disable).await;
    dns.set(Ok("192.0.2.9"));
    x.on(Event::Wan(WanChange::Up("PPPoE0".into()))).await;
    assert_eq!((x.ups(), x.reason(), x.t().on_router().is_some()), (vec![false], None, false));
    assert!(x.batch_text().contains("192.0.2.9:443"), "{}", x.batch_text());
}

// Полное применение (`stale`) лежащей записи ставит и привязку; у поднятой путь — за стартом. Мутация: без
// `connect` / слать его и поднятой → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_reapply_binds_lying_record() {
    for conf in ["disabled", "running"] {
        let mut x = fx(Be::N, conf, None, |_| {}).await;
        x.under(&parent(), "running").await;
        x.owned(|d, id| record::set_stale(d, id, true)).await;
        let lies = conf == "disabled";
        x.intent(!lies).await;
        x.go();
        x.on(Event::Boot).await;
        // Батч настроек — тот, что несёт ключ интерфейса.
        let posts = x.posts();
        let settings: Vec<_> = posts.iter().filter(|p| p.to_string().contains("private-key")).collect();
        assert_eq!((settings.len(), settings[0].to_string().contains("connect"), x.t().stale()), (1, lies, false), "{conf}: {posts:?}");
    }
}

// kernel выключили в веб-морде: устройство живо, строка — в прежний путь. Сменили путь — всё наше снимается,
// иначе включение там же пошло бы по прежнему. Правка имени ничего не гасит. Мутация: у выключенного путь не
// снимать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_off_kernel_forgets_old_path() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.add_parent(&parent(), "running").await;
    x.adopted().await;
    x.hooks(x.conf_hook("disabled"), true).await;
    tokio::time::sleep(CONF_SETTLE * 2).await;
    x.sync().await;
    assert!(!x.t().enabled() && x.t().endpoint_route().is_some());
    x.edit(x.rename()).await;
    assert!(x.t().endpoint_route().is_some() && !has(&x.lines(), "link del"), "{:?}", x.lines());
    x.edit(via(&parent())).await;
    assert_eq!((x.t().endpoint_route(), x.ups(), x.reason()), (None, vec![], None));
    assert!(has(&x.lines(), "link del dev opkgtun3") && has(&x.lines(), "route del 192.0.2.1/32"), "{:?}", x.lines());
}
