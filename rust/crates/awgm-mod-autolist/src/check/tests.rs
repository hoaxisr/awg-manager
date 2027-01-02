use std::collections::VecDeque;
use std::net::SocketAddr;
use std::sync::Mutex;

use awgm_devkit::TmpDir;
use awgm_devkit::fetch::{FakeReply, FetchServer};
use awgm_net::{build_dns_reply, serve_dns};
use awgm_proto::fetch::exit as code;
use awgm_proto::policies::Policy;
use serde_json::{Value, json};
use tokio::net::UdpSocket;

use super::*;
use crate::capture::Cause;
use crate::domain::Domain;
use crate::shoes::Shoes;

const SITE: &str = "198.20.0.24";
const DEVICE: Mac = [2, 0, 0, 0, 0, 1];

fn suspect(address: &str) -> Suspect {
    Suspect {
        domain: Domain::parse("forum.example.com").unwrap(),
        cause: Cause::Silent,
        address: address.parse().unwrap(),
        device: DEVICE,
        bridge: "Bridge0".into(),
        by_router: true,
    }
}

/// Ответ `awgm-fetch`: сайт напрямую, заведомо рабочий сайт, сайт через выход — по порядку, дальше закрыт.
struct Net<'a> {
    dns: &'a [&'a str],
    direct: &'a [FakeReply],
    known: FakeReply,
    exit: FakeReply,
}

fn open() -> FakeReply {
    FakeReply::ok(200, "да")
}

fn shut() -> FakeReply {
    FakeReply::refused(code::DOWNLOAD, "соединение сброшено")
}

/// Закрытый сайт при исправном интернете и выходе.
fn closed() -> Net<'static> {
    Net { dns: &[SITE], direct: &[], known: open(), exit: open() }
}

/// Вердикт и запросы: адрес и порт входа у каждого.
async fn ask(s: &Suspect, own: &[&str], net: Net<'_>) -> (Verdict, Vec<Value>) {
    let d = TmpDir::new("check");
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let dns: SocketAddr = udp.local_addr().unwrap();
    let ips: Vec<IpAddr> = net.dns.iter().map(|a| a.parse().unwrap()).collect();
    let server = tokio::spawn(serve_dns(udp, move |q| build_dns_reply(q, 0, false, &ips)));
    let direct = Mutex::new(net.direct.iter().cloned().collect::<VecDeque<_>>());
    let fetch = FetchServer::start(&d, move |req| match (&req["url"], &req["socksPort"]) {
        (Value::String(url), _) if url == KNOWN => net.known.clone(),
        (_, Value::Null) => direct.lock().unwrap().pop_front().unwrap_or_else(shut),
        _ => net.exit.clone(),
    });
    let mut entry = crate::shoes::tests::entry();
    entry["dns"] = json!(dns.to_string());
    let Shoes::Ready(exit) = crate::shoes::tests::shoes(entry) else { panic!("готов") };
    let own: Vec<IpAddr> = own.iter().map(|a| a.parse().unwrap()).collect();
    let got = site(&FetchClient::new(Some(fetch.script.clone()), None), &exit, s, &own).await;
    server.abort();
    (got, fetch.calls())
}

// B10. Мутации: другой адрес у прямого запроса; выход спрошен по адресу, а не по домену; второго прямого запроса нет;
// заведомо рабочий сайт не спрошен → красный.
#[tokio::test]
async fn check_b10_a_closed_site_opens_through_the_exit() {
    let (got, calls) = ask(&suspect(SITE), &[], closed()).await;
    assert!(matches!(got, Verdict::Found { address, .. } if address.to_string() == SITE), "{got:?}");
    let asked: Vec<Value> = calls.iter().map(|c| json!([c["url"], c["address"], c["socksPort"]])).collect();
    let site = "https://forum.example.com/";
    assert_eq!(asked, [json!([site, SITE, null]), json!([KNOWN, null, null]), json!([site, SITE, null]), json!([site, null, 41080])]);
    assert!(calls.iter().all(|c| c["timeoutSec"] == 5 && c["max"] == 262_144 && c["method"] == "GET"), "{calls:?}");
}

// B10. Мутации: любая строка классификации наоборот; при молчащем интернете — находка → красный.
#[tokio::test]
async fn check_b10_everything_else_is_not_a_find() {
    let tls = |why| FakeReply::refused(code::TLS, why);
    for (what, net, want) in [
        ("открывается", Net { direct: &[FakeReply::ok(403, "")], ..closed() }, Verdict::Opens),
        ("большая страница", Net { direct: &[FakeReply::refused(code::DOWNLOAD, TOO_LARGE)], ..closed() }, Verdict::Opens),
        ("открылся со второго раза", Net { direct: &[shut(), open()], ..closed() }, Verdict::Opens),
        ("нет дороги", Net { direct: &[FakeReply::refused(code::DOWNLOAD, NO_ROUTE)], ..closed() }, Verdict::Unclear),
        ("часы отстают", Net { direct: &[tls(CERT_NOT_YET_VALID)], ..closed() }, Verdict::Unclear),
        ("интернета нет", Net { known: shut(), ..closed() }, Verdict::Unclear),
        ("не открывается и там", Net { exit: shut(), ..closed() }, Verdict::Dead),
        ("вход молчит", Net { exit: FakeReply::refused(code::SOCKS, "вход не отвечает"), ..closed() }, Verdict::Unclear),
    ] {
        assert_eq!(ask(&suspect(SITE), &[], net).await.0, want, "{what}");
    }
    let (got, _) = ask(&suspect(SITE), &[], Net { direct: &[tls("чужой сертификат"), tls("чужой сертификат")], ..closed() }).await;
    assert!(matches!(got, Verdict::Found { .. }), "подменённый сайт — закрытый: {got:?}");
}

// B10: страница за перенаправлением — внутри домена. Мутации: перенаправление — уже ответ; выполняется и на чужой
// адрес; кругов без предела → красный.
#[tokio::test]
async fn check_b10_follows_the_site_but_not_away_from_it() {
    let moved = |to: &str| FakeReply::with_headers(302, json!({"location": to}), "");
    let urls = |calls: &[Value]| calls.iter().map(|c| c["url"].as_str().unwrap().to_owned()).collect::<Vec<_>>();
    let home = "https://forum.example.com";
    for to in ["/ru/", "https://forum.example.com/ru/"] {
        let (got, calls) = ask(&suspect(SITE), &[], Net { direct: &[moved(to)], ..closed() }).await;
        assert!(matches!(got, Verdict::Found { .. }), "{to}: {got:?}");
        assert_eq!(urls(&calls)[..2], [format!("{home}/"), format!("{home}/ru/")]);
        assert_eq!(calls[1]["address"], SITE);
    }
    let long = format!("/{}", "a".repeat(3000));
    for to in ["https://192.168.1.1/", "//192.168.1.1/", "https://forum.example.com.evil.example.net/", "http://forum.example.com/", "ru", &long] {
        let (got, calls) = ask(&suspect(SITE), &[], Net { direct: &[moved(to)], ..closed() }).await;
        assert_eq!((got, calls.len()), (Verdict::Opens, 1), "{to}");
    }
    let (got, calls) = ask(&suspect(SITE), &[], Net { direct: &[moved("/"), moved("/"), moved("/"), moved("/")], ..closed() }).await;
    assert_eq!((got, calls.len()), (Verdict::Opens, 4));
}

// B10, B11. Мутации: адрес не сверен с домашними или своими; подменный адрес не узнан; при IPv6 у сайта с IPv4
// проверяется IPv6 → красный.
#[tokio::test]
async fn check_b11_asks_nobody_at_home_and_nothing_already_ruled() {
    for (address, own) in [("192.168.1.10", &[][..]), ("100.64.3.1", &[]), (SITE, &[SITE]), ("fd00::1", &[])] {
        let dns: &[&str] = if address.contains(':') { &[] } else { &[SITE] };
        assert_eq!(ask(&suspect(address), own, Net { dns, ..closed() }).await, (Verdict::Unclear, vec![]), "{address}");
    }
    let ruled = Net { dns: &["198.18.0.9"], ..closed() };
    assert_eq!(ask(&suspect(SITE), &[], ruled).await, (Verdict::Ruled, vec![]));

    let (got, calls) = ask(&suspect("2606:4700::24"), &[], closed()).await;
    assert!(matches!(got, Verdict::Found { address, .. } if address.to_string() == SITE), "{got:?}");
    assert_eq!(calls[0]["address"], SITE);
    let (got, _) = ask(&suspect("2606:4700::24"), &[], Net { dns: &[], ..closed() }).await;
    assert!(matches!(got, Verdict::Found { address, .. } if address.is_ipv6()), "{got:?}");
}

// B11. Мутации: MAC с учётом регистра; сегмент не сверен → красный.
#[test]
fn check_b11_policy_by_device_or_by_its_network() {
    let of = |devices: &[&str], segments: &[&str]| {
        let all = |list: &[&str]| list.iter().map(|s| (*s).to_owned()).collect();
        let policy = Policy {
            name: "Policy0".into(),
            title: String::new(),
            standard: true,
            standalone: false,
            rev: String::new(),
            exits: vec![],
            devices: all(devices),
            segments: all(segments),
        };
        Routed::from(Policies { policies: vec![policy], connections: vec![] }).has(&suspect(SITE))
    };
    assert!(of(&["02:00:00:00:00:01"], &[]) && of(&[], &["Bridge0"]));
    assert!(!of(&["02:00:00:00:00:02"], &["Bridge1"]));
}
