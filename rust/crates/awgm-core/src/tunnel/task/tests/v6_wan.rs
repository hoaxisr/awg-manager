//! nativewg с сервером IPv6 через обычный WAN: после перерыва у WAN прошивка держит у пира заглушку (B12), а своего
//! хука об этом не шлёт (R131).

use super::*;
use super::harness::*;
use super::reroute::{V6_EP, live, on_v6};

/// WAN `PPPoE0` поднялся с прежним адресом.
fn back() -> Event {
    Event::Wan(WanChange::Up("PPPoE0".into()))
}

/// Пира в устройстве ещё нет: прошивка снимает его на время перерыва.
fn cut() -> Vec<PeerStat> {
    vec![]
}

fn stub() -> Vec<PeerStat> {
    vec![live(conf::NDMS_ENDPOINT_PLACEHOLDER, true)]
}

fn ours() -> String {
    format!("{WG} set nwg2 peer {KEY} endpoint {V6_EP}")
}

/// Поднятый: сервер именем, WAN `wan`; в ядре — наш адрес, NDMS отдал заглушку.
async fn bound(wan: WanRef) -> (Fx, Arc<super::reroute::SwapDns>) {
    let (mut x, dns) = on_v6().await;
    x.owned(move |d, id| record::edit(d, id, record::TunnelEdit { wan: Some(wan), ..record::TunnelEdit::default() }, None)).await;
    x.f.set_peer("Wireguard2", KEY, "127.0.0.1");
    x.adopted().await;
    assert_eq!(x.mem().endpoint, Some(V6_EP.parse().unwrap()));
    (x, dns)
}

// Мутации: `v6_lost` всегда `false` → команд нет; без повтора в NDMS (один `wg set`) у снятого пира завёлся бы пир без
// сетей → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r131_v6_address_returns_with_wan() {
    for wan in [WanRef::Iface("PPPoE0".into()), WanRef::Auto] {
        for now in [cut(), stub()] {
            for dns_down in [false, true] {
                let (x, dns) = bound(wan.clone()).await;
                x.wg.set("nwg2", now.clone());
                x.no_wan();
                x.on(Event::Wan(WanChange::Down("PPPoE0".into()))).await;
                assert_eq!(x.sent(), (0, 0));
                if dns_down {
                    dns.set(Err("SERVFAIL"));
                }
                x.wan.lock().unwrap().update(&map_from_fixture(KN1810), &BTreeSet::new(), &|_| Some("ppp0".into()));
                x.on(back()).await;
                assert_eq!(x.lines(), [ours()], "{wan:?} {now:?} {dns_down}");
                assert!(x.batch_text().contains("\"connect\""), "{}", x.batch_text());
                assert_eq!(x.reason(), None);
            }
        }
    }
}

// Наш адрес на месте или WAN ещё лежит — команд нет. Мутации: `v6_lost` без сверки с устройством; без проверки WAN → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r131_v6_address_kept_is_left_alone() {
    let (x, _dns) = bound(WanRef::Iface("PPPoE0".into())).await;
    x.on(back()).await;
    assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
    x.isp2(false);
    x.wg.set("nwg2", stub());
    x.on(Event::Wan(WanChange::Up("ISP2".into()))).await;
    assert_eq!(x.sent(), (0, 0), "{:?} {:?}", x.posts(), x.lines());
}

// Упал WAN, через который туннель в «авто» шёл, а другой поднят: адрес возвращается сразу, без DNS и подъёма прежнего.
// Прошивка могла ещё не дойти до пира — на месте и наш адрес. Мутации: `Down` nativewg не разбирается; повтор только
// при потерянном адресе → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q4_v6_address_moves_to_other_wan() {
    for now in [cut(), stub(), vec![live(V6_EP, true)]] {
        let (x, dns) = bound(WanRef::Auto).await;
        x.isp2(false);
        x.wg.set("nwg2", now.clone());
        dns.set(Err("SERVFAIL"));
        x.on(Event::Wan(WanChange::Down("PPPoE0".into()))).await;
        assert_eq!(x.lines(), [ours()], "{now:?}");
        assert!(x.batch_text().contains("\"connect\""), "{}", x.batch_text());
        assert_eq!((x.reason(), x.mem().active_wan.as_deref()), (None, Some("ISP2")));
    }
}

// Упал чужой WAN или тот, к которому туннель привязан, — роутеру ничего. Мутации: без сверки с активным; привязка — как
// «авто» → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_q4_v6_other_or_bound_wan_down_is_left_alone() {
    for (wan, fell) in [(WanRef::Auto, "ISP2"), (WanRef::Iface("PPPoE0".into()), "PPPoE0")] {
        let (x, _dns) = bound(wan).await;
        if fell == "PPPoE0" {
            x.isp2(false);
        }
        x.wg.set("nwg2", stub());
        x.on(Event::Wan(WanChange::Down(fell.into()))).await;
        assert_eq!((x.sent(), x.reason()), ((0, 0), None), "{fell}: {:?} {:?}", x.posts(), x.lines());
    }
}
