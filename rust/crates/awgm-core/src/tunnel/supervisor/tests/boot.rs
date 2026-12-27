//! Старт ядра и остановка (B22, B23).

use super::*;

// --- Старт ядра (B22, B23) ---

// Мутация: `Boot` всем сразу / срок не перезапускается по переходу WAN → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b22_boot_waits_5s_stable_gateway() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    x.go();
    tokio::time::sleep(Duration::from_millis(4900)).await;
    x.sync().await;
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    tokio::time::sleep(Duration::from_millis(200)).await;
    x.sync().await;
    assert_eq!(x.ups(), [true]);

    // WAN упал на 3-й секунде, поднялся на 10-й → старт на 15-й.
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    let t0 = tokio::time::Instant::now();
    x.go();
    tokio::time::sleep_until(t0 + Duration::from_secs(3)).await;
    x.wan(false).await;
    x.sync().await;
    tokio::time::sleep_until(t0 + Duration::from_secs(10)).await;
    x.sync().await;
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    x.wan(true).await;
    x.sync().await;
    tokio::time::sleep_until(t0 + Duration::from_millis(14900)).await;
    x.sync().await;
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    tokio::time::sleep_until(t0 + Duration::from_millis(15100)).await;
    x.sync().await;
    assert_eq!(x.ups(), [true]);
}

#[tokio::test(start_paused = true)]
async fn tunnels_b22_no_wan_defers_until_wan_up() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    x.f.set_iface("PPPoE0", json!({"summary": {"layer": {"ipv4": "pending"}}}));
    x.go();
    x.sync().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    x.sync().await;
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert_eq!(x.state(A).await, State::Error(Reason::WanDown));
    x.wan(true).await;
    x.sync().await;
    assert_eq!(x.ups(), [true]);
}

// Мутация: несчитанный список — как прочитанный (старт без карты) → запросы за час и
// причина у задачи, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b22_ndms_silent_at_boot_then_first_hook_starts() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    x.f.rule("", Reply::FailList);
    x.go();
    x.sync().await;
    assert_eq!(x.state(A).await, State::Error(Reason::NdmsSilent));
    x.reset();
    tokio::time::sleep(Duration::from_secs(3600)).await;
    x.sync().await;
    assert!(x.f.requests().is_empty(), "{:?}", x.f.requests());
    x.f.clear_rules();
    let t0 = tokio::time::Instant::now();
    x.hook(layer("Bridge0", "br0", "link", "running")).await;
    x.sync().await;
    assert!(x.f.gets("/rci/show/interface") >= 1);
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    tokio::time::sleep_until(t0 + GATEWAY_STABLE + Duration::from_millis(100)).await;
    x.sync().await;
    assert_eq!(x.ups(), [true]);
}

// B18 установщика. Поднятый к старту WAN — не подъём. Мутации: первую модель не строить молча →
// 1; счёт любых переходов → больше — красный.
#[tokio::test(start_paused = true)]
async fn wan_ups_counts_only_up() {
    let mut x = sx().await;
    x.go();
    let ups = x.t().wan_ups();
    let count = || *ups.borrow();
    x.sync().await;
    assert_eq!(count(), 0);
    x.wan(false).await;
    x.sync().await;
    assert_eq!(count(), 0);
    for _ in 0..2 {
        x.wan(true).await;
        x.sync().await;
        assert_eq!(count(), 1);
    }
    let addr = Hook { kind: HookKind::IfIpChanged, address: "203.0.113.77".into(), ..layer("PPPoE0", "ppp0", "", "") };
    x.f.set_iface("PPPoE0", json!({"address": "203.0.113.77"}));
    x.hook(addr).await;
    x.sync().await;
    assert_eq!(count(), 1);
    for up in [false, true] {
        x.wan(up).await;
        x.sync().await;
    }
    assert_eq!(count(), 2);
}

// Выходы в интернет — `ip global`, лежащие тоже; смена видна, лишних пробуждений нет. Мутации: слать на
// каждом хуке; слать только по `Up`; лежащий не в `all`; без `global` → красный.
#[tokio::test(start_paused = true)]
async fn wan_watch_follows_model() {
    let mut x = sx().await;
    x.go();
    let mut wan = x.t().wans();
    x.sync().await;
    let ppp = |now: Option<&str>| Wans { now: now.map(str::to_owned), all: ["PPPoE0".to_owned()].into() };
    assert_eq!(*wan.borrow_and_update(), ppp(Some("PPPoE0")));
    x.wan(true).await;
    x.sync().await;
    assert!(!wan.has_changed().unwrap());
    x.wan(false).await;
    x.sync().await;
    assert!(wan.has_changed().unwrap());
    assert_eq!(*wan.borrow_and_update(), ppp(None));
}

// Список к старту не прочитан или устарел, а WAN поднимается, пока супервизор его ждёт: это
// подъём — попытка старта прошла без сети. То же, когда список прочитан лишь по первому хуку.
// Мутации: переходы первого списка не считать → 0; молча строить модель и по хуку → 0 у
// третьего случая — красный.
#[tokio::test(start_paused = true)]
async fn wan_ups_counts_rise_during_first_list() {
    for listed in [false, true] {
        let mut x = sx_of(listed).await;
        x.f.clear_rules();
        x.f.set_iface("PPPoE0", json!({"summary": {"layer": {"ipv4": "pending"}}}));
        x.w.ndms.ifaces().apply(layer("PPPoE0", "ppp0", "ipv4", "pending"));
        x.w.ndms.ifaces().mark_dirty();
        x.f.list_delay(Duration::from_secs(20));
        x.f.clear();
        x.go();
        let ups = x.t().wan_ups();
        until(|| x.f.gets("/rci/show/interface") == 1).await;
        assert_eq!(*ups.borrow(), 0);
        x.hook(layer("PPPoE0", "ppp0", "ipv4", "running")).await;
        x.sync().await;
        assert_eq!((*ups.borrow(), x.f.gets("/rci/show/interface")), (1, 1), "listed: {listed}");
    }
    // Список старта не прочитан вовсе; карта знает WAN лежащим, хук поднимает его и даёт список.
    let mut x = sx().await;
    x.w.ndms.ifaces().apply(layer("PPPoE0", "ppp0", "ipv4", "pending"));
    x.w.ndms.ifaces().mark_dirty();
    x.f.rule("", Reply::FailList);
    x.go();
    x.sync().await;
    let ups = x.t().wan_ups();
    x.f.clear_rules();
    x.hook(layer("PPPoE0", "ppp0", "ipv4", "running")).await;
    x.sync().await;
    assert_eq!(*ups.borrow(), 1);
    // Карта пуста: WAN узнан только из списка по хуку.
    let mut x = sx_of(false).await;
    x.go();
    x.sync().await;
    let ups = x.t().wan_ups();
    assert_eq!(*ups.borrow(), 0);
    x.f.clear_rules();
    x.hook(layer("Bridge0", "br0", "link", "running")).await;
    x.sync().await;
    assert_eq!(*ups.borrow(), 1);
}

#[tokio::test(start_paused = true)]
async fn tunnels_r19_running_tunnel_not_error_once_ndms_answers() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.f.rule("", Reply::FailList);
    x.go();
    x.sync().await;
    x.f.clear_rules();
    assert!(matches!(x.state(A).await, State::Starting | State::Running), "{:?}", x.state(A).await);
    assert_eq!(x.posts(), Vec::<Value>::new());
}

// Мутация: поднятым `Boot` — тоже после срока / холодный старт → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b23_boot_adopts_running_without_restart() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
    x.add(B, Backend::NativeWg, 2, "running", None, |_| {}).await;
    // Адрес пира в ядре — тот же, что в записи: перерезолв `Boot` команд не шлёт.
    let ep = Some("192.0.2.1:51820".parse().unwrap());
    x.wg.set("nwg2", vec![PeerStat { public_key: [0; 32], endpoint: ep, last_handshake: None, rx: 0, tx: 0, allowed_ips: vec![("0.0.0.0".parse().unwrap(), 0)] }]);
    x.go();
    x.sync().await;
    let lines = x.lines();
    assert!(has(&lines, &format!("{AWG} syncconf")), "{lines:?}");
    assert!(!has(&lines, "link del") && !has(&lines, "link add"), "{lines:?}");
    tokio::time::sleep(Duration::from_secs(60)).await;
    x.sync().await;
    assert_eq!(x.posts(), Vec::<Value>::new());
    assert_eq!(x.lines().iter().filter(|l| l.contains("syncconf")).count(), 1);
}

// Мутация: остановка шлёт задачам `Disable`/`Suspend` → команды, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b23_shutdown_touches_nothing() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |_| {}).await;
    x.add(B, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.dev("nwg2", "tun");
    x.go();
    x.sync().await;
    x.reset();
    let t = x.t.take().unwrap();
    let other = t.clone();
    t.shutdown().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
    assert!(x.w.sysfs.join("opkgtun3").exists() && x.w.sysfs.join("nwg2").exists());
    assert!(x.w.kmod.loaded());
    assert!(matches!(other.set_enabled(&id(A), false).await, Err(TunnelError::Closed)));
    assert!(x.rec_of(A).unwrap().enabled());
}

// Ревью T16 I2: шаг, повисший на NDMS, не держит остановку дольше границы — сохранение
// после неё идёт, и после сохранения в NDMS не уходит ничего: повисший `up` по сроку RCI
// (30 с) дал бы стоп (`down`, частичный старт), а задача снята на 15 с.
// Мутации: ожидание без границы → внешний срок; без снятия задачи → запрос после
// сохранения. Красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b23_shutdown_bounded_with_hung_step_then_save_flushed() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    x.f.rule("\"up\":true", Reply::Delay(Duration::from_secs(3600), Box::new(Reply::Ok)));
    x.go();
    tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
    x.sync().await;
    x.t().set_enabled(&id(A), true).await.unwrap();
    until(|| x.ups() == [true]).await;
    crate::log::take_lines();
    let t = x.t.take().unwrap();
    let at = Instant::now();
    tokio::time::timeout(TUNNELS_STOP_BOUND * 2, t.shutdown()).await.expect("остановка ждёт повисший шаг");
    let base = x.f.requests().len();
    assert_eq!(at.elapsed(), TUNNELS_STOP_BOUND);
    let w = logged("W ", "не закончились");
    assert!(w.len() == 1 && w[0].contains(A), "{w:?}");
    // Сохранение после остановки туннелей проходит (очередь RCI освобождает срок запроса).
    let saver = x.w.ndms.saver();
    saver.request();
    tokio::time::timeout(Duration::from_secs(600), saver.flush()).await.expect("сохранение не дождалось").unwrap();
    tokio::time::sleep(Duration::from_secs(600)).await;
    let reqs = x.f.requests();
    let save = json!({"system":{"configuration":{"save":{}}}});
    // Первое сохранение после остановки туннелей — то, что делает `flush` остановки ядра.
    let at = base + reqs[base..].iter().position(|r| r.body == save).unwrap_or_else(|| panic!("сохранения нет: {reqs:?}"));
    // Снятый шаг заказал сохранение (его запись могла примениться) — второе сохранение
    // допустимо; команд и чтений — нет.
    let after: Vec<_> =
        reqs[at + 1..].iter().filter(|r| r.body != save).map(|r| (r.method.clone(), r.path.clone(), r.body.clone())).collect();
    assert!(after.is_empty(), "после сохранения: {after:?}");
}

// Тело вызова API (`detached`), ждущее NDMS, снимается той же границей: перезагрузка
// модуля ждёт список (20 с > 15 с) и после него запустила бы `rmmod`.
// Мутация: без снятия тел → `rmmod` после остановки, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b23_shutdown_aborts_hung_api_body() {
    let mut x = sx().await;
    x.go();
    x.sync().await;
    x.reset();
    x.f.list_delay(Duration::from_secs(20));
    x.w.ndms.ifaces().mark_dirty();
    let t = x.t().clone();
    let reload = tokio::spawn(async move { t.kmod_reload().await });
    until(|| x.f.gets("/rci/show/interface") > 0).await;
    crate::log::take_lines();
    x.t.take().unwrap().shutdown().await;
    assert!(logged("W ", "вызов API").len() == 1);
    assert!(matches!(reload.await.unwrap(), Err(TunnelError::Closed)));
    tokio::time::sleep(Duration::from_secs(600)).await;
    assert_eq!(x.lines(), Vec::<String>::new());
}

#[tokio::test(start_paused = true)]
async fn tunnels_b1_record_with_foreign_description_after_crash_untouched() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "disabled", None, |_| {}).await;
    x.iface("OpkgTun3", "Home VPN", "disabled");
    x.go();
    tokio::time::sleep(GATEWAY_STABLE + Duration::from_secs(1)).await;
    x.sync().await;
    assert!(matches!(x.state(A).await, State::Error(Reason::Foreign(_))), "{:?}", x.state(A).await);
    assert_eq!(x.posts(), Vec::<Value>::new());
}

// Ревью M1: приём закрыт — стоящий в очереди `Enable` не разбирается. Мутация: без
// проверки `is_closed` в задаче → `up:true`, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_m1_shutdown_drops_queued_events() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "disabled", None, |_| {}).await;
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    x.go();
    x.sync().await;
    x.reset();
    // Событие в очереди задачи без уступки до `shutdown`: `set_enabled` теперь ждёт свою
    // задачу (`detached`), за это время задача успела бы его разобрать.
    x.owned(A, |d, id| record::set_enabled(d, id, true)).await;
    x.t().x.send(&id(A), Event::Enable).unwrap();
    x.t.take().unwrap().shutdown().await;
    tokio::time::sleep(Duration::from_secs(60)).await;
    assert_eq!(x.sent(), (0, 0), "{:?}", x.posts());
    assert!(x.rec_of(A).unwrap().enabled());
}

// Ревью M5: выключенным `Boot` — сразу, без срока шлюза. Мутация: выключенные ждут срок
// → W нет на нулевой секунде, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_m5_disabled_boot_immediately() {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("tun"), |_| {}).await;
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    crate::log::take_lines();
    x.go();
    x.sync().await;
    assert_eq!(logged("W ", "поднят не нами").len(), 1);
    assert_eq!(x.sent(), (0, 0));
}
