//! Старт: порядок команд, отказы и восстановление после сбоя.

use super::*;

// Решение владельца 21.12 (П4): первый старт kernel с созданием — у бэкенда один
// список (выбор свободного `OpkgTun`, B8); после подтверждённого создания списка нет.
// Мутация: подтверждение созданного свежим списком → два, красный.
#[tokio::test]
async fn tunnels_kernel_first_start_one_backend_list() {
    let (x, r) = cold(tun_with(|_| {})).await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))), "{:?}", r.result);
    assert_eq!(x.f.gets("/rci/show/interface/"), 1);
}

// Мутация: шаг вне порядка B8 (устройство после настроек, `up` до `link set up`,
// default route до маршрута до endpoint) → красный.
#[tokio::test]
async fn tunnels_b8_cold_start_order() {
    let (x, r) = cold(tun_with(|c| {
        c.default_route = true;
        c.interface.dns = vec!["1.1.1.1".parse().unwrap()];
    }))
    .await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    assert_eq!(r.sent, Sent { any: true, updown: Some(true), lost: false, mtu: false });
    let n = "OpkgTun0";
    assert_eq!(
        x.ribbon(),
        vec![
            s(create_b(n)),
            s(describe_b(n)),
            ip("link del dev opkgtun0"),
            ip("link add dev opkgtun0 type amneziawg"),
            s(batch_b(n, &["1.1.1.1"])),
            ip("link set dev opkgtun0 mtu 1420"),
            awg("setconf opkgtun0 /proc/self/fd/0"),
            ip("address replace 10.0.0.2/32 dev opkgtun0"),
            ip("link set up dev opkgtun0"),
            s(up_b(n, true)),
            ip("route get 192.0.2.1 oif eth3"),
            ip("route replace 192.0.2.1/32 via 10.1.1.1 dev eth3"),
            s(droute_b(n, false)),
        ]
    );
    let t = x.t();
    let l = t.link().unwrap();
    assert_eq!((l.ndms(), l.kernel(), t.creating()), ("OpkgTun0", "opkgtun0", None));
    assert_eq!(t.endpoint_route(), Some(&route("192.0.2.1")));
    assert_eq!(t.dns_set(), &["1.1.1.1".parse::<IpAddr>().unwrap()]);
}

#[tokio::test]
async fn tunnels_b4_device_before_ndms_settings() {
    let (x, r) = cold(tun_with(|_| {})).await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    let rb = x.ribbon();
    let at = |l: &str| rb.iter().position(|x| *x == l).unwrap_or_else(|| panic!("{l}: {rb:#?}"));
    assert!(at(&ip("link add dev opkgtun0 type amneziawg")) < at(&s(batch_b("OpkgTun0", &[]))));
}

// Мутация: модуль проверяется после записи → POST создания, красный.
#[tokio::test]
async fn tunnels_q3_no_module_sends_nothing_to_ndms() {
    let mut x = fx(FakeNdms::start(KN1810).await).await;
    x.seed(tun_with(|_| {}), None).await;
    x.w.kmod = Arc::new(Kmod::new(x.d.join("none"), x.d.join("none-sys"), x.d.join("proc"), Some("KN-1810".into())));
    let r = x.start(StartMode::Cold).await;
    assert!(matches!(r.result, Err(Reason::NoModule(_))), "{:?}", r.result);
    assert_eq!(r.sent, Sent::default());
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert!(x.lines().is_empty(), "{:?}", x.lines());
}

// Мутация: резолв на шаге 6 → создание и снос записи, красный.
#[tokio::test]
async fn tunnels_b12_dns_failure_sends_nothing() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
    let x = fx(f).await;
    x.seed(tun_with(|c| c.peer.endpoint = "vpn.invalid:51820".into()), None).await;
    for mode in [StartMode::Cold, StartMode::Adopt] {
        let r = x.start(mode).await;
        assert!(matches!(r.result, Err(Reason::Dns(_))), "{:?}", r.result);
        assert_eq!(r.sent, Sent::default());
    }
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert!(x.lines().is_empty(), "{:?}", x.lines());
    assert_eq!(x.t().creating(), None);
    assert!(x.w.ndms.ifaces().confirm("OpkgTun0").await.unwrap().is_none());
}

// Мутация: приём работающего идёт общим путём (down, батч, up) → красный.
#[tokio::test]
async fn tunnels_n3_adopt_of_running_sends_no_post() {
    let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
    x.owned(|d, id| record::set_endpoint_route(d, id, Some(route("192.0.2.1")))).await;
    x.gw();
    let r = x.start(StartMode::Adopt).await;
    assert_eq!(r.result, Ok(Started::Up(Some("192.0.2.1:51820".parse().unwrap()))));
    assert_eq!(r.sent.updown, None);
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    // Маршрут ставится и при том же по записи (финальное ревью C1).
    assert_eq!(&x.lines()[..2], [awg("syncconf opkgtun3 /proc/self/fd/0"), ip("address replace 10.0.0.2/32 dev opkgtun3")]);
    assert_eq!(&x.lines()[2..], [ip("route get 192.0.2.1 oif eth3"), ip("route replace 192.0.2.1/32 via 10.1.1.1 dev eth3")]);
    // Ревью T6: отказ резолва при приёме работающего — W, без команд, `Up`.
    let x = linked(tun_with(|c| c.peer.endpoint = "vpn.invalid:51820".into()), LABEL, "running", Some("amneziawg")).await;
    crate::log::take_lines();
    let r = x.start(StartMode::Adopt).await;
    assert_eq!(r.result, Ok(Started::Up(None)));
    assert_eq!(r.sent, Sent::default());
    assert!(x.posts().is_empty() && x.lines().is_empty());
    assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("DNS")));
}

// Мутация: `updown` по любому исходу записи / не по последней команде → красный.
#[tokio::test]
async fn tunnels_n2_report_says_what_was_sent() {
    // Маршрут не встал после `up:true`.
    let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
    x.rec.rule("route get", Run::Fail);
    let r = x.start(StartMode::Cold).await;
    assert!(matches!(r.result, Err(Reason::Kernel(_))), "{:?}", r.result);
    assert_eq!(r.sent.updown, Some(true));
    // Отказ `address` после `down` шага 3.
    let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
    x.f.rule("\"mask\"", Reply::Status("bad address"));
    let r = x.start(StartMode::Cold).await;
    assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
    assert_eq!(r.sent.updown, Some(false));
    // Модуля нет.
    let mut x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
    x.w.kmod = Arc::new(Kmod::new(x.d.join("none"), x.d.join("none-sys"), x.d.join("proc"), None));
    assert_eq!(x.start(StartMode::Cold).await.sent, Sent::default());
    // `up:true` оборван — мог примениться.
    let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
    x.f.rule("\"up\":true", Reply::Transport);
    let r = x.start(StartMode::Cold).await;
    assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
    assert_eq!(r.sent.updown, Some(true));
    // `up:true` отклонён после `down` — прежнее значение.
    let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
    x.f.rule("\"up\":true", Reply::Status("refused"));
    let r = x.start(StartMode::Cold).await;
    assert!(matches!(r.result, Err(Reason::Rejected(_))), "{:?}", r.result);
    assert_eq!(r.sent.updown, Some(false));
    // Удаление: обрыв на `no interface` после `down`.
    let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
    x.f.rule(&s(remove_b("OpkgTun3")), Reply::Transport);
    let r = super::remove(&x.w, &x.id).await;
    assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
    assert_eq!(r.sent, Sent { any: true, updown: Some(false), lost: false, mtu: false });
}

// Мутация: без списка — номер по старой карте / создание без проверки → красный.
#[tokio::test]
async fn storage_b8_no_list_no_opkgtun_number() {
    let x = fx(FakeNdms::start(KN1810).await).await;
    x.seed(tun_with(|_| {}), None).await;
    x.f.rule("", Reply::FailList);
    let r = x.start(StartMode::Cold).await;
    assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    let t = x.t();
    assert_eq!((t.creating(), t.link()), (None, None));
}

// Мутация: без `prove` → команды в чужую запись, красный.
#[tokio::test]
async fn tunnels_b1_foreign_record_gets_no_command() {
    let x = linked(tun_with(|_| {}), "Home VPN", "running", None).await;
    let foreign = Err(Reason::Foreign("OpkgTun3".into()));
    assert_eq!(x.start(StartMode::Cold).await.result.map(drop), foreign.clone());
    assert_eq!(super::stop(&x.w, &x.id).await.result, foreign);
    assert_eq!(super::remove(&x.w, &x.id).await.result, foreign);
    assert!(x.posts().iter().all(|p| !p.to_string().contains("OpkgTun3")), "{:?}", x.posts());
    assert!(x.posts().is_empty() && x.lines().is_empty(), "{:?} {:?}", x.posts(), x.lines());
    assert!(x.t().link().is_some());
}

#[tokio::test]
async fn tunnels_b1_live_amneziawg_proves_ownership_without_label() {
    let x = linked(tun_with(|_| {}), "Home VPN", "disabled", Some("amneziawg")).await;
    x.gw();
    let r = x.start(StartMode::Cold).await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    assert!(x.posts().contains(&up_b("OpkgTun3", true)));
}

// Мутация: `creating` пишется после POST создания → красный.
#[tokio::test]
async fn tunnels_r22_creating_written_before_create_post() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Delay(Duration::from_millis(300), Box::new(Reply::Created("OpkgTun0"))));
    let x = fx(f).await;
    x.gw();
    x.seed(tun_with(|_| {}), None).await;
    let seen = async {
        until(|| x.f.posts().contains(&create_b("OpkgTun0"))).await;
        let core: Value = serde_json::from_slice(&std::fs::read(x.d.join("core.json")).unwrap()).unwrap();
        let creating = core["tunnels"]["t-aaaaaa"]["owned"]["creating"].clone();
        x.ndms_creates("OpkgTun0", "opkgtun0").await;
        creating
    };
    let (r, creating) = tokio::join!(x.start(StartMode::Cold), seen);
    assert_eq!(creating, json!("OpkgTun0"));
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    assert_eq!(x.t().creating(), None);
}

// Мутация: `creating` без проверки описания / создание заново → красный.
#[tokio::test]
async fn tunnels_r22_crash_after_create_resumes_by_creating() {
    async fn resume(desc: &str) -> (Fx, Report<Started>) {
        let f = FakeNdms::start(KN1810).await;
        f.set_iface("OpkgTun3", json!({"description": desc}));
        f.rule("\"name\":\"OpkgTun3\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"opkgtun3"}}}"#));
        let d = TmpDir::new("kernel-r22");
        // Устройство NDMS создал сам; есть до первого списка — резолвер имя примет.
        std::fs::create_dir_all(d.join("sysfs/opkgtun3")).unwrap();
        std::fs::write(d.join("sysfs/opkgtun3/tun_flags"), "0x1001\n").unwrap();
        let (mut w, rec, _, _) = test_world(&f, &d).await;
        let tape = Arc::new(Tape { rec: rec.clone(), log: Mutex::default() });
        w.run = tape.clone();
        let x = Fx { f, d, w, rec, tape, id: "t-aaaaaa".parse().unwrap() };
        x.gw();
        x.seed(tun_with(|_| {}), None).await;
        x.owned(|d, id| record::set_creating(d, id, Some("OpkgTun3".into()))).await;
        let r = x.start(StartMode::Cold).await;
        (x, r)
    }
    let (x, r) = resume("").await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    let posts = x.posts();
    assert!(!posts.contains(&create_b("OpkgTun3")), "{posts:?}");
    assert!(posts.contains(&describe_b("OpkgTun3")), "{posts:?}");
    let t = x.t();
    assert_eq!(t.link().map(|l| (l.ndms(), l.kernel())), Some(("OpkgTun3", "opkgtun3")));
    assert_eq!(t.creating(), None);

    let (x, r) = resume("Home VPN").await;
    assert_eq!(r.result, Err(Reason::Foreign("OpkgTun3".into())));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert_eq!(x.t().creating(), None);
}

#[tokio::test]
async fn tunnels_b3_stale_device_removed_before_record_created() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun3")), Reply::Created("OpkgTun3"));
    let x = fx(f).await;
    x.gw();
    x.seed(tun_with(|_| {}), Some(("OpkgTun3", "opkgtun3"))).await;
    x.dev("opkgtun3", "amneziawg");
    let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.ndms_creates("OpkgTun3", "opkgtun3"));
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    let rb = x.ribbon();
    let at = |l: &str| rb.iter().position(|x| *x == l).unwrap_or_else(|| panic!("{l}: {rb:#?}"));
    assert!(at(&ip("link del dev opkgtun3")) < at(&s(create_b("OpkgTun3"))));

    // Чужой tun с держателем: ни сноса, ни создания.
    let x = fx(FakeNdms::start(KN1810).await).await;
    x.seed(tun_with(|_| {}), Some(("OpkgTun3", "opkgtun3"))).await;
    x.dev("opkgtun3", "tun");
    std::fs::create_dir_all(x.w.proc.join("4242/fdinfo")).unwrap();
    std::fs::write(x.w.proc.join("4242/fdinfo/5"), "pos:\t0\niff:\topkgtun3\n").unwrap();
    let r = x.start(StartMode::Cold).await;
    assert_eq!(r.result, Err(Reason::Foreign("OpkgTun3".into())));
    assert!(x.lines().iter().all(|l| !l.contains("link del")), "{:?}", x.lines());
    assert!(x.posts().is_empty());
}
