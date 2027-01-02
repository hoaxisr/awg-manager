//! The router's DNS address led to shoes, over the whole module (B92, B94-B96, B98).

use std::net::{Ipv4Addr, UdpSocket};

use super::*;
use crate::dnsredirect::stand_in::{LEFT, TAKEN_OFF};
use crate::dnsproxy::wire::tests::{query, reply};

const A: &str = "127.0.0.1";
const B: &str = "127.0.0.2";

/// The calls that take the rules off, each `-D` until there is none.
const REMOVED: [&str; 5] = [
    "-S",
    "-D PREROUTING -j AWGM_SHOES_DNS",
    "-D PREROUTING -j AWGM_SHOES_DNS",
    "-F AWGM_SHOES_DNS",
    "-X AWGM_SHOES_DNS",
];

impl Calls for H {
    fn dir(&self) -> &std::path::Path {
        &self.d
    }
}

/// The interface of the module and bridges with these addresses.
fn listed(addresses: &[&str]) -> Value {
    let bridge = |(n, address): (usize, &&str)| awgm_proto::testkit::iface(&format!("Bridge{n}"), "Bridge", "", address, "");
    let mut all = json!(addresses.iter().enumerate().map(bridge).collect::<Vec<_>>());
    all.as_array_mut().expect("a list").push(iface("AWG Manager shoes [awgm:shoes/tun]"));
    all
}

/// The router has these.
pub(super) fn bridges(h: &H, addresses: &[&str]) {
    let all = listed(addresses);
    h.fake.rule("GET", "/ndms/interfaces", 200, all.clone());
    let fake = h.fake.clone();
    h.fake.on("POST", "/ndms/interfaces", move |_| fake.rule("GET", "/ndms/interfaces", 200, all.clone()));
}

/// The bridges change to these, and the module has dealt with it.
async fn moved(h: &H, addresses: &[&str]) {
    bridges(h, addresses);
    changed(h).await;
}

/// The router says that the address of a bridge changed, and the module has dealt with it.
async fn changed(h: &H) {
    h.fake.emit(CoreEvent::IfaceChanged { id: "Bridge0".into(), hook: HookName::IfIpChanged });
    h.events(1).await;
}

/// The two lines of an address, with the port taken from the table.
fn rules(h: &H, address: &str) -> [String; 2] {
    let port = port(h, address);
    ["udp", "tcp"].map(|p| format!("AWGM_SHOES_DNS -p {p} -d {address} --dport 53 -j DNAT --to-destination :{port}"))
}

fn port(h: &H, address: &str) -> u16 {
    let table = h.table();
    let rule = table.iter().find(|l| l.contains(&format!("-d {address} "))).unwrap_or_else(|| panic!("{table:?}"));
    rule.rsplit(':').next().expect("a port").parse().expect("a number")
}

/// The calls that set the rules of this address where there is nothing.
fn set(h: &H, address: &str) -> Vec<String> {
    let mut calls = vec!["-N AWGM_SHOES_DNS".to_owned(), "-F AWGM_SHOES_DNS".to_owned()];
    calls.extend(rules(h, address).map(|r| format!("-A {r}")));
    calls.extend(["-D PREROUTING -j AWGM_SHOES_DNS", "-I PREROUTING 1 -j AWGM_SHOES_DNS"].map(str::to_owned));
    calls
}

async fn redirect(h: &H) -> Value {
    h.get("state").await.1["dnsRedirect"].clone()
}

fn off(reason: &str) -> Value {
    json!({"active": false, "addresses": [], "reason": reason, "ipv6": false})
}

fn on(addresses: &[&str]) -> Value {
    json!({"active": true, "addresses": addresses, "ipv6": false})
}

fn hook(h: &H) -> PathBuf {
    h.path("netfilter.d/50-awgm-shoes-dns.sh")
}

/// A module that serves, with the address `A` led to it. The calls are read.
async fn led() -> (H, Running) {
    let mut h = H::holder().await;
    bridges(&h, &[A]);
    let m = h.started().await;
    h.serving().await;
    assert_eq!(redirect(&h).await, on(&[A]));
    h.calls();
    (h, m)
}

fn without_fake_dns() -> Value {
    let mut without = one_rule();
    without["fakeIp"]["enabled"] = json!(false);
    without
}

/// Ends shoes as a crash does, and waits until the module says so.
async fn crash(h: &mut H) {
    h.events(1).await;
    while h.published.try_recv().is_ok() {}
    let pid = h.starts().pop().expect("a shoes").parse().expect("a pid");
    // SAFETY: the shoes of this test.
    assert_eq!(unsafe { libc::kill(pid, libc::SIGKILL) }, 0);
    h.changed().await;
}

/// A crash after which the next shoes does not answer yet.
async fn crash_and_wait(h: &mut H) {
    std::fs::write(h.path("slow"), "").expect("written");
    crash(h).await;
    h.slowed().await;
    h.events(1).await;
}

/// The shoes that did not answer does, and only then are the rules set.
async fn rules_with_ready(h: &mut H) {
    std::fs::remove_file(h.path("slow")).expect("removed");
    h.serving().await;
    // The stand-in would have said `deaf`.
    assert_eq!(h.calls(), set(h, A));
    assert_eq!(redirect(h).await, on(&[A]));
}

/// Waits until nobody listens there.
async fn closed(port: u16) {
    within("a closed socket", async {
        while UdpSocket::bind((A, port)).is_err() {
            tokio::task::yield_now().await;
        }
    })
    .await;
}

/// A client whose query the module has.
async fn asked(h: &H) -> tokio::net::UdpSocket {
    let client = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.expect("a socket");
    client.send_to(&query(1), (A, port(h, A))).await.expect("sent");
    h.events(1).await;
    client
}

// B92, B96: no rule before shoes is ready; then the sockets listen before the first
// rule leads to them, and the file and the hook are there. Mutations: the rules set
// at the start of shoes; the rules before `listen`: red.
#[tokio::test]
async fn b92_the_rules_come_when_shoes_is_ready() {
    let mut h = H::holder().await;
    bridges(&h, &[A]);
    std::fs::write(h.path("slow"), "").expect("written");
    let m = h.started().await;
    h.events(1).await;
    assert_eq!(h.calls(), ["-S"]);
    assert_eq!(redirect(&h).await, off("not_running"));
    rules_with_ready(&mut h).await;
    let file = std::fs::read_to_string(h.path("run/dns-redirect")).expect("a file");
    assert_eq!(file, format!("{}\n{}\n", std::process::id(), set(&h, A).join("\n")));
    assert!(std::fs::read_to_string(hook(&h)).expect("a hook").contains(h.path("run/dns-redirect").to_str().expect("text")));
    assert_eq!(m.stop().await, exit::OK);
}

// B94: a crash and the restart touch no rule, and a query that comes meanwhile
// waits. Mutations: the rules taken off for a restart; no word of the new shoes to
// the proxy: red.
#[tokio::test]
async fn b94_a_restart_keeps_the_rules_and_the_queries() {
    let (mut h, m) = led().await;
    crash_and_wait(&mut h).await;
    let judge = tokio::net::UnixListener::bind(h.path("run/judge.sock")).expect("a socket");
    let client = asked(&h).await;
    assert!(tokio::time::timeout(Duration::ZERO, judge.accept()).await.is_err(), "asked too early");

    std::fs::remove_file(h.path("slow")).expect("removed");
    let (mut stream, _) = within("a query", judge.accept()).await.expect("a connection");
    assert_eq!(awgm_net::read_message(&mut stream, 512).await.expect("a query"), query(1));
    let answer = reply(1, &["192.0.2.1"]);
    awgm_net::write_message(&mut stream, &answer).await.expect("sent");
    let mut packet = [0; 512];
    let size = within("an answer", client.recv(&mut packet)).await.expect("an answer");
    assert_eq!(packet[..size], answer);
    h.serving().await;
    assert_eq!(h.calls(), Vec::<String>::new());
    assert_eq!(redirect(&h).await, on(&[A]));
    assert_eq!(m.stop().await, exit::OK);
}

// B94: so does a stop and start for a changed model, and an interface that is made
// again.
#[tokio::test]
async fn b94_a_stop_and_start_keeps_the_rules() {
    let (mut h, m) = led().await;
    let mut other = one_rule();
    other["fakeIp"]["ipv4Range"] = json!("198.18.0.0/16");
    h.saved(&other).await;
    h.serving().await;
    assert_eq!(h.calls(), ["TERM"]);
    h.fake.emit(CoreEvent::IfaceChanged { id: "OpkgTun0".into(), hook: HookName::IfDestroyed });
    h.events(1).await;
    h.serving().await;
    assert_eq!((h.calls(), h.starts().len()), (vec!["TERM".to_owned()], 3));
    assert_eq!(redirect(&h).await, on(&[A]));
    assert_eq!(m.stop().await, exit::OK);
}

// B94: a second exit leaves shoes stopped, and the router answers. Mutation: the
// rules stay: red.
#[tokio::test]
async fn b94_a_shoes_that_stays_stopped_loses_the_rules() {
    let (mut h, m) = led().await;
    std::fs::write(h.path("fail"), "").expect("written");
    crash(&mut h).await;
    h.state_where(|s| s["running"] == false && s["starting"] == false).await;
    assert_eq!(h.calls(), REMOVED);
    assert_eq!(h.table(), Vec::<String>::new());
    assert!(!h.path("run/dns-redirect").exists());
    assert_eq!(redirect(&h).await, off("not_running"));
    // The next start sets them again.
    std::fs::remove_file(h.path("fail")).expect("removed");
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    h.serving().await;
    assert_eq!(h.calls(), set(&h, A));
    assert_eq!(m.stop().await, exit::OK);
}

// B94: at a stop of the module and at a disable the rules go before shoes is asked
// to leave. At a disable the hook goes before the interface, whose end makes the firmware
// call the hooks (B96). Mutations: `halt_engine` first; `unhook` after the interface: red.
#[tokio::test]
async fn b94_the_rules_go_before_shoes() {
    let taken_off = [&REMOVED[..], &["TERM"]].concat();
    let (h, m) = led().await;
    assert_eq!(m.stop().await, exit::OK);
    assert_eq!(h.calls(), taken_off);
    assert_eq!(h.table(), Vec::<String>::new());
    // A module that starts again compares the hook.
    assert!(hook(&h).exists());

    let (h, m) = led().await;
    let port = port(&h, A);
    let there = Arc::new(Mutex::new(Vec::new()));
    let (path, seen) = (hook(&h), there.clone());
    h.fake.on("DELETE", "/ndms/interfaces", move |_| seen.lock().unwrap().push(path.exists()));
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    assert_eq!(*there.lock().unwrap(), [false]);
    assert_eq!(h.calls(), taken_off);
    assert!(!hook(&h).exists());
    assert_eq!(redirect(&h).await, off("off"));
    closed(port).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B94: what a killed module left goes before the core hears that this one is ready,
// with the right or without. Mutation: not removed at the start: red.
#[tokio::test]
async fn b94_a_start_takes_off_what_was_left() {
    for held in [false, true] {
        starts_over_what_was_left(held).await;
    }
}

async fn starts_over_what_was_left(held: bool) {
    let h = H::new().await;
    if held {
        h.hold();
        // Not ready before the test is over.
        std::fs::write(h.path("slow"), "").expect("written");
    }
    h.leave(&LEFT);
    let calls = h.path("calls");
    h.fake.on("POST", "/ready", move |_| {
        let mut file = std::fs::OpenOptions::new().append(true).open(&calls).expect("the calls");
        writeln!(file, "ready").expect("written");
    });
    let m = h.started().await;
    assert_eq!(h.calls(), [&TAKEN_OFF[..], &["ready"]].concat());
    assert_eq!(h.table(), ["-A PREROUTING -j _NDM_DNAT"]);
    assert_eq!(redirect(&h).await, off(if held { "not_running" } else { "off" }));
    assert_eq!(m.stop().await, exit::OK);
}

// B95: any interface is a reason to read the addresses; the new rules come before
// the old ones go. Mutations: the removals first; only the interfaces in use: red.
#[tokio::test]
async fn b95_the_rules_follow_the_addresses() {
    let (h, m) = led().await;
    let old = rules(&h, A);
    moved(&h, &[B]).await;
    let new = rules(&h, B);
    let [udp, tcp] = &old;
    let expected: Vec<String> = [&new[1], &new[0]].iter().map(|r| format!("-A {r}"))
        .chain([tcp, tcp, udp, udp].iter().map(|r| format!("-D {r}")))
        .collect();
    assert_eq!(h.calls(), expected);
    assert_eq!(redirect(&h).await, on(&[B]));
    // Nothing new, nothing done.
    moved(&h, &[B]).await;
    assert_eq!(h.calls(), Vec::<String>::new());

    // The firmware has reset the table meanwhile: everything is set anew.
    h.leave(&["-A PREROUTING -j _NDM_DNAT"]);
    moved(&h, &[A, B]).await;
    assert_eq!(h.table().len(), 7, "{:?}", h.table());
    assert_eq!(h.table()[0], "-A PREROUTING -j AWGM_SHOES_DNS");
    assert_eq!(redirect(&h).await, on(&[A, B]));

    // Without a bridge that has an address the router answers.
    moved(&h, &["0.0.0.0"]).await;
    assert_eq!(h.table(), ["-A PREROUTING -j _NDM_DNAT"]);
    assert_eq!(redirect(&h).await, off("no_addresses"));
    assert_eq!(m.stop().await, exit::OK);
}

// B95: a failed read keeps what stands, and the next reason to converge reads again.
#[tokio::test]
async fn b95_addresses_that_were_not_read_change_nothing() {
    let (h, m) = led().await;
    h.fake.rule("GET", "/ndms/interfaces", 504, json!({"code": "x", "message": "x"}));
    changed(&h).await;
    assert_eq!(h.calls(), Vec::<String>::new());
    assert_eq!(redirect(&h).await, on(&[A]));
    bridges(&h, &[B]);
    h.events(1).await;
    assert_eq!(redirect(&h).await, on(&[B]));
    assert_eq!(m.stop().await, exit::OK);
}

// B94: without Fake DNS there is nothing to lead to shoes; switched on and off, the
// rules come and go. Mutation: Fake DNS not looked at: red.
#[tokio::test]
async fn b94_the_rules_need_fake_dns() {
    let mut h = H::holder().await;
    bridges(&h, &[A]);
    h.store(&without_fake_dns());
    let m = h.started().await;
    h.serving().await;
    assert_eq!(h.calls(), ["-S"]);
    assert_eq!(redirect(&h).await, off("no_fake_dns"));
    assert!(!hook(&h).exists());

    h.saved(&one_rule()).await;
    h.serving().await;
    let mut expected = set(&h, A);
    expected.insert(0, "TERM".to_owned());
    assert_eq!(h.calls(), expected);

    h.saved(&without_fake_dns()).await;
    h.serving().await;
    assert_eq!(h.calls(), [&["TERM"], &REMOVED[..]].concat());
    assert_eq!(redirect(&h).await, off("no_fake_dns"));
    assert_eq!(m.stop().await, exit::OK);
}

// B98: without `iptables` an enable is refused before the right is taken; a shoes
// that has the right already runs, and the state says what is missing.
#[tokio::test]
async fn b98_no_iptables() {
    let mut h = H::new().await;
    bridges(&h, &[A]);
    std::fs::remove_file(h.path("iptables")).expect("removed");
    let m = h.started().await;
    let (status, body) = h.post("enable", json!({})).await;
    assert_eq!((status, &body["code"]), (409, &json!("shoes.no_iptables")));
    assert_eq!(h.count("POST /exclusive"), 0);
    assert_eq!(h.get("state").await.1["lastError"]["code"], "shoes.no_iptables");
    h.hold();
    h.events(1).await;
    h.serving().await;
    assert_eq!(redirect(&h).await, off("no_iptables"));
    assert_eq!(m.stop().await, exit::OK);
}

// B98: a refused rule: shoes runs on, no rule stays, the state has the line, and an
// event that is no reason does not repeat it.
#[tokio::test]
async fn b98_a_refused_rule_is_said_and_not_repeated() {
    let mut h = H::holder().await;
    bridges(&h, &[A]);
    h.refuse("-p tcp");
    let m = h.started().await;
    h.serving().await;
    let state = redirect(&h).await;
    assert_eq!((&state["active"], &state["reason"]), (&json!(false), &json!("failed")));
    let said = state["message"].as_str().expect("a text");
    assert!(said.starts_with("iptables -A AWGM_SHOES_DNS -p tcp ") && said.contains("refused by the test"), "{said}");
    assert_eq!(h.table(), Vec::<String>::new());
    h.calls();
    h.events(2).await;
    assert_eq!(h.calls(), Vec::<String>::new());
    h.refuse("");
    changed(&h).await;
    assert_eq!(redirect(&h).await, on(&[A]));
    assert_eq!(m.stop().await, exit::OK);
}

// B44, B94: rules that cannot be taken off keep shoes, for they lead to it; the
// disable is repeated. Mutations: shoes stopped all the same; an enable that does
// not look at the addresses: red.
#[tokio::test]
async fn b94_a_disable_that_leaves_rules_leaves_shoes() {
    let (h, m) = led().await;
    h.refuse("-X");
    let (status, body) = h.post("disable", json!({})).await;
    assert_eq!((status, &body["code"]), (502, &json!("shoes.teardown_failed")));
    assert!(alive(&h.starts()[0]));
    assert_eq!(h.count("DELETE /exclusive"), 0);
    assert_eq!(redirect(&h).await["reason"], "failed");
    // Every event is a reason to go on with it, and none starts what was disabled.
    // Not that of an interface, which would be a reason to look at the addresses.
    h.calls();
    h.events(1).await;
    assert_eq!(h.calls()[0], "-S");
    h.refuse("");
    h.events(1).await;
    assert_eq!(h.table(), Vec::<String>::new());
    assert_eq!(redirect(&h).await, off("off"));
    // The user thinks better of it: shoes is the same one, and its rules are back.
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    assert_eq!(redirect(&h).await, on(&[A]));
    assert_eq!(h.starts().len(), 1);
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    assert_eq!((h.table(), alive(&h.starts()[0])), (Vec::new(), false));
    assert_eq!(m.stop().await, exit::OK);
}

/// A shoes stopped for good whose rules were refused to go, and the port they lead to.
async fn stopped_with_rules() -> (H, Running, u16) {
    let (mut h, m) = led().await;
    let port = port(&h, A);
    std::fs::write(h.path("fail"), "").expect("written");
    h.refuse("-X");
    crash(&mut h).await;
    h.state_where(|s| s["dnsRedirect"]["reason"] == "failed").await;
    (h, m, port)
}

// B94, B98: rules that stay when shoes is stopped for good are said to stay, and the
// next event takes them off. Mutations: not tried again; the sockets left open: red.
#[tokio::test]
async fn b94_a_removal_that_failed_is_tried_at_the_next_event() {
    let (h, m, port) = stopped_with_rules().await;
    let state = redirect(&h).await;
    let said = state["message"].as_str().expect("a text");
    assert!(said.starts_with("the DNS rules stay on the router: iptables -X "), "{said}");
    assert!(UdpSocket::bind((A, port)).is_err(), "rules lead there");
    h.refuse("");
    h.events(1).await;
    assert_eq!(h.table(), Vec::<String>::new());
    assert_eq!(redirect(&h).await, off("not_running"));
    closed(port).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B94: with shoes stopped for good and rules that stay, no other event may come: a
// query that has no answer is one, and the next one too when they stay again.
// Mutations: no word of it to the manager; one query only: red.
#[tokio::test]
async fn b94_a_query_without_an_answer_tries_the_removal_again() {
    let (h, m, port) = stopped_with_rules().await;
    let client = tokio::net::UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).await.expect("a socket");
    client.connect((A, port)).await.expect("connected");
    std::fs::remove_file(h.path("refused")).expect("removed");
    within("a try that is refused", async {
        client.send(&query(1)).await.expect("sent");
        // Two passes, of which the last line is refused.
        let refused = || std::fs::read_to_string(h.path("refused")).unwrap_or_default();
        while refused().lines().count() < 2 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    h.refuse("");
    within("a try that is not", async {
        while !h.table().is_empty() {
            // Refused once the socket is closed.
            let _ = client.send(&query(2)).await;
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await;
    h.events(1).await;
    assert_eq!(redirect(&h).await, off("not_running"));
    assert_eq!(m.stop().await, exit::OK);
}

// B92: what the core knows of a bridge can be old, for no event says that it has
// become a way to the internet: the user who enables has the router asked, an event
// does not. Mutations: never asked anew; at every event: red.
#[tokio::test]
async fn b92_an_enable_asks_the_router_itself() {
    let (mut h, m) = led().await;
    assert_eq!(h.post("disable", json!({})).await.0, 204);
    bridges(&h, &[A, B]);
    let mut now = listed(&[A, B]);
    now[0]["global"] = json!(true);
    let (fake, asked) = (h.fake.clone(), Arc::new(Mutex::new(0)));
    let count = Arc::clone(&asked);
    h.fake.on("GET", "/ndms/interfaces", move |r| {
        if r.query == awgm_proto::ndms::FRESH {
            *count.lock().expect("no panic") += 1;
            fake.rule("GET", "/ndms/interfaces", 200, now.clone());
        }
    });
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    h.serving().await;
    assert_eq!(redirect(&h).await, on(&[B]));
    changed(&h).await;
    assert_eq!((redirect(&h).await, *asked.lock().expect("no panic")), (on(&[B]), 1));
    assert_eq!(m.stop().await, exit::OK);
}

// B94: a shoes that takes longer to start than a query waits: the router answers
// until it is ready. Mutations: nobody hears of it; the rules stay: red.
#[tokio::test]
async fn b94_the_router_answers_while_shoes_is_slow() {
    let (mut h, m) = led().await;
    crash_and_wait(&mut h).await;
    let _client = asked(&h).await;
    assert_eq!(redirect(&h).await, on(&[A]));
    // The time of the query, without waiting for it.
    tokio::time::pause();
    tokio::time::advance(Duration::from_secs(6)).await;
    tokio::time::resume();
    h.state_where(|s| s["dnsRedirect"]["reason"] == "slow_start").await;
    assert_eq!(redirect(&h).await, off("slow_start"));
    assert_eq!(h.calls(), REMOVED);
    // An event does not bring them back, its end does.
    changed(&h).await;
    assert_eq!(h.calls(), Vec::<String>::new());
    rules_with_ready(&mut h).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B96: a module that could not take the rules off does not end with 0, and `release`
// does it for it; once more it has nothing to do. Mutation: the code of a clean end:
// red.
#[tokio::test]
async fn b96_release_takes_off_what_the_module_left() {
    let (h, m) = led().await;
    h.refuse("-X");
    assert_eq!(m.stop().await, 1);
    let release = async || crate::release(netfilter(&h.d)).await;
    assert_eq!(release().await, 1);
    h.refuse("");
    h.leave(&LEFT);
    h.calls();
    assert_eq!(release().await, exit::OK);
    assert_eq!(h.calls(), TAKEN_OFF);
    assert_eq!(release().await, exit::OK);
    assert_eq!(h.calls(), ["-S"]);
}

// B57, B96: the same of `uninstall`, which takes the hook too.
#[tokio::test]
async fn b57_uninstall_takes_the_dns_rules_and_the_hook() {
    let h = H::new().await;
    h.leave(&LEFT);
    h.d.file("netfilter.d/50-awgm-shoes-dns.sh", "x");
    h.refuse("-X");
    assert_eq!(uninstall(&h).await, 1);
    h.refuse("");
    h.leave(&LEFT);
    h.calls();
    assert_eq!(uninstall(&h).await, exit::OK);
    assert_eq!(h.calls(), TAKEN_OFF);
    assert_eq!(h.table(), ["-A PREROUTING -j _NDM_DNAT"]);
    assert!(!hook(&h).exists());
    assert_eq!(uninstall(&h).await, exit::OK);
    assert_eq!(h.calls(), ["-S"]);
    // Whether there are rules cannot be known, and that is no reason to stay.
    std::fs::remove_file(h.path("iptables")).expect("removed");
    awgm_proto::log::take_lines();
    assert_eq!(uninstall(&h).await, exit::OK);
    let said = awgm_proto::log::take_lines();
    assert!(said.iter().any(|l| l.starts_with("W there is no iptables: ")), "{said:?}");
}
