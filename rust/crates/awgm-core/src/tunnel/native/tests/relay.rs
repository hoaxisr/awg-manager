//! Пир через локальное реле: что уходит в NDMS и когда встаёт маршрут до сервера (B30–B34, B36, B45а).

use super::*;

const PORT: u16 = 13255;
const LOCAL: &str = "127.0.0.1:13255";
const SERVER: &str = "192.0.2.1";

fn relayed() -> TunnelCreate {
    tun_with(|c| c.relay_port = Some(PORT))
}

fn route_get(x: &Fx) {
    x.rec.rule("route get", Run::Ok("192.0.2.1 via 10.1.1.1 dev ppp0 src 10.1.1.2"));
}

fn replaced() -> String {
    format!("{IP} route replace {SERVER}/32 via 10.1.1.1 dev ppp0")
}

fn deleted() -> String {
    format!("{IP} route del {SERVER}/32 dev ppp0 proto boot")
}

// Импорт и старт отдают NDMS адрес реле, привязка — как у любого nativewg; сервера там нет, `wg set` — тоже. Маршрут
// до сервера встаёт раньше `up`. Мутация: адрес сервера в импорте или в старте / без `connect` / без маршрута / маршрут после
// батча / `wg set` → красный.
#[tokio::test]
async fn tunnels_b30_peer_goes_to_relay_and_route_precedes_up() {
    let x = fresh(relayed()).await;
    // POST, ушедшие к моменту `route replace`; `route get` — раньше него.
    let at_route = Arc::new(std::sync::Mutex::new(None));
    let (seen, f) = (at_route.clone(), x.f.clone());
    x.rec.rule("route replace", Run::Call(Box::new(move || *seen.lock().unwrap() = Some(f.posts()))));
    route_get(&x);
    assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
    assert!(imported_conf(&x).contains(&format!("Endpoint = {LOCAL}\n")), "{}", imported_conf(&x));
    let peer: Vec<Value> = start_batch(&x).into_iter().filter(|c| c.to_string().contains(r#""peer""#)).collect();
    assert_eq!(
        peer,
        [
            peer_b(json!({"key": KEY, "no": true})),
            peer_b(json!({"key": KEY, "endpoint": {"address": LOCAL}})),
            peer_b(json!({"key": KEY, "connect": true})),
        ]
    );
    assert!(x.posts().iter().all(|p| !p.to_string().contains(SERVER)), "{:?}", x.posts());
    assert_eq!(x.rec.lines(), [format!("{IP} route get {SERVER} oif ppp0"), replaced()]);
    let before = at_route.lock().unwrap().take().expect("маршрута нет");
    assert!(!ups_of(&before).contains(&true), "{before:?}");
    assert_eq!(x.t().endpoint_route().map(|r| r.ip), Some(ip(SERVER)));
}

// Маршрут не встал — интерфейс не поднимается. Мутация: отказ маршрута не держит старт → красный.
#[tokio::test]
async fn tunnels_b33_no_route_no_up() {
    let x = linked(relayed(), LABEL, "disabled").await;
    route_get(&x);
    x.rec.rule("route replace", Run::Fail);
    assert!(matches!(x.start(None).await.result, Err(Reason::Kernel(_))));
    assert_eq!(x.posts(), Vec::<Value>::new());
}

// Маршрут снимают «Стоп» и удаление — и без записи на роутере, и когда снос заметил старт; снос не нами — тоже. Мутация: не снимать в любом из них
// → красный.
#[tokio::test]
async fn tunnels_b34_route_is_released() {
    for (how, there) in [("стоп", true), ("стоп", false), ("удаление", true), ("удаление", false), ("снос", false), ("старт", false)] {
        let x = linked(relayed(), LABEL, "disabled").await;
        route_get(&x);
        assert!(matches!(x.start(None).await.result, Ok(Started::Up(Some(_)))));
        if !there {
            x.f.drop_iface(N);
        }
        let r = match how {
            "стоп" => stop(&x.w, &x.id).await,
            "старт" => {
                assert_eq!(x.start(None).await.result, Err(Reason::RemovedExternally));
                stop(&x.w, &x.id).await
            }
            "удаление" => remove(&x.w, &x.id).await,
            _ => forget_link(&x.w, &x.id, N).await,
        };
        assert_eq!(r.result, Ok(()), "{how} {there}");
        assert_eq!(x.rec.lines().last(), Some(&deleted()), "{how} {there}");
        assert_eq!(x.t().endpoint_route(), None, "{how} {there}");
    }
}

// Имя без A-записи: движок IPv6 не умеет. Мутация: IPv6 принят → красный.
#[tokio::test]
async fn tunnels_b42_name_without_v4_never_starts() {
    let mut x = linked(tun_with(|c| (c.relay_port, c.peer.endpoint) = (Some(PORT), format!("{HOST}:4500"))), LABEL, "disabled").await;
    x.dns(&[(HOST, Ok(vec![ip("2001:db8::1")]))]);
    assert_eq!(x.start(None).await.result, Err(Reason::Dns("у сервера нет IPv4-адреса".into())));
    assert_eq!((x.posts(), x.rec.lines()), (vec![], vec![]));
}
