use super::*;
use std::collections::HashMap;
use std::sync::Mutex;

use awgm_devkit::rig::Rig;
use awgm_net::{build_records_reply, serve_dns};
use serde_json::{Value, json};
use tokio::net::UdpSocket;

use crate::fixtures::router;
use crate::run;

const PTR: u16 = 12;
const TXT: u16 = 16;

/// Ответ на один вопрос: код и записи; `None` — молчание.
type Answer = Option<(u16, Vec<(u16, Vec<u8>)>)>;

fn texts(list: &[&str]) -> Answer {
    Some((0, list.iter().map(|t| (TXT, [&[t.len() as u8], t.as_bytes()].concat())).collect()))
}

fn host(labels: &[&str]) -> Answer {
    let name = labels.iter().flat_map(|l| [&[l.len() as u8], l.as_bytes()].concat()).chain([0]).collect();
    Some((0, vec![(PTR, name)]))
}

/// Имя из вопроса.
fn asked(q: &[u8]) -> String {
    let (mut out, mut pos) = (Vec::new(), 12);
    while q[pos] != 0 {
        let end = pos + 1 + usize::from(q[pos]);
        out.push(std::str::from_utf8(&q[pos + 1..end]).unwrap());
        pos = end;
    }
    out.join(".")
}

type Seen = Arc<Mutex<Vec<String>>>;

/// DNS с этими ответами; на прочие имена — NXDOMAIN. Возврат — адрес и спрошенные имена.
async fn dns(answers: Vec<(&'static str, Answer)>) -> (SocketAddr, Seen) {
    let udp = UdpSocket::bind("127.0.0.1:0").await.unwrap();
    let (addr, seen) = (udp.local_addr().unwrap(), Seen::default());
    let (answers, log): (HashMap<_, _>, _) = (answers.into_iter().collect(), seen.clone());
    tokio::spawn(serve_dns(udp, move |q| {
        let name = asked(q);
        let answer = answers.get(name.as_str()).cloned().unwrap_or(Some((3, Vec::new())));
        log.lock().unwrap().push(name);
        // Молчание: пакет, который ответом на вопрос не считается.
        answer.map_or(Vec::new(), |(rcode, records)| build_records_reply(q, rcode, false, &records))
    }));
    (addr, seen)
}

async fn found(ip: &str, answers: Vec<(&'static str, Answer)>) -> Result<Value, (u16, String)> {
    let got = ask(ip.parse().unwrap(), dns(answers).await.0, Instant::now() + Duration::from_millis(300)).await;
    got.map(|f| serde_json::to_value(f).unwrap()).map_err(|Fail(status, body)| (status.as_u16(), body.code))
}

const REV: &str = "34.216.184.93.in-addr.arpa";
const ORIGIN: &str = "34.216.184.93.origin.asn.cymru.com";
const AS: &str = "AS64500.asn.cymru.com";
const SERVFAIL: Answer = Some((2, Vec::new()));

// Мутации: самая узкая подсеть не выбрана; второй номер AS; страна названия осталась; код страны строчными → красный.
#[tokio::test]
async fn both_answers_make_one() {
    let answers = vec![
        (REV, host(&["server", "example", "net"])),
        (ORIGIN, texts(&["64999 | 93.184.0.0/16 | US | arin | 2001-01-01", "64500 64501 | 93.184.216.0/24 | nl | ripencc | 2010-01-01"])),
        (AS, texts(&["64500 | NL | ripencc | 2010-01-01 | EXAMPLE-NET - Example Hosting B.V., NL"])),
    ];
    assert_eq!(found("93.184.216.34", answers).await.unwrap(), json!({
        "name": "server.example.net", "owner": "EXAMPLE-NET, Example Hosting B.V. (AS64500)", "country": "NL", "net": "93.184.216.0/24",
    }));
}

#[tokio::test]
async fn v6_asks_its_own_zones() {
    let (addr, seen) = dns(Vec::new()).await;
    ask("2606:4700::1111".parse().unwrap(), addr, Instant::now() + BOUND).await.unwrap();
    let back = "1.1.1.1.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.0.7.4.6.0.6.2";
    let mut names = seen.lock().unwrap().clone();
    names.sort();
    assert_eq!(names, [format!("{back}.ip6.arpa"), format!("{back}.origin6.asn.cymru.com")]);
}

// Мутации: NXDOMAIN — отказ; отказ одного — отказ всего; молчание обоих или «нет» рядом с отказом — `{}`; без названия
// сети номер потерян; страна названия не взята, когда у подсети её нет → красный.
#[tokio::test]
async fn part_of_the_answer_is_an_answer() {
    let (name, origin) = (host(&["h", "example"]), texts(&["64500 | 93.184.216.0/24 |  | x | "]));
    let unavailable = Err((502, "connections.whois_unavailable".to_owned()));
    for (answers, want) in [
        (vec![], Ok(json!({}))),
        (vec![(REV, name.clone()), (ORIGIN, SERVFAIL)], Ok(json!({"name": "h.example"}))),
        (vec![(REV, name), (ORIGIN, None)], Ok(json!({"name": "h.example"}))),
        (vec![(REV, SERVFAIL), (ORIGIN, origin.clone())], Ok(json!({"owner": "AS64500", "net": "93.184.216.0/24"}))),
        (vec![(ORIGIN, origin.clone()), (AS, SERVFAIL)], Ok(json!({"owner": "AS64500", "net": "93.184.216.0/24"}))),
        (vec![(ORIGIN, origin), (AS, texts(&["64500 | DE | x"]))], Ok(json!({"owner": "AS64500", "country": "DE", "net": "93.184.216.0/24"}))),
        (vec![(ORIGIN, texts(&["мусор", "0 | 93.184.216.0/24 | NL", ""]))], Ok(json!({}))),
        (vec![(REV, SERVFAIL), (ORIGIN, SERVFAIL)], unavailable.clone()),
        (vec![(ORIGIN, SERVFAIL)], unavailable.clone()),
        (vec![(REV, None)], unavailable.clone()),
    ] {
        assert_eq!(found("93.184.216.34", answers.clone()).await, want, "{answers:?}");
    }
}

// Мутации: предел длины снят; управляющие знаки остались; название из одной страны → красный.
#[test]
fn owner_is_short_and_printable() {
    let named = |name: &str| owner(64500, &format!("64500 | NL | x | y | {name}"));
    assert_eq!(named("ONE, NL"), "ONE (AS64500)");
    assert_eq!(named("Two, Inc."), "Two, Inc. (AS64500)");
    assert_eq!(named("A\u{1b}[31m\nB"), "A[31mB (AS64500)");
    assert_eq!(named(""), "AS64500");
    assert_eq!(named(&"я".repeat(5000)).chars().count(), NAME_MAX + " (AS64500)".len());
}

// Ручка. Мутации: проверка адреса снята; вложенный в IPv6 адрес спрошен как IPv6; без `ip` или с незнакомым параметром — не отказ → красный.
#[tokio::test]
async fn only_an_address_of_the_internet_is_asked_about() {
    let h = Rig::new("whois", "connections").await;
    let (addr, seen) = dns(vec![(REV, host(&["h", "example"]))]).await;
    let system = crate::keeper::System { dns: addr, ..router(&h.d, "") };
    let _m = h.started(|get, stop| run(get, stop, system)).await;
    let ask = async |raw: &str| h.call("GET", &format!("/api/m/connections/whois{raw}"), "").await;
    for bad in ["?ip=192.168.1.1", "?ip=198.18.0.5", "?ip=203.0.113.5", "?ip=fc00::1", "?ip=::ffff:10.0.0.1", "?ip=example.com", "?ip=", "", "?address=93.184.216.34", "?ip=93.184.216.34&x=1"] {
        let (status, refusal) = ask(bad).await;
        assert_eq!((status, &refusal["code"]), (400, &json!("invalid_body")), "{bad}");
    }
    assert!(seen.lock().unwrap().is_empty(), "{seen:?}");
    assert_eq!(ask("?ip=%3A%3Affff%3A93.184.216.34").await, (200, json!({"name": "h.example"})));
    assert_eq!(h.requests().iter().filter(|r| !["GET /events", "POST /ready"].contains(&r.as_str())).count(), 0);
}
