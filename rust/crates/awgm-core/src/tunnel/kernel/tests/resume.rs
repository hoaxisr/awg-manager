//! Перенацеливание и возобновление по `creating`.

use super::*;
use super::remove::raised;

#[tokio::test]
async fn tunnels_retarget_sets_endpoint_and_moves_route() {
    let x = raised().await;
    x.rec.rule("route get", Run::Ok("203.0.113.9 via 10.1.1.1 dev eth3 src 10.1.1.2"));
    let ep: SocketAddr = "203.0.113.9:51820".parse().unwrap();
    let r = super::retarget(&x.w, &x.id, ep, Some(WAN), None).await;
    assert_eq!(r.result, Ok(()));
    assert_eq!(
        x.lines(),
        vec![
            awg(&format!("set opkgtun3 peer {KEY} endpoint 203.0.113.9:51820")),
            ip("route del 192.0.2.1/32 dev eth3 proto boot"),
            ip("route get 203.0.113.9 oif eth3"),
            ip("route replace 203.0.113.9/32 via 10.1.1.1 dev eth3"),
        ]
    );
    assert_eq!(x.t().endpoint_route(), Some(&route("203.0.113.9")));
    assert!(x.posts().is_empty());
}

// Мутация: пересоздание без перевода `link` в `creating` до POST → второй старт `Foreign`.
#[tokio::test]
async fn tunnels_r22_recreate_transport_resumes_by_creating() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun3")), Reply::Transport);
    f.rule("\"name\":\"OpkgTun3\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"opkgtun3"}}}"#));
    let x = fx(f).await;
    x.gw();
    x.seed(tun_with(|_| {}), Some(("OpkgTun3", "opkgtun3"))).await;
    let r = x.start(StartMode::Cold).await;
    assert!(matches!(r.result, Err(Reason::Ndms(_))), "{:?}", r.result);
    let t = x.t();
    assert_eq!((t.link(), t.creating()), (None, Some("OpkgTun3")));
    // POST дошёл: NDMS создал запись (без описания) и устройство.
    x.f.set_iface("OpkgTun3", json!({"description": ""}));
    x.dev("opkgtun3", "tun");
    x.f.clear();
    let r = x.start(StartMode::Cold).await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))));
    assert!(!x.posts().contains(&create_b("OpkgTun3")), "{:?}", x.posts());
    assert!(x.posts().contains(&describe_b("OpkgTun3")), "{:?}", x.posts());
    assert_eq!(x.t().link().map(|l| l.ndms().to_owned()), Some("OpkgTun3".into()));
}

// Мутация: `link` до метки → падение между ними, второй старт `Foreign`.
#[tokio::test]
async fn tunnels_r22_crash_before_describe_resumes_by_creating() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
    // Метка не дошла: ответ не приходит, запись без описания.
    f.rule("\"description\"", Reply::Delay(Duration::from_millis(500), Box::new(Reply::Status("lost"))));
    let x = fx(f).await;
    x.gw();
    x.seed(tun_with(|_| {}), None).await;
    let crashed = tokio::select! {
        r = x.start(StartMode::Cold) => Some(r.result),
        () = async {
            x.ndms_creates("OpkgTun0", "opkgtun0").await;
            until(|| x.f.posts().iter().any(|p| p.to_string().contains("\"description\""))).await;
        } => None,
    };
    assert!(crashed.is_none(), "{crashed:?}");
    x.f.clear_rules();
    x.f.clear();
    assert!(matches!(x.start(StartMode::Cold).await.result, Ok(Started::Up(Some(_)))));
    assert!(!x.posts().contains(&create_b("OpkgTun0")), "{:?}", x.posts());
    let t = x.t();
    assert_eq!((t.link().map(|l| l.ndms().to_owned()), t.creating()), (Some("OpkgTun0".into()), None));
}

// Мутация: снос без `creating` / снос чужой записи → красный.
#[tokio::test]
async fn tunnels_r22_remove_with_creating_only() {
    async fn with_creating(desc: Option<&str>) -> Fx {
        let f = FakeNdms::start(KN1810).await;
        if let Some(d) = desc {
            f.set_iface("OpkgTun3", json!({"description": d}));
        }
        let x = fx(f).await;
        x.seed(tun_with(|_| {}), None).await;
        x.owned(|d, id| record::set_creating(d, id, Some("OpkgTun3".into()))).await;
        x
    }
    // Записи нет — забыть.
    let x = with_creating(None).await;
    assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
    assert!(x.posts().is_empty());
    assert_eq!(x.t().creating(), None);
    // Своя (пустое описание) — снести.
    let x = with_creating(Some("")).await;
    assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
    assert_eq!(x.posts(), vec![remove_b("OpkgTun3")]);
    assert_eq!(x.t().creating(), None);
    // Чужая — ни одной команды, забыть.
    let x = with_creating(Some("Home VPN")).await;
    assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert_eq!(x.t().creating(), None);
    // Финальное ревью I5: без метки, но поднята и с адресом — настроена не нами; как
    // чужая. Мутация: проверка «пустая» только по описанию → снос, красный.
    let x = with_creating(Some("")).await;
    x.f.set_iface("OpkgTun3", json!({"address": "10.8.0.2", "conf-layer": "running", "state": "up"}));
    assert_eq!(super::remove(&x.w, &x.id).await.result, Ok(()));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    assert_eq!(x.t().creating(), None);
}

// Мутация: номер выбран вне мутатора по снимку → оба `OpkgTun0`, красный. С замком
// создания (В3) выбор номера и так идёт по одному: правило I4 (мутатор) — эшелон защиты,
// мутация под замком тест не краснит.
#[tokio::test]
async fn tunnels_i4_two_starts_get_different_numbers() {
    let f = FakeNdms::start(KN1810).await;
    for n in ["OpkgTun0", "OpkgTun1"] {
        f.rule(&s(create_b(n)), Reply::Delay(Duration::from_millis(100), Box::new(Reply::Created(n))));
    }
    let x = fx(f).await;
    x.gw();
    x.seed(tun_with(|_| {}), None).await;
    let other: TunnelId = "t-bbbbbb".parse().unwrap();
    let o = other.clone();
    x.w.store
        .update(move |d| {
            record::create(d, o.clone(), sample("two"), None, 1)?;
            record::set_enabled(d, &o, true)
        })
        .await
        .unwrap();
    // Оба старта ждут один и тот же список: выбор номера идёт подряд, по одной карте.
    let hold = x.w.ndms.hold_lists().await;
    // Создания идут по одному (замок создания, В3): хук — на каждое по мере POST.
    let hooks = async {
        tokio::time::sleep(Duration::from_millis(50)).await;
        drop(hold);
        let created = || -> Vec<String> {
            x.f.posts()
                .iter()
                .filter_map(|p| p["interface"].as_object().filter(|o| o.values().all(|v| *v == json!({}))).and_then(|o| o.keys().next().cloned()))
                .collect()
        };
        for i in 0..2 {
            until(|| created().len() > i).await;
            let n = created()[i].clone();
            x.ndms_creates(&n, &n.to_lowercase()).await;
        }
        created()
    };
    let (a, b, created) = tokio::join!(
        super::start(&x.w, &x.id, Some(WAN), None, None, StartMode::Cold),
        super::start(&x.w, &other, Some(WAN), None, None, StartMode::Cold),
        hooks
    );
    assert_eq!(created.len(), 2, "{created:?}");
    assert_ne!(created[0], created[1]);
    assert!(a.result.is_ok() && b.result.is_ok(), "{:?} {:?}", a.result, b.result);
}

#[test]
fn tunnels_m1_shape_counts_as_maybe_applied() {
    use crate::ndms::transport::RciError;
    assert!(may_apply::<()>(&Err(WriteError::Shape { msg: "x".into() })));
    assert!(may_apply::<()>(&Err(WriteError::Transport(RciError::Lost { op: "post".into() }))));
    assert!(may_apply::<()>(&Ok(())));
    assert!(!may_apply::<()>(&Err(WriteError::Status { failures: vec![], response: json!({}) })));
}

// Мутация: `no ip global` в откате без признака шага 4 → красный.
#[tokio::test]
async fn tunnels_m2_rollback_before_batch_sends_no_ip_global_removal() {
    let f = FakeNdms::start(KN1810).await;
    f.rule(&s(create_b("OpkgTun0")), Reply::Created("OpkgTun0"));
    let x = fx(f).await;
    x.rec.rule("link add", Run::Fail);
    x.seed(tun_with(|_| {}), None).await;
    let (r, ()) = tokio::join!(x.start(StartMode::Cold), x.ndms_creates("OpkgTun0", "opkgtun0"));
    assert!(matches!(r.result, Err(Reason::Kernel(_))), "{:?}", r.result);
    let posts = x.posts();
    assert!(posts.contains(&remove_b("OpkgTun0")), "{posts:?}");
    assert!(posts.iter().all(|p| !p.to_string().contains("no ip global")), "{posts:?}");
}

// Мутация: проверка пути на шаге 10 вместо 1 → команды до отказа, красный.
#[tokio::test]
async fn tunnels_m3_no_wan_no_parent_refused_without_commands() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
    let r = super::start(&x.w, &x.id, None, None, None, StartMode::Cold).await;
    assert_eq!((r.result, r.sent), (Err(Reason::WanDown), Sent::default()));
    let ep: SocketAddr = "203.0.113.9:51820".parse().unwrap();
    let r = super::retarget(&x.w, &x.id, ep, None, None).await;
    assert_eq!((r.result, r.sent), (Err(Reason::WanDown), Sent::default()));
    assert!(x.posts().is_empty() && x.lines().is_empty());
}
