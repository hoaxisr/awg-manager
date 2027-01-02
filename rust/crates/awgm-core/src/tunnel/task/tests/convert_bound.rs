//! Перевод на средства Keenetic (B52): маршруты, маршруты по доменам и серверы DNS, заведённые на прежнем интерфейсе
//! человеком, переходят на новый. Записи — с роутера, 02.01.2027.

use super::check::secs;
use super::convert::{NEW, OLD, down, kernel_tunnel};
use super::*;

const LISTS: [&str; 4] = ["ip/route", "ipv6/route", "dns-proxy/route", "ip/name-server"];

fn domains(on: &[(&str, &str, bool)]) -> Vec<Value> {
    let of = |(group, interface, off): &(&str, &str, bool)| {
        let mut e = json!({"group": group, "interface": interface, "auto": true, "reject": true, "comment": "c1"});
        if *off {
            e["disable"] = json!(true);
        }
        e
    };
    on.iter().map(of).collect()
}

/// Привязанное к `id` человеком; `future` — поле, которого мы не знаем.
fn theirs(id: &str) -> [Vec<Value>; 4] {
    [
        vec![
            json!({"network": "192.168.77.0", "mask": "255.255.255.0", "interface": id, "auto": true, "metric": 10, "comment": "дача"}),
            json!({"host": "203.0.113.7", "interface": id, "auto": true, "reject": true, "comment": "", "future": {"x": [1]}}),
            json!({"network": "10.5.0.0", "mask": "255.255.0.0", "gateway": "10.99.0.1", "interface": id, "comment": ""}),
        ],
        vec![json!({"prefix": "fd00:77::/64", "interface": id, "auto": true, "comment": "v6"})],
        domains(&[("first", id, false), ("off", id, true), ("last", id, false)]),
        vec![json!({"address": "10.9.9.9", "domain": "", "interface": id}), json!({"address": "1.1.1.1", "domain": "corp.example", "interface": id})],
    ]
}

/// Работающий kernel: в списках роутера — чужое, своё и человека вперемешку.
async fn bound_tunnel(default_route: bool) -> Fx {
    let x = kernel_tunnel("running", Some("amneziawg"), |c| c.default_route = default_route).await;
    x.owned(|d, id| record::set_dns(d, id, vec!["1.1.1.1".parse().unwrap()])).await;
    x.on(Event::Boot).await;
    let [v4, v6, _, dns] = theirs(OLD);
    x.f.bound(|[routes, routes6, by_domain, servers]| {
        routes.push(json!({"network": "192.168.77.0", "mask": "255.255.255.0", "interface": "PPPoE0", "comment": ""}));
        routes.extend(v4);
        routes.push(json!({"default": true, "interface": OLD, "comment": ""}));
        routes6.extend(v6);
        *by_domain = domains(&[("isp", "PPPoE0", false), ("first", OLD, false), ("first", "PPPoE0", false), ("off", OLD, true), ("lte", "UsbLte0", false), ("last", OLD, false)]);
        servers.push(json!({"address": "1.1.1.1", "domain": "", "interface": OLD}));
        servers.extend(dns);
    });
    x.f.clear();
    x
}

fn on(list: &[Value], id: &str) -> Vec<Value> {
    list.iter().filter(|e| e["interface"] == id).cloned().collect()
}

impl Fx {
    /// Номер посылки с этой подстрокой.
    fn nth(&self, pat: &str) -> usize {
        self.posts().iter().position(|p| p.to_string().contains(pat)).unwrap_or_else(|| panic!("{pat}: {:#?}", self.posts()))
    }
}

// Все поля, после разрешений и до `down`; свой DNS и свой маршрут по умолчанию туннель ведёт сам, заведённый человеком —
// переходит; у доменов место прежнее. Мутации: перенос после `down`; поле потеряно; `index` в команде; место — с хвоста
// или без сдвига; свой DNS повторён; `default` при `defaultRoute` повторён / без него потерян → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_bound_follows_with_all_fields_in_place() {
    for own_default in [true, false] {
        let x = bound_tunnel(own_default).await;
        assert_eq!(x.convert().await, Ok(()));
        let [mut v4, v6, by_domain, dns] = theirs(NEW);
        if !own_default {
            v4.push(json!({"default": true, "interface": NEW, "comment": ""}));
        }
        let one = |section: &str, list: &str, all: &[Value]| all.iter().map(|e| json!({section: {list: e}})).collect::<Vec<_>>();
        let by_domain: Vec<Value> = by_domain.iter().map(|e| json!([e])).collect();
        let want = [one("ip", "route", &v4), one("ipv6", "route", &v6), one("dns-proxy", "route", &by_domain), one("ip", "name-server", &dns)].concat();
        let posts = x.posts();
        let at = x.nth("192.168.77.0");
        assert_eq!(posts[at], json!(want), "{own_default}");
        // Последняя встала на место сама.
        let places: Vec<&Value> = posts[at + 1].as_array().unwrap().iter().map(|r| &r["dns-proxy"]["route"]["rule"]["new-index"]).collect();
        assert_eq!(places, ["2", "5"]);
        assert!(x.nth("\"permit\"") < at && posts[at - 1].to_string().contains("\"permit\"") && posts[at + 2] == up_b(OLD, false), "{posts:#?}");
        x.f.bound(|[routes, routes6, all, servers]| {
            assert_eq!((on(routes, NEW), on(routes6, NEW)), (v4, v6));
            assert_eq!(on(routes, "PPPoE0").len(), 1);
            let order = [("isp", "PPPoE0", false), ("first", NEW, false), ("first", "PPPoE0", false), ("off", NEW, true), ("lte", "UsbLte0", false), ("last", NEW, false)];
            assert_eq!(*all, domains(&order));
            assert!(dns.iter().all(|e| servers.contains(e)), "{servers:?}");
            assert!([routes, routes6, all, servers].iter().all(|l| on(l, OLD).is_empty()));
        });
        assert_eq!((x.reason(), x.listed(OLD)), (None, false));
    }
}

// Роутер не взял запись, взял не целиком, не переставил, не отдал список или порядок: перевод отказан и называет, на чём, а
// на роутере всё как было. Мутации: отказ пропущен; новый не снесён; прежний погашен раньше; ответ не сверен; отказ
// внутри ответа 200 — пустой список → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_bound_refused_leaves_all_as_was() {
    let no = || Reply::Status("nope");
    // Принято, но ничего не записано.
    let lost = || Reply::Raw("{}");
    let cases = [
        ("\"metric\"", no(), "статический маршрут 192.168.77.0/24: nope"),
        ("fd00:77::", no(), "статический маршрут fd00:77::/64: nope"),
        ("\"group\":\"off\"", no(), "маршрут по доменам «off»: nope"),
        ("10.9.9.9", no(), "DNS-сервер 10.9.9.9: nope"),
        ("\"new-index\":\"5\"", no(), "маршрут по доменам «off»: nope"),
        ("\"gateway\"", lost(), "статический маршрут 10.5.0.0/16: на новом интерфейсе запись не такая же"),
        ("\"group\":\"last\"", lost(), "маршрут по доменам «last»: на новом интерфейсе запись не такая же"),
    ];
    let refused = r#"{"route":[],"status":[{"status":"error","code":"5046282","message":"unable to resolve interface names."}]}"#;
    let unread = LISTS.map(|l| (l, refused, "unable to resolve interface names."));
    let unordered = r#"{"first":[{"interface":"OpkgTun3"},{"interface":"Wireguard2"}],"other":{"interface":"PPPoE0"}}"#;
    let gets = unread.into_iter().chain([("dns-proxy/route", unordered, "маршрут по доменам «first»: роутер не назвал его место")]);
    let cases = cases.into_iter().map(|(at, r, why)| (at, Some(r), "", why)).chain(gets.map(|(list, body, why)| (list, None, body, why)));
    for (at, reply, body, why) in cases {
        let x = bound_tunnel(true).await;
        let (was, lists) = (x.t(), x.f.bound(|b| b.clone()));
        match reply {
            Some(r) => x.f.rule(at, r),
            None => x.f.get_rule(&format!("/rci/show/rc/{at}"), Reply::Raw(body)),
        }
        let ran = x.lines().len();
        let Err(TunnelError::Failed(e)) = x.convert().await else { panic!("{at}: переведён") };
        assert!(e.to_string().contains(why), "{at}: {e}");
        assert_eq!((x.listed(NEW), x.listed(OLD), x.f.bound(|b| b.clone())), (false, true, lists), "{at}");
        assert!(x.t() == was && x.reason().is_none(), "{at}");
        assert!(x.lines()[ran..].is_empty() && !x.posts().iter().any(|p| *p == up_b(OLD, false)), "{at}: {:?}", x.lines());
    }
}

// Прежний не погас — поставленное уходит вместе с новым. Мутация: новый не снесён → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_bound_removed_when_old_refuses_to_stop() {
    let x = bound_tunnel(true).await;
    let was = x.f.bound(|b| b.clone());
    x.f.rule(&down(), Reply::Status("nope"));
    assert!(x.convert().await.is_err());
    assert!(x.nth("192.168.77.0") < x.nth(&down()[1..]));
    assert_eq!(x.f.bound(|b| b.clone()), was);
}

// Роутер отвечает долго — записи на обоих интерфейсах во флеш не попадают: сохранение ждёт сноса прежнего. Мутация: без
// `hold_for_edit` → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_bound_middle_is_not_saved() {
    let x = bound_tunnel(true).await;
    x.f.rule("192.168.77.0", Reply::Delay(secs(20), Box::new(Reply::Ok)));
    x.f.rule("new-index", Reply::Delay(secs(20), Box::new(Reply::Ok)));
    assert_eq!(x.convert().await, Ok(()));
    assert_saved_after_removal(&x.f, &remove_b(OLD), Duration::ZERO).await;
}
