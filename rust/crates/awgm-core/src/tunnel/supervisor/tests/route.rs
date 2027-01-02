//! Маршрут до сервера один на адрес: кто его ждёт, узнаёт, что он освободился.

use super::*;
use super::parent::PARENT;

/// kernel `C` держит маршрут до 192.0.2.9 через WAN; `B` поднят, `A` — через него к серверу `endpoint`.
async fn holder(endpoint: &str, conf: &str) -> Sx {
    let mut x = sx().await;
    x.dns(&[(HOST, Ok(vec!["192.0.2.9".parse().unwrap()]))]);
    x.rec.rule("route get", Run::Ok("192.0.2.9 dev ppp0 src 10.1.1.2"));
    x.add(B, Backend::Kernel, 4, "running", Some("amneziawg"), |c| c.interface.addresses = vec!["10.0.0.4/32".into()]).await;
    x.add(C, Backend::Kernel, 5, "running", Some("amneziawg"), |c| {
        c.interface.addresses = vec!["10.0.0.5/32".into()];
        c.peer.endpoint = format!("{HOST}:51820");
    })
    .await;
    x.add(A, Backend::Kernel, 3, conf, Some("amneziawg").filter(|_| conf == "running"), |c| {
        c.wan = WanRef::Tunnel(id(B));
        c.interface.addresses = vec!["10.0.0.3/32".into()];
        c.peer.endpoint = endpoint.into();
    })
    .await;
    let on = conf == "running";
    x.owned(A, move |d, id| record::set_enabled(d, id, on)).await;
    x.go();
    x.sync().await;
    assert_eq!(x.rec_of(C).unwrap().endpoint_route().unwrap().dev, "ppp0");
    x
}

/// `A` — к серверу `C`, лежит с отказом.
async fn blocked() -> Sx {
    let x = holder(&format!("{HOST}:51820"), "disabled").await;
    x.t().set_enabled(&id(A), true).await.unwrap();
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(m)) if m.contains("уже ведёт")), "{:?}", x.reason());
    x
}

const C: &str = "t-cccccc";

impl Sx {
    /// `UsbLte0` (устройство `eth4`) — второй WAN, тоже поднят.
    fn second_wan(&self) {
        self.rec.rule("route get", Run::Ok("192.0.2.1 dev ppp0 src 10.1.1.2"));
        self.f.rule("\"name\":\"UsbLte0\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"eth4"}}}"#));
        self.f.set_iface("UsbLte0", json!({"state": "up", "security-level": "public", "summary": {"layer": {"ipv4": "running"}}}));
        std::fs::create_dir_all(self.w.sysfs.join("eth4")).unwrap();
    }

    fn route_dev(&self, i: &str) -> Option<String> {
        self.rec_of(i).unwrap().endpoint_route().map(|r| r.dev.clone())
    }
}

/// Два туннеля на один сервер, их WAN упал: каждому мешает маршрут другого, и оба уходят на второй WAN.
async fn change_wan_together(be: Backend, relay: bool) {
    let mut x = sx().await;
    x.second_wan();
    for (i, n) in [(A, 3), (C, 5)] {
        x.add(i, be, n, "running", Some("amneziawg"), |c| {
            c.interface.addresses = vec![format!("10.0.0.{n}/32")];
            c.relay_port = Some(13255 + u16::from(n)).filter(|_| relay);
        })
        .await;
    }
    x.go();
    x.sync().await;
    let at = |x: &Sx| [A, C].map(|i| x.route_dev(i));
    assert_eq!(at(&x), [Some("ppp0".to_owned()), Some("ppp0".to_owned())]);
    x.wan(false).await;
    for _ in 0..4 {
        x.sync().await;
    }
    let why = [A, C].map(|i| x.t().x.mem(&id(i)).reason);
    assert_eq!((at(&x), why), ([Some("eth4".to_owned()), Some("eth4".to_owned())], [None, None]));
}

// Мутация: об освободившемся маршруте сообщать лишь тем, у кого отказ уже виден → один остаётся с отказом, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b16_kernel_pair_changes_wan_together() {
    change_wan_together(Backend::Kernel, false).await;
}

// То же у пары за реле (B33).
#[tokio::test(start_paused = true)]
async fn tunnels_b33_relayed_pair_changes_wan_together() {
    change_wan_together(Backend::NativeWg, true).await;
}

// И у двух обычных (B54): уступивший строку берёт свою долю. Мутация: об ушедшей строке не узнать → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_plain_pair_changes_wan_together() {
    change_wan_together(Backend::NativeWg, false).await;
}

// Обычный `A` ведёт строку до сервера через один WAN, а `C`, которому без неё не работать, — через другой: `C` её
// забирает и поднимается, `A` работает дальше и, остановившись, чужую не снимает; `C` остановлен — строка снова у `A`.
// Мутации: строка обычного — помеха; прежняя запись о ней цела; у остановленного её не вернуть → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_plain_one_yields_its_line() {
    for stopped in [C, A] {
        let mut x = sx().await;
        x.second_wan();
        x.add(A, Backend::NativeWg, 3, "running", None, |_| {}).await;
        x.add(C, Backend::Kernel, 5, "disabled", None, |c| {
            (c.interface.addresses, c.wan) = (vec!["10.0.0.5/32".into()], WanRef::Iface("UsbLte0".into()));
        })
        .await;
        x.owned(C, |d, id| record::set_enabled(d, id, false)).await;
        x.go();
        x.sync().await;
        assert_eq!([A, C].map(|i| x.route_dev(i)), [Some("ppp0".to_owned()), None]);
        x.t().set_enabled(&id(C), true).await.unwrap();
        x.sync().await;
        assert_eq!([A, C].map(|i| x.t().x.mem(&id(i)).reason), [None, None]);
        assert_eq!([A, C].map(|i| x.route_dev(i)), [None, Some("eth4".to_owned())]);
        x.reset();
        x.t().set_enabled(&id(stopped), false).await.unwrap();
        for _ in 0..3 {
            x.sync().await;
        }
        let want = if stopped == A { [None, Some("eth4".to_owned())] } else { [Some("ppp0".to_owned()), None] };
        assert_eq!([A, C].map(|i| x.route_dev(i)), want, "{stopped}: {:?}", x.lines());
        assert_eq!(has(&x.lines(), "route del 192.0.2.1/32 dev eth4"), stopped == C, "{:?}", x.lines());
    }
}

// Держатель остановлен, удалён, оставлен пользователю или уехал к другому серверу — ждавший поднялся сам.
// Мутация: об уходе маршрута не сообщать / сообщать только при остановке / оставленный
// пользователю молчит → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_freed_route_raises_waiting_tunnel() {
    for how in ["стоп", "удаление", "чужая запись", "переезд"] {
        let mut x = blocked().await;
        x.reset();
        match how {
            "стоп" => x.t().set_enabled(&id(C), false).await.unwrap(),
            "удаление" => x.t().delete(&id(C)).await.unwrap(),
            "чужая запись" => {
                x.iface("OpkgTun5", "моя", "disabled");
                // Устройство amneziawg доказало бы, что запись наша.
                std::fs::remove_dir_all(x.w.sysfs.join("opkgtun5")).unwrap();
                x.dev("opkgtun5", "tun");
                x.w.ndms.ifaces().mark_dirty();
                crate::log::take_lines();
                x.t().delete(&id(C)).await.unwrap();
                assert_eq!(logged("W ", "оставлена пользователю").len(), 1);
            }
            _ => x.server(C, "192.0.2.50:51820").await,
        }
        for _ in 0..3 {
            x.sync().await;
        }
        assert_eq!(x.reason(), None, "{how}: {:#?}", x.lines());
        assert_eq!(x.rec_of(A).unwrap().endpoint_route().unwrap().parent, Some(id(B)), "{how}");
    }
}

// Правка `A` ведёт к серверу `C` и ждёт, а показана другая причина: родитель упал и поднялся при молчащем NDMS.
// Освободившийся маршрут применяет правку и тогда — второго такого слова не будет. Мутация: сообщать лишь тем,
// у кого причина маршрута видна → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_freed_route_reaches_edit_behind_other_reason() {
    let x = holder("192.0.2.1:51820", "running").await;
    x.server(A, &format!("{HOST}:51820")).await;
    x.sync().await;
    assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{:?}", x.reason());
    x.conf(Backend::Kernel, PARENT, false).await;
    x.f.rule("", Reply::FailList);
    x.w.ndms.ifaces().mark_dirty();
    x.conf(Backend::Kernel, PARENT, true).await;
    assert!(matches!(x.reason(), Some(Reason::Ndms(_))), "{:?}", x.reason());
    x.f.clear_rules();
    x.t().set_enabled(&id(C), false).await.unwrap();
    for _ in 0..3 {
        x.sync().await;
    }
    let a = x.rec_of(A).unwrap();
    assert_eq!((a.restart_pending(), a.endpoint_route().unwrap().ip.to_string()), (false, "192.0.2.9".into()), "{:?}", x.reason());
}
