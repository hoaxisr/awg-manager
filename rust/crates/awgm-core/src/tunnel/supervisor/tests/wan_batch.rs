//! WAN упал и поднялся в одной пачке хуков: концы у модели одинаковые, а маршрут ушёл с устройством, и адрес IPv6
//! у пира прошивка сменила заглушкой.

use super::*;
use super::hooks::stat;

const V6: &str = "[2001:db8::1]:51820";
const KEY: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";

/// Поднятый kernel до 192.0.2.9 через `wan`; приём позади.
async fn kernel(wan: WanRef) -> Sx {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "running", Some("amneziawg"), |c| (c.wan, c.peer.endpoint) = (wan, "192.0.2.9:51820".into())).await;
    x.go();
    x.sync().await;
    x.reset();
    x
}

/// Слои `PPPoE0`, разобранные одной пачкой.
async fn batch(x: &Sx, layers: &[(&str, &str)]) {
    together(x, layers.iter().map(|(l, level)| layer("PPPoE0", "ppp0", l, level))).await;
}

async fn together(x: &Sx, hooks: impl Iterator<Item = Hook>) {
    for h in hooks {
        x.w.ndms.ifaces().apply(h.clone());
        x.hooks.try_send(h).unwrap();
    }
    x.sync().await;
}

const FELL: [&[(&str, &str)]; 2] = [&[("ipv4", "pending"), ("ipv4", "running")], &[("ctrl", "pending"), ("ctrl", "running")]];

// Мутации: пачка сверяется только концами; падением считается лишь слой `ipv4` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q2_wan_fell_and_rose_in_one_batch_v6_address_returns() {
    for hooks in FELL {
        for wan in [WanRef::Auto, WanRef::Iface("PPPoE0".into())] {
            let mut x = sx().await;
            x.add(A, Backend::NativeWg, 2, "running", None, |c| (c.wan, c.peer.endpoint) = (wan, V6.into())).await;
            x.f.set_peer("Wireguard2", KEY, "127.0.0.1");
            x.wg.set("nwg2", stat(V6));
            x.go();
            x.sync().await;
            x.reset();
            x.wg.set("nwg2", stat("127.0.0.1:1"));
            batch(&x, hooks).await;
            assert_eq!(x.lines(), [format!("{WG} set nwg2 peer {KEY} endpoint {V6}")], "{hooks:?}");
        }
    }
}

// Мутация: та же → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q2_wan_fell_and_rose_in_one_batch_kernel_route_returns() {
    for hooks in FELL {
        let x = kernel(WanRef::Auto).await;
        let ups = x.t().wan_ups();
        batch(&x, hooks).await;
        assert!(has(&x.lines(), "route replace 192.0.2.9/32"), "{hooks:?} {:?}", x.lines());
        assert_eq!(*ups.borrow(), 1);
        assert_eq!(x.f.gets("/rci/show/interface"), 0);
    }
}

// Пачка кончилась падением — это падение, а не подъём; подъём следующей пачкой — один. Падение, о котором модель уже
// знает, и хук о поднятом событий не дают. Мутации: сообщать о подъёме, не глядя на карту; хук любого уровня —
// падение → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q2_wan_batch_ending_down_is_a_fall() {
    let x = kernel(WanRef::Iface("PPPoE0".into())).await;
    let ups = x.t().wan_ups();
    batch(&x, &[("ipv4", "running"), ("ctrl", "running")]).await;
    assert_eq!((x.reason(), *ups.borrow()), (None, 0));
    batch(&x, &[("ipv4", "pending"), ("ipv4", "running"), ("ipv4", "pending")]).await;
    assert_eq!((x.reason(), *ups.borrow()), (Some(Reason::WanDown), 0));
    batch(&x, &[("ipv4", "pending"), ("ipv4", "running")]).await;
    assert_eq!((x.reason(), *ups.borrow()), (None, 1));
}

// Подключение удалили и создали заново, пока пачка ждала: в списке оно уже поднято. Мутация: `ifdestroyed` — не
// падение → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q2_wan_recreated_in_one_batch_kernel_route_returns() {
    let x = kernel(WanRef::Auto).await;
    let of = |kind| Hook { kind, ..layer("PPPoE0", "ppp0", "", "") };
    together(&x, [of(HookKind::IfDestroyed), of(HookKind::IfCreated)].into_iter()).await;
    assert!(has(&x.lines(), "route replace 192.0.2.9/32"), "{:?}", x.lines());
}
