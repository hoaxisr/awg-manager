//! Чья строка маршрута до сервера и знает ли о ней запись (R131): WAN или родитель сменил имя устройства, ядро упало
//! между командой и записью.

use super::*;
use super::super::path::into_parent;

const EP: &str = "192.0.2.1";

/// Путь до сервера: WAN или родитель под устройством `.1`.
#[derive(Debug, Clone, Copy)]
enum Way {
    Wan(&'static str),
    Parent(&'static str),
}

fn pid() -> TunnelId {
    "t-bbbbbb".parse().unwrap()
}

fn second() -> TunnelId {
    "t-cccccc".parse().unwrap()
}

impl Way {
    fn route(self) -> EndpointRoute {
        match self {
            Way::Wan(dev) => EndpointRoute { dev: dev.into(), wan: Some("PPPoE0".into()), ..route(EP) },
            Way::Parent(dev) => EndpointRoute { dev: dev.into(), wan: None, guard: true, parent: Some(pid()), ..route(EP) },
        }
    }

    fn dev(self) -> &'static str {
        match self {
            Way::Wan(d) | Way::Parent(d) => d,
        }
    }

    async fn put(self, x: &Fx, id: &TunnelId) -> Result<(), Reason> {
        let op = Op::new(&x.w, id);
        match self {
            Way::Wan(dev) => through_wan(&op, EP.parse().unwrap(), Some(WanDev { id: "PPPoE0", dev, src: None }), "opkgtun3").await,
            Way::Parent(dev) => into_parent(&op, EP.parse().unwrap(), ParentDev { id: &pid(), dev }, async { Ok(()) }).await,
        }
    }
}

/// Туннель и второй на том же сервере; `was` — записанный путь обоих.
async fn two(was: Option<Way>) -> Fx {
    let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
    x.gw();
    x.owned(move |d, id| {
        record::create(d, second(), sample("second"), None, 1)?;
        record::set_endpoint_route(d, id, was.map(Way::route))?;
        record::set_endpoint_route(d, &second(), was.map(Way::route))
    })
    .await;
    x
}

fn held(x: &Fx, id: &TunnelId) -> Option<EndpointRoute> {
    x.w.store.get().tunnels.get(id).unwrap().endpoint_route().cloned()
}

const MOVES: [(Way, Way); 2] = [(Way::Wan("ppp0"), Way::Wan("ppp1")), (Way::Parent("opkgtun4"), Way::Parent("opkgtun9"))];

// Имя устройства сменилось: первый переставляет общую строку, второму она не помеха; первый остановлен, второй — раньше
// своей перестановки: строка снимается там, где стоит. Мутации: сверять одно устройство → `Conflict`; второму новое имя
// не записать → `route del` по старому → красный.
#[tokio::test]
async fn tunnels_r131_shared_route_follows_renamed_device() {
    for (was, now) in MOVES {
        let x = two(Some(was)).await;
        assert_eq!(now.put(&x, &x.id).await, Ok(()), "{now:?}");
        assert_eq!(held(&x, &second()), Some(now.route()), "{now:?}");
        assert_eq!(now.put(&x, &second()).await, Ok(()), "{now:?}");

        let x = two(Some(was)).await;
        assert_eq!(now.put(&x, &x.id).await, Ok(()), "{now:?}");
        let del = ip(&format!("route del {EP}/32 dev {} proto boot", now.dev()));
        release_route(&Op::new(&x.w, &x.id)).await.unwrap();
        assert!(!x.lines().contains(&del), "{now:?}: {:?}", x.lines());
        release_route(&Op::new(&x.w, &second())).await.unwrap();
        assert!(x.lines().contains(&del), "{now:?}: {:?}", x.lines());
    }
}

// Ядро падает на самой постановке: строка уже в записи, и следующий старт её снимет, даже если адрес сервера сменился.
// Мутация: запись после команды → в миг команды её нет, красный.
#[tokio::test]
async fn tunnels_r131_route_is_recorded_before_it_is_set() {
    for (was, now) in MOVES {
        for was in [None, Some(was)] {
            let x = two(was).await;
            let (store, id, seen) = (x.w.store.clone(), x.id.clone(), Arc::new(Mutex::new(None)));
            let at = seen.clone();
            let look = move || *at.lock().unwrap() = store.get().tunnels.get(&id).unwrap().endpoint_route().cloned();
            x.rec.rule(&format!("route replace {EP}/32"), Run::Call(Box::new(look)));
            assert_eq!(now.put(&x, &x.id).await, Ok(()), "{now:?}");
            assert_eq!(*seen.lock().unwrap(), Some(now.route()), "{was:?} → {now:?}");
        }
    }
}

// Строка не встала — запись о ней не остаётся, прежняя в родителя цела; пути нет вовсе — на флеш не пишем. Мутации: не
// откатить / записать до проверки пути → красный.
#[tokio::test]
async fn tunnels_r131_refused_route_leaves_no_record() {
    for (was, now) in MOVES {
        for was in [None, Some(was)] {
            let x = two(was).await;
            x.rec.rule(&format!("route replace {EP}/32"), Run::Fail);
            assert!(now.put(&x, &x.id).await.is_err(), "{now:?}");
            let kept = was.filter(|w| matches!(w, Way::Parent(_)));
            assert_eq!(held(&x, &x.id), kept.map(Way::route), "{was:?} → {now:?}");
        }
    }
    let x = two(None).await;
    x.rec.unrule("route get");
    let before = x.w.store.get();
    assert!(Way::Wan("ppp0").put(&x, &x.id).await.is_err());
    assert!(Arc::ptr_eq(&before, &x.w.store.get()));
}
