//! Выключенный через родителя (B18): включить его могут и в веб-морде, без нашего старта, — путь у него должен
//! стоять заранее (nativewg) или не стоять прежний (kernel).

use super::*;
use super::refusals::via;
use super::stale::peer_edit;

fn parent() -> TunnelId {
    PARENT.parse().unwrap()
}

/// Одна привязка лежащей записи — через запись `n`.
fn bind(n: u8) -> Value {
    json!([{"interface": {"Wireguard2": {"wireguard": {"peer": [{"key": KEY, "connect": {"via": format!("Wireguard{n}")}}]}}}}])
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

/// То же, но уже через родителя.
async fn off_via() -> Fx {
    let mut x = fx(Be::N, "disabled", None, |_| {}).await;
    x.under(&parent(), "running").await;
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

// Правка поднятого ждёт родителя, а туннель выключили: «Стоп» её не ждёт, а у лежащей записи привязка — уже
// новая. Мутация: ждущая правка раньше «Стоп» / после него не ставится → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_stop_beats_waiting_edit_then_binds() {
    for cut in [false, true] {
        stop_then_bind(cut).await;
    }
}

async fn stop_then_bind(cut: bool) {
    let mut x = fx(Be::N, "running", None, |_| {}).await;
    x.add_parent(&parent(), "disabled").await;
    x.adopted().await;
    x.edit(via(&parent())).await;
    assert_eq!((x.reason(), x.posts()), (Some(Reason::ParentDown), vec![]));
    x.intent(false).await;
    if !cut {
        x.on(Event::Disable).await;
        assert_eq!((x.ups(), binds(&x, 4), x.reason()), (vec![false], 1, None), "{:?}", x.posts());
        return;
    }
    // Остановка с первого раза не прошла: повторяется она, а не правка.
    x.f.rule("\"up\":false", Reply::Transport);
    x.on(Event::Disable).await;
    assert_eq!((x.ups(), binds(&x, 4)), (vec![false], 0), "{:?}", x.posts());
    x.f.clear_rules();
    x.on(Event::World).await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.on(Event::World).await;
    assert_eq!((x.ups(), binds(&x, 4)), (vec![false, false], 1), "{:?}", x.posts());
    assert_eq!((x.reason(), x.t().on_router().is_some()), (None, false));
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

// Родителя снесли и завели под другим номером: лежащий ребёнок привязан к прежнему. Подъём родителя — одна
// привязка, повтор хука — ничего; без падения — тоже ничего. Мутация: выключенного не трогать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_off_native_follows_recreated_parent() {
    let x = off_via().await;
    x.on(parent_hook(true)).await;
    assert_eq!(x.posts(), Vec::<Value>::new());
    x.on(parent_hook(false)).await;
    x.parent_link(Some(7)).await;
    x.iface("Wireguard7", "par [awgm:t-bbbbbb]", "running");
    x.w.ndms.ifaces().mark_dirty();
    for ev in [parent_hook(true), parent_up()] {
        x.on(ev).await;
    }
    assert_eq!((x.posts(), x.reason()), (vec![bind(7)], None));
}

// То же, а NDMS молчит — на списке или на самой команде: привязку ставит первый же хук. Мутация: отказ
// выключенному забыт → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_off_native_follows_parent_after_silence() {
    for reply in [Reply::FailList, Reply::Transport] {
        let x = off_via().await;
        x.on(parent_hook(false)).await;
        x.parent_link(Some(7)).await;
        x.iface("Wireguard7", "par [awgm:t-bbbbbb]", "running");
        x.w.ndms.ifaces().mark_dirty();
        x.f.rule("", reply.clone());
        x.on(parent_hook(true)).await;
        assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{reply:?}: {:?}", x.reason());
        x.f.clear_rules();
        x.f.clear();
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.on(Event::World).await;
        assert_eq!((binds(&x, 7), x.ups(), x.reason()), (1, vec![], None), "{reply:?}: {:?}", x.posts());
    }
}

// Правка сервера выключенного ждёт DNS, а родителя пересоздали: привязка — тому пиру, который в записи есть, —
// команда новому завела бы второго. Мутация: ключ — из правки → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_off_native_rebinds_peer_it_has() {
    let mut x = off_via().await;
    x.dns(&[]);
    x.rebooted().await;
    let e = peer_edit(&x.t(), |p| (p.endpoint, p.public_key) = ("other.example:443".into(), awgm_proto::keys::base64(&[7; 32])));
    x.edit(e).await;
    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    x.on(parent_hook(false)).await;
    x.parent_link(Some(7)).await;
    x.iface("Wireguard7", "par [awgm:t-bbbbbb]", "running");
    x.w.ndms.ifaces().mark_dirty();
    x.f.clear();
    x.on(parent_hook(true)).await;
    assert_eq!(x.posts(), [bind(7)]);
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
