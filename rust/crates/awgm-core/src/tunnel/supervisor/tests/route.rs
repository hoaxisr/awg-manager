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
