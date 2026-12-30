//! Старт и переезд через родителя (B18): путь до сервера — раньше, чем туннель может что-то послать.

use super::*;

const VIA4: &str = "route replace 192.0.2.1/32 dev opkgtun4";
const GUARD: &str = "route replace unreachable 192.0.2.1/32 metric 4095";

fn pid(n: u8) -> TunnelId {
    format!("t-bbbbb{n}").parse().unwrap()
}

/// Строка маршрута через родителя `n`.
fn via(n: u8) -> EndpointRoute {
    EndpointRoute { dev: format!("opkgtun{n}"), wan: None, guard: true, parent: Some(pid(n)), ..route("192.0.2.1") }
}

impl Fx {
    async fn start_via(&self, n: u8) -> Report<Started> {
        let (id, dev) = (pid(n), format!("opkgtun{n}"));
        super::start(&self.w, &self.id, None, Some(ParentDev { id: &id, dev: &dev }), None, StartMode::Cold).await
    }

    async fn retarget_via(&self, n: u8) -> Report<()> {
        let (id, dev) = (pid(n), format!("opkgtun{n}"));
        super::retarget(&self.w, &self.id, "192.0.2.1:51820".parse().unwrap(), None, Some(ParentDev { id: &id, dev: &dev })).await
    }

    fn at(&self, l: &str) -> usize {
        let rb = self.ribbon();
        rb.iter().position(|x| *x == l).unwrap_or_else(|| panic!("{l}: {rb:#?}"))
    }

    /// Команды маршрутов, без разбора адреса.
    fn routes(&self) -> Vec<String> {
        self.lines().into_iter().filter(|l| l.contains(" route ")).collect()
    }
}

// Поднятое устройство шлёт рукопожатие само (keepalive), не дожидаясь `up` в NDMS: строка в родителя и
// страховка — раньше обоих. Мутация: маршрут после `up` / между `link set up` и `up` → красный.
#[tokio::test]
async fn tunnels_b18_kernel_route_into_parent_before_up() {
    let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
    let r = x.start_via(4).await;
    assert!(matches!(r.result, Ok(Started::Up(Some(_)))), "{:?}", r.result);
    let up = x.at(&ip("link set up dev opkgtun3"));
    assert!(x.at(&ip(VIA4)) < up && x.at(&ip(GUARD)) < up && up < x.at(&s(up_b("OpkgTun3", true))));
    assert_eq!(x.routes().len(), 2, "{:?}", x.lines());
    assert_eq!(x.t().endpoint_route(), Some(&via(4)));
}

// Путь в родителя не встал — отказ ядра на строке или на страховке либо адрес держит другой туннель: туннель
// не поднят, причина — маршрут, строки неудавшегося старта нет ни в ядре, ни в записи. Мутация: сначала `up` /
// откат строку не снимает / строка записана лишь вместе со страховкой → красный.
#[tokio::test]
async fn tunnels_b18_kernel_not_raised_without_route_into_parent() {
    for case in ["строка", "страховка", "занят"] {
        let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
        match case {
            "строка" => x.rec.rule(VIA4, Run::FailWith("RTNETLINK answers: Network is down")),
            "страховка" => x.rec.rule(GUARD, Run::Fail),
            _ => {
                x.owned(|d, _| {
                    record::create(d, pid(6), sample("other"), None, 1)?;
                    record::set_endpoint_route(d, &pid(6), Some(route("192.0.2.1")))
                })
                .await
            }
        }
        let r = x.start_via(4).await;
        assert!(matches!(&r.result, Err(Reason::Kernel(m)) if m.contains("нет маршрута до endpoint")), "{case}: {:?}", r.result);
        assert_eq!(r.sent.updown, None, "{case}");
        assert!(!x.lines().contains(&ip("link set up dev opkgtun3")), "{case}: {:?}", x.lines());
        assert_ne!(x.kind("opkgtun3"), DevKind::Amneziawg, "{case}");
        assert_eq!(x.t().endpoint_route(), None, "{case}");
        let gone = x.lines().contains(&ip("route del 192.0.2.1/32 dev opkgtun4 proto boot"));
        assert_eq!(gone, case == "страховка", "{case}: {:?}", x.lines());
    }
}

// Путь в родителя встал, а сам туннель — нет: устройство не поднялось либо NDMS отверг `up`. Строка и страховка
// ушли вместе с туннелем. Мутация: откат строку не снимает → красный.
#[tokio::test]
async fn tunnels_b18_kernel_failed_up_takes_route_away() {
    for case in ["устройство", "запись"] {
        let x = linked(tun_with(|_| {}), LABEL, "disabled", None).await;
        if case == "устройство" {
            x.rec.rule("link set up", Run::Fail);
        } else {
            x.f.rule("\"up\":true", Reply::Status("nope"));
        }
        assert!(x.start_via(4).await.result.is_err(), "{case}");
        let undone = [ip("route del 192.0.2.1/32 dev opkgtun4 proto boot"), ip("route del unreachable 192.0.2.1/32 metric 4095")];
        assert!(x.lines().contains(&ip(VIA4)) && undone.iter().all(|l| x.lines().contains(l)), "{case}: {:#?}", x.lines());
        assert_eq!(x.t().endpoint_route(), None, "{case}");
    }
}

// Переезд работающего от родителя к родителю: прежние строка и страховка не снимаются — иначе между командами
// или при отказе пакеты ушли бы мимо обоих. Отказ — в записи прежний. На WAN страховка мешала бы: снимается.
// Мутация: прежняя строка снимается / остаётся и при переезде на WAN → красный.
#[tokio::test]
async fn tunnels_b18_kernel_move_between_parents_never_bare() {
    let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
    x.owned(|d, id| record::set_endpoint_route(d, id, Some(via(4)))).await;
    x.rec.rule("route replace 192.0.2.1/32 dev opkgtun5", Run::Fail);
    assert!(x.retarget_via(5).await.result.is_err());
    assert_eq!(x.t().endpoint_route(), Some(&via(4)));
    x.rec.unrule("route replace 192.0.2.1/32 dev opkgtun5");
    assert_eq!(x.retarget_via(5).await.result, Ok(()));
    assert!(!x.lines().iter().any(|l| l.contains("route del")), "{:?}", x.lines());
    assert_eq!(x.t().endpoint_route(), Some(&via(5)));
    x.gw();
    let r = super::retarget(&x.w, &x.id, "192.0.2.1:51820".parse().unwrap(), Some(WAN), None).await;
    assert_eq!(r.result, Ok(()));
    for l in ["route del 192.0.2.1/32 dev opkgtun5 proto boot", "route del unreachable 192.0.2.1/32 metric 4095"] {
        assert!(x.lines().contains(&ip(l)), "{:?}", x.lines());
    }
}

const NEW: &str = "192.0.2.77:51820";
const NEW_VIA4: &str = "route replace 192.0.2.77/32 dev opkgtun4";
const NEW_GUARD: &str = "route replace unreachable 192.0.2.77/32 metric 4095";

/// Новый адрес сервера работающему через родителя 4 — перенацеливанием или приёмом (`syncconf`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Send {
    Retarget,
    Adopt,
}

impl Send {
    /// Команда, отдающая адрес пиру.
    fn verb(self) -> &'static str {
        match self {
            Send::Retarget => "peer",
            Send::Adopt => "syncconf",
        }
    }

    async fn go(self, x: &Fx) -> Result<(), Reason> {
        let (id, ep) = (pid(4), NEW.parse().unwrap());
        let p = Some(ParentDev { id: &id, dev: "opkgtun4" });
        match self {
            Send::Retarget => super::retarget(&x.w, &x.id, ep, None, p).await.result,
            Send::Adopt => {
                let name = x.t().peer().endpoint.clone();
                super::start(&x.w, &x.id, None, p, Some((&name, ep)), StartMode::Adopt).await.result.map(drop)
            }
        }
    }
}

async fn runs_via4() -> Fx {
    let x = linked(tun_with(|_| {}), LABEL, "running", Some("amneziawg")).await;
    x.owned(|d, id| record::set_endpoint_route(d, id, Some(via(4)))).await;
    x
}

// Новый адрес сервера: сначала строка в родителя и страховка, потом адрес пиру, прежние снимаются последними —
// пакеты ни миг не идут мимо родителя. Мутация: адрес пиру раньше строки / прежняя снята до него → красный.
#[tokio::test]
async fn tunnels_b18_kernel_new_address_goes_after_its_route() {
    for send in [Send::Retarget, Send::Adopt] {
        let x = runs_via4().await;
        assert_eq!(send.go(&x).await, Ok(()), "{send:?}");
        let at = |s: &str| x.lines().iter().position(|l| l.contains(s)).unwrap_or_else(|| panic!("{send:?} {s}: {:#?}", x.lines()));
        let order = [NEW_VIA4, NEW_GUARD, send.verb(), "route del 192.0.2.1/32", "route del unreachable 192.0.2.1/32"].map(at);
        assert!(order.is_sorted(), "{send:?}: {:#?}", x.lines());
        let new = EndpointRoute { ip: "192.0.2.77".parse().unwrap(), ..via(4) };
        assert_eq!(x.t().endpoint_route(), Some(&new), "{send:?}");
    }
}

// Путь к новому адресу не встал — его держит другой туннель через WAN, ядро отвергло строку или страховку — либо
// адрес не взяло само устройство: туннель работает на прежнем, его строка и страховка на месте, своих следов у
// нового адреса нет. Мутация: адрес пиру раньше строки / прежняя снята при отказе / новая оставлена → красный.
#[tokio::test]
async fn tunnels_b18_kernel_refused_address_leaves_old_path() {
    for send in [Send::Retarget, Send::Adopt] {
        for case in ["занят", "строка", "страховка", "пир"] {
            let x = runs_via4().await;
            match case {
                "занят" => {
                    x.owned(|d, _| {
                        record::create(d, pid(6), sample("other"), None, 1)?;
                        record::set_endpoint_route(d, &pid(6), Some(route("192.0.2.77")))
                    })
                    .await
                }
                "строка" => x.rec.rule(NEW_VIA4, Run::Fail),
                "страховка" => x.rec.rule(NEW_GUARD, Run::Fail),
                _ => x.rec.rule(send.verb(), Run::Fail),
            }
            let r = send.go(&x).await;
            assert!(matches!(r, Err(Reason::Kernel(_))), "{send:?} {case}: {r:?}");
            assert_eq!(x.lines().iter().any(|l| l.contains(send.verb())), case == "пир", "{send:?} {case}: {:#?}", x.lines());
            assert_eq!(x.t().endpoint_route(), Some(&via(4)), "{send:?} {case}");
            let dels: Vec<String> = x.lines().into_iter().filter(|l| l.contains("route del")).collect();
            let undone = [ip("route del 192.0.2.77/32 dev opkgtun4 proto boot"), ip("route del unreachable 192.0.2.77/32 metric 4095")];
            assert_eq!(dels, if ["страховка", "пир"].contains(&case) { undone.to_vec() } else { vec![] }, "{send:?} {case}");
        }
    }
}
