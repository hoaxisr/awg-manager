//! Правка, ждущая DNS.

use super::*;
use super::refusals::child_with;
use super::stale::peer_edit;
use super::reroute::live;
use super::reroute::SwapDns;

impl Fx {
    /// Адрес сервера в последнем конфиге `awg setconf`.
    pub(super) fn setconf_endpoint(&self) -> String {
        let calls = self.rec.calls();
        let (_, _, conf) = calls.iter().rfind(|(_, args, _)| args[0] == "setconf").expect("setconf");
        let conf = String::from_utf8(conf.clone().unwrap()).unwrap();
        conf.lines().find_map(|l| l.strip_prefix("Endpoint = ")).unwrap().to_owned()
    }

    /// Поднятый kernel на `HOST`, разрешённом в 192.0.2.5; DNS после — молчит.
    async fn kernel_dns_lost() -> (Fx, Arc<SwapDns>) {
        let mut x = fx(Be::K, "running", Some("amneziawg"), |c| c.peer.endpoint = format!("{HOST}:51820")).await;
        let dns = x.swap_dns();
        dns.set(Ok("192.0.2.5"));
        x.adopted().await;
        x.wg.set("opkgtun3", vec![live("192.0.2.5:51820", true)]);
        dns.set(Err("нет ответа"));
        (x, dns)
    }

    /// Ядро перезапущено: новая задача, память пуста.
    pub(super) async fn rebooted(&mut self) {
        self.go();
        self.ev(Event::Boot);
        self.sync().await;
    }

    pub(super) fn new_server(&self) -> record::TunnelEdit {
        let key = awgm_proto::keys::base64(&[7; 32]);
        let mut e = peer_edit(&self.t(), |p| (p.endpoint, p.public_key) = ("other.example:443".into(), key));
        e.interface = self.new_mtu().interface;
        e
    }
}

// Р14, R065: правка MTU или порта сервера у поднятого kernel при молчащем DNS. Имя прежнее —
// холодный старт на адресе, на котором туннель работает: из памяти, после рестарта ядра — из
// устройства. DNS отвечает — на новом. Мутация: отказ DNS → правка не применена / адрес
// прежний и при ответе DNS / порт прежний / без адреса из устройства → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_kernel_edit_with_silent_dns_keeps_address() {
    for (case, want) in [("MTU", "192.0.2.5:51820"), ("рестарт", "192.0.2.5:51820"), ("порт", "192.0.2.5:443"), ("DNS", "192.0.2.6:51820")] {
        let (mut x, dns) = Fx::kernel_dns_lost().await;
        match case {
            "рестарт" => x.rebooted().await,
            "DNS" => dns.set(Ok("192.0.2.6")),
            _ => {}
        }
        let e = match case {
            "порт" => peer_edit(&x.t(), |p| p.endpoint = format!("{HOST}:443")),
            _ => x.new_mtu(),
        };
        x.edit(e).await;
        assert_eq!(x.ups(), [false, true], "{case}: {:?}", x.posts());
        assert_eq!(x.setconf_endpoint(), want, "{case}");
        assert_eq!(x.mem().endpoint, Some(want.parse().unwrap()), "{case}");
        assert_eq!((x.reason(), x.t().restart_pending()), (None, false), "{case}");
    }
}

// Р14, R065: новое имя сервера не разрешилось — ни одной команды, туннель работает на прежнем,
// причина видна; DNS ожил — запись применена целиком холодным стартом, один раз. Так же после
// рестарта ядра. Мутация: резолв после остановки / прежний адрес новому имени / повтор приёмом
// (`syncconf`) / признак не сохранён → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_kernel_new_server_without_dns_waits_running() {
    for reboot in [false, true] {
        let (mut x, dns) = Fx::kernel_dns_lost().await;
        x.edit(x.new_server()).await;
        if reboot {
            x.rebooted().await;
        }
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        assert!(!has(&x.lines(), "link") && !has(&x.lines(), "conf"), "{:?}", x.lines());
        assert_eq!(x.lines().is_empty(), !reboot, "{:?}", x.lines());
        assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
        assert!(observe(&x.w, &x.t(), &x.mem()).await.stale);
        assert_eq!(x.mem().endpoint, Some("192.0.2.5:51820".parse().unwrap()));
        // Времени мало: повтор — по событию таблицы.
        dns.set(Ok("192.0.2.77"));
        tokio::time::sleep(Duration::from_secs(3600)).await;
        x.sync().await;
        assert!(x.posts().is_empty(), "{:?}", x.posts());
        x.ev(Event::World);
        x.sync().await;
        assert_eq!(x.ups(), [false, true], "{:?}", x.posts());
        assert!(x.batch_text().contains("1380"), "{}", x.batch_text());
        assert!(!has(&x.lines(), "syncconf"), "{:?}", x.lines());
        assert_eq!(x.setconf_endpoint(), "192.0.2.77:443");
        assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
    }
}

// Пока правка ждёт DNS, туннель на прежнем сервере живёт как обычно: WAN пересоздан — маршрут
// до прежнего адреса ставится, причина и повтор остаются; пира с ключом записи в устройство не
// добавляем — работал бы второй. Мутация: без событий поднятого / `awg set` ключом записи /
// причина снята перенацеливанием / своё окно от маршрута → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_c1_route_kept_while_edit_waits_for_dns() {
    let (x, dns) = waiting().await;
    let old = x.t().working_peer().unwrap().public_key.clone();
    for ev in [Event::Wan(WanChange::Addr("PPPoE0".into())), Event::Wan(WanChange::Down("PPPoE0".into()))] {
        let n = x.lines().len();
        x.ev(ev);
        x.sync().await;
        let new = x.lines()[n..].to_vec();
        assert!(has(&new, "route replace 192.0.2.5/32 via 10.1.1.1 dev ppp0"), "{new:?}");
        assert!(has(&new, &format!("set opkgtun3 peer {old} endpoint 192.0.2.5:51820")), "{new:?}");
        assert!(!has(&new, &x.t().peer().public_key), "{new:?}");
        assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    }
    dns.set(Ok("192.0.2.77"));
    // Своего окна маршрут не открывает: повтор — сразу.
    x.ev(Event::World);
    x.sync().await;
    assert_eq!(x.setconf_endpoint(), "192.0.2.77:443");
    assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
}

// B18: неприменённая правка ребёнка ставится подъёмом родителя, как его увидела карта; до этого туннель не
// останавливается. Мутация: `ParentUp` принят без карты → остановлен раньше времени, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_waiting_edit_applied_on_parent_up() {
    let parent: TunnelId = PARENT.parse().unwrap();
    let mut x = child_with(&parent, "disabled", "running", Some("amneziawg")).await;
    let dns = x.swap_dns();
    x.wg.set("opkgtun3", vec![live("192.0.2.5:51820", true)]);
    let e = peer_edit(&x.t(), |p| p.endpoint = format!("{HOST}:51820"));
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    x.rebooted().await;
    assert_eq!((x.reason(), x.ups()), (Some(Reason::ParentDown), vec![]));
    dns.set(Ok("192.0.2.77"));
    x.on(parent_up()).await;
    assert_eq!((x.reason(), x.ups()), (Some(Reason::ParentDown), vec![]));
    x.parent_conf_is("running");
    x.on(parent_up()).await;
    assert_eq!((x.reason(), x.ups()), (None, vec![false, true]), "{:?}", x.lines());
    assert!(has(&x.lines(), "route replace 192.0.2.77/32 dev opkgtun4"), "{:?}", x.lines());
}

/// `Fx` с ждущей правкой сервера; своих окон нет, счёт команд — с нуля.
pub(super) async fn waiting() -> (Fx, Arc<SwapDns>) {
    let (mut x, dns) = Fx::kernel_dns_lost().await;
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.edit(x.new_server()).await;
    assert!(matches!(x.reason(), Some(Reason::Dns(_))) && x.t().restart_pending());
    x.f.clear();
    x.lines_from = x.rec.lines().len();
    (x, dns)
}

impl Fx {
    pub(super) fn conf_hook(&self, level: &str) -> Vec<(Duration, Hook)> {
        vec![(Duration::ZERO, Hook { layer: "conf".into(), level: level.into(), ..self.own_hook() })]
    }

    /// Правка применена целиком: стоп, холодный старт на `ep`, ждать нечего.
    pub(super) fn assert_restarted(&self, ep: &str) {
        assert_eq!(self.ups(), [false, true], "{:?}", self.posts());
        assert!(self.batch_text().contains("1380"), "{}", self.batch_text());
        assert!(!has(&self.lines(), "syncconf"), "{:?}", self.lines());
        assert_eq!(self.setconf_endpoint(), ep);
        assert_eq!((self.reason(), self.t().restart_pending()), (None, false));
    }
}

// Р14: список NDMS один раз не ответил — правка ждёт дальше, а не уходит в приём.
// Мутация: отказ `kernel_own` — «устройства нет» → `syncconf`/признак снят, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_waiting_edit_survives_list_failure() {
    let (x, dns) = waiting().await;
    dns.set(Ok("192.0.2.77"));
    x.f.rule("", Reply::FailList);
    x.ev(Event::World);
    x.f.wait_reqs(|r| r.iter().any(|q| q.method == "GET" && q.path.starts_with("/rci/show/interface"))).await;
    x.f.clear_rules();
    x.sync().await;
    assert!(x.posts().is_empty() && x.lines().is_empty(), "{:?} {:?}", x.posts(), x.lines());
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.ev(Event::World);
    x.sync().await;
    x.assert_restarted("192.0.2.77:443");
}

// Р14: правка MTU поверх недосланного имени. NDMS ожил — и имя, и холодный старт, а не приём.
// Мутация: признак правки ставится только разбором события → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_body_edit_over_stale_name_restarts() {
    let mut x = fx(Be::K, "running", Some("amneziawg"), |_| {}).await;
    x.adopted().await;
    x.f.rule("", Reply::Transport);
    x.edit(x.rename()).await;
    x.edit(x.new_mtu()).await;
    assert!(x.t().stale() && x.t().restart_pending());
    x.f.clear_rules();
    x.f.clear();
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.ev(Event::World);
    x.sync().await;
    assert!(x.batch_text().contains("renamed"), "{}", x.batch_text());
    x.assert_restarted("192.0.2.1:51820");
    assert!(!x.t().stale());
}

// Р25: выключение из веб-морды сильнее ждущей правки — и когда DNS уже ожил: ни от своих хуков, ни
// от чужих, пока проба не решила, команд нет; намерение — «выключен». «Старт» — холодный, со
// всей правкой. Обратно включили из веб-морды — тоже. Мутация: не поднятый — всегда обычный
// шаг или холодный старт / подъём не нами приёмом → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r25_external_off_beats_waiting_edit() {
    for by_us in [true, false] {
        for ready in [true, false] {
            let (x, dns) = waiting().await;
            if ready {
                dns.set(Ok("192.0.2.77"));
            }
            x.hooks(x.conf_hook("disabled"), true).await;
            x.hooks(vec![(Duration::ZERO, x.own_hook())], false).await;
            x.ev(Event::World);
            x.ev(Event::Wan(WanChange::Addr("PPPoE0".into())));
            tokio::time::sleep(CONF_SETTLE * 2).await;
            x.sync().await;
            assert!(!x.t().enabled(), "{ready}");
            assert_eq!((x.sent(), x.reason()), ((0, 0), None), "{ready}: {:?} {:?}", x.posts(), x.lines());
            dns.set(Ok("192.0.2.77"));
            if by_us {
                x.intent(true).await;
                x.ev(Event::Enable);
                x.sync().await;
                assert_eq!(x.ups(), [true], "{:?}", x.posts());
            } else {
                x.hooks(x.conf_hook("running"), true).await;
                tokio::time::sleep(CONF_SETTLE * 2).await;
                x.sync().await;
                x.assert_restarted("192.0.2.77:443");
            }
            assert!(x.t().enabled());
            assert!(has(&x.lines(), "link add dev opkgtun3") && !has(&x.lines(), "syncconf"), "{:?}", x.lines());
            assert_eq!(x.setconf_endpoint(), "192.0.2.77:443");
            assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
        }
    }
}

// Выключили, пока шёл резолв: ответ DNS туннель не поднимает. Так же — «Стоп» и новая правка: их
// разберёт своё событие, а адрес прежнего имени новому не достаётся. Мутация: без проверки
// интерфейса / записи после резолва → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_change_during_resolve_wins() {
    for case in ["веб", "стоп", "правка"] {
        let (mut x, _) = waiting().await;
        let gate = Arc::new(GateDns::default());
        x.w.dns = gate.clone();
        // Задача держит копию мира: новая — с этим резолвером.
        x.go();
        x.ev(Event::World);
        until(|| gate.asked.load(Ordering::SeqCst) == 1).await;
        let old = x.t();
        match case {
            "веб" => x.conf("disabled"),
            "стоп" => x.intent(false).await,
            _ => {
                let e = peer_edit(&old, |p| p.endpoint = "third.example:1".into());
                x.owned(move |d, id| record::edit(d, id, e, None)).await;
            }
        }
        x.w.ndms.ifaces().mark_dirty();
        gate.open.add_permits(1);
        x.sync().await;
        assert_eq!(x.sent(), (0, 0), "{case}: {:?} {:?}", x.posts(), x.lines());
        if case == "правка" {
            gate.open.add_permits(1);
            x.ev(Event::Edited(Box::new(old)));
            x.sync().await;
            x.assert_restarted("192.0.2.33:1");
        }
    }
}

/// Резолвер, который отвечает по разрешению: `third.example` — 192.0.2.33, прочие — 192.0.2.77.
struct GateDns {
    asked: AtomicUsize,
    open: tokio::sync::Semaphore,
}

impl Default for GateDns {
    fn default() -> Self {
        GateDns { asked: AtomicUsize::new(0), open: tokio::sync::Semaphore::new(0) }
    }
}

impl route::Resolve for GateDns {
    fn resolve<'a>(
        &'a self,
        host: &'a str,
    ) -> std::pin::Pin<Box<dyn std::future::Future<Output = Result<Vec<IpAddr>, String>> + Send + 'a>> {
        Box::pin(async move {
            self.asked.fetch_add(1, Ordering::SeqCst);
            self.open.acquire().await.unwrap().forget();
            Ok(vec![if host == "third.example" { "192.0.2.33" } else { "192.0.2.77" }.parse().unwrap()])
        })
    }
}

// Смена WAN, имени и маршрута по умолчанию у ждущего действуют сразу, на прежнем адресе: DNS для
// них не нужен. Мутация: применяются вместе с сервером → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_rest_of_edit_does_not_wait_for_dns() {
    let (x, dns) = waiting().await;
    x.isp2(true);
    x.edit(record::TunnelEdit { wan: Some(WanRef::Iface("ISP2".into())), ..record::TunnelEdit::default() }).await;
    assert!(has(&x.lines(), "route replace 192.0.2.5/32"), "{:?}", x.lines());
    assert_eq!(x.t().endpoint_route().unwrap().wan.as_deref(), Some("ISP2"));
    assert_eq!(x.mem().active_wan.as_deref(), Some("ISP2"));
    x.edit(record::TunnelEdit { name: Some("renamed".into()), default_route: Some(true), ..record::TunnelEdit::default() }).await;
    let text = x.batch_text();
    assert!(text.contains("renamed [awgm:t-aaaaaa]") && text.contains(r#""ip":{"route""#), "{text}");
    assert!(x.ups().is_empty(), "{text}");
    assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
    dns.set(Ok("192.0.2.77"));
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.ev(Event::World);
    x.sync().await;
    x.assert_restarted("192.0.2.77:443");
    // Одной правкой с сервером — так же.
    let (x, _) = Fx::kernel_dns_lost().await;
    let mut e = x.new_server();
    (e.name, e.default_route) = (Some("renamed".into()), Some(true));
    x.edit(e).await;
    let text = x.batch_text();
    assert!(text.contains("renamed [awgm:t-aaaaaa]") && text.contains(r#""ip":{"route""#), "{text}");
    assert!(x.ups().is_empty() && !x.t().stale(), "{text}");
}

// Причину `Dns` вытеснила причина пути: путь ожил — `Dns` возвращается, а повод повтора не
// терялся и при вытесненной. Мутация: причина просто снята / возвращается и без ожидания / повод — по
// показанной причине → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_path_reason_does_not_stall_waiting_edit() {
    for back in [true, false] {
        let parent: TunnelId = PARENT.parse().unwrap();
        let mut x = child_with(&parent, "running", "running", Some("amneziawg")).await;
        let dns = x.swap_dns();
        x.wg.set("opkgtun3", vec![live("192.0.2.5:51820", true)]);
        x.adopted().await;
        // Своё окно приёма глушило бы `World`.
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.edit(x.new_server()).await;
        // Адрес занят другим туннелем в другом устройстве — маршрут не встаёт.
        x.route_taken(true).await;
        x.parent_restarted().await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        if back {
            x.route_taken(false).await;
            x.ev(parent_up());
            x.sync().await;
            assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
        }
        dns.set(Ok("192.0.2.77"));
        x.ev(Event::World);
        x.sync().await;
        x.assert_restarted("192.0.2.77:443");
        // Следующую правку вернули назад — её `Dns` после причины пути не возвращается.
        dns.set(Err("нет ответа"));
        let was = x.t();
        x.edit(peer_edit(&was, |p| p.endpoint = "third.example:1".into())).await;
        assert!(matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
        x.edit(peer_edit(&was, |_| {})).await;
        assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
        x.route_taken(true).await;
        x.parent_restarted().await;
        assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
        x.route_taken(false).await;
        x.ev(parent_up());
        x.sync().await;
        assert_eq!(x.reason(), None);
    }
}

impl Fx {
    async fn route_taken(&self, on: bool) {
        let other: TunnelId = "t-cccccc".parse().unwrap();
        let ip = self.mem().endpoint.unwrap().ip();
        self.owned(move |d, _| {
            if d.tunnels.get(&other).is_none() {
                record::create(d, other.clone(), sample("other"), None, 1)?;
            }
            let r = on.then(|| EndpointRoute { ip, dev: "eth9".into(), wan: None, guard: false, parent: None });
            record::set_endpoint_route(d, &other, r)
        })
        .await;
    }
}

// Запись вернули к тому, с чем туннель работает, — ждать нечего: причина снята, перезапуска нет ни
// сейчас, ни когда DNS оживёт. Мутация: правка не сверяется с работающим → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_edit_back_to_working_ends_wait() {
    let (x, dns) = Fx::kernel_dns_lost().await;
    let was = x.t();
    x.edit(x.new_server()).await;
    let i = was.interface().clone();
    let mut back = peer_edit(&was, |_| {});
    back.interface = Some(record::InterfaceEdit { private_key: None, addresses: i.addresses, mtu: i.mtu, dns: i.dns, awg: i.awg });
    x.edit(back).await;
    assert_eq!((x.reason(), x.t().restart_pending()), (None, false));
    dns.set(Ok("192.0.2.5"));
    x.ev(Event::World);
    x.sync().await;
    assert!(x.ups().is_empty() && !has(&x.lines(), "setconf"), "{:?} {:?}", x.posts(), x.lines());
}

// Ядро упало между записью правки и её разбором: `Boot` доводит её холодным стартом; DNS молчит —
// ждёт, а не принимает работающий. Мутация: признак правки ставится только разбором события →
// красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r14_boot_finishes_edit_never_handled() {
    for silent in [false, true] {
        let (mut x, dns) = Fx::kernel_dns_lost().await;
        let e = x.new_server();
        x.owned(move |d, id| record::edit(d, id, e, None)).await;
        if !silent {
            dns.set(Ok("192.0.2.77"));
        }
        x.rebooted().await;
        if silent {
            assert!(x.ups().is_empty() && matches!(x.reason(), Some(Reason::Dns(_))), "{:?}", x.reason());
            dns.set(Ok("192.0.2.77"));
            x.ev(Event::World);
            x.sync().await;
        }
        x.assert_restarted("192.0.2.77:443");
    }
}
