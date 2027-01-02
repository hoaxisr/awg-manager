use super::*;
use crate::controller::tests::{client, json, read_request};
use awgm_devkit::TmpDir;
use serde_json::{Value, json as value};
use std::io::Write;
use std::thread;

const SECOND: Duration = Duration::from_secs(1);

/// `flows` of a model with `count` rules against a shoes that has `rules` and
/// `connections`.
fn flows(count: usize, rules: &Value, connections: &Value) -> Result<Flows, ControllerError> {
    let dir = TmpDir::new("flows");
    let (client, listener) = client(&dir);
    let answers = [
        ("GET /rules ", value!({ "rules": rules })),
        ("GET /connections ", value!({"uploadTotal": 1, "memory": 0, "connections": connections})),
    ];
    let server = thread::spawn(move || {
        for (wanted, answer) in answers {
            let (mut stream, _) = listener.accept().expect("a connection");
            let request = read_request(&mut stream);
            assert!(request.starts_with(wanted), "{request}");
            stream.write_all(&json(200, &answer.to_string())).expect("the answer is read");
        }
    });
    let got = client.flows(count, SECOND);
    server.join().expect("both are asked");
    got
}

fn rule(inbound: &str, text: &str) -> Value {
    value!({"index": 0, "type": "x", "payload": format!("{inbound} (root): {text}"), "proxy": "DIRECT", "size": -1,
            "shoes": {"inbound": inbound, "scope": "root"}})
}

/// Private networks, two rules of a model and the rest, after a rule of another
/// inbound.
fn rules() -> Value {
    value!([rule("dns", "any"), rule(TUN_NAME, "private"), rule(TUN_NAME, "one"), rule(TUN_NAME, "two"), rule(TUN_NAME, "any")])
}

fn connection(network: &str, source: (&str, &str), original: &str, host: &str, text: &str) -> Value {
    value!({"id": "1", "start": "x", "metadata": {"network": network, "type": "tun", "sourceIP": source.0, "sourcePort": source.1,
            "destinationIP": "", "destinationPort": "443", "host": host, "sniffHost": "sniffed.example", "shoesOriginalDestination": original},
            "chains": ["DIRECT"], "providerChains": [], "rule": "x", "rulePayload": format!("{TUN_NAME} (root): {text}"),
            "upload": 0, "download": 0, "shoesGeneration": 1})
}

fn shown(flows: &Flows) -> Value {
    serde_json::to_value(&flows.list).expect("serializes")
}

// B27. Mutations: an IPv6 original destination split at its first colon; the
// port of the source lost; an empty name told; the rule counted from the one of
// the private networks or through the rules of another inbound; the rule of the private networks
// told: red.
#[test]
fn b27_a_connection_has_its_site_and_rule() {
    let source = ("172.18.0.1", "49158");
    let all = value!([
        connection("tcp", source, "198.18.0.5:443", "site.example", "two"),
        connection("udp", ("fd00::2", "5000"), "2001:db8::84:443", "", "one"),
        connection("tcp", source, "203.0.113.1:80", "", "any"),
        connection("tcp", source, "192.168.1.1:80", "", "private"),
        connection("tcp", source, "203.0.113.2:80", "", "gone with a reload"),
    ]);
    assert_eq!(
        shown(&flows(2, &rules(), &all).expect("an answer")),
        value!([
            {"proto": "tcp", "src": "172.18.0.1:49158", "dst": "198.18.0.5:443", "host": "site.example", "rule": 1, "exit": 0},
            {"proto": "udp", "src": "[fd00::2]:5000", "dst": "[2001:db8::84]:443", "rule": 0, "exit": 0},
            {"proto": "tcp", "src": "172.18.0.1:49158", "dst": "203.0.113.1:80", "rule": 2, "exit": 0},
            {"proto": "tcp", "src": "172.18.0.1:49158", "dst": "192.168.1.1:80", "exit": 0},
            {"proto": "tcp", "src": "172.18.0.1:49158", "dst": "203.0.113.2:80", "exit": 0},
        ])
    );
}

// B27. Mutations: numbers given by the rules of another model; no rules at all
// is a panic: red.
#[test]
fn b27_rules_of_another_model_give_no_numbers() {
    let one = value!([connection("tcp", ("172.18.0.1", "1"), "203.0.113.1:80", "", "two")]);
    for (count, rules) in [(1, rules()), (3, rules()), (0, value!([]))] {
        assert_eq!(flows(count, &rules, &one).expect("an answer").list[0].rule, None, "{count}");
    }
}

// B27, B107. Mutations: a connection that cannot be found again is told, or fails the
// others; a check of a neighbour is told as one of the home network; an answer without the fields is taken for one with no connections: red.
#[test]
fn b27_what_has_no_sides_is_left_out() {
    let (good, source) = ("203.0.113.1:80", ("172.18.0.1", "1"));
    let all = value!([
        connection("tcp", ("", ""), good, "", "one"),
        connection("tcp", source, "", "", "one"),
        connection("tcp", source, "site.example:443", "", "one"),
        connection("icmp", source, good, "", "one"),
        connection("tcp", ("127.0.0.1", "1"), good, "", "any"),
        connection("udp", source, good, "", "one"),
    ]);
    let got = flows(2, &rules(), &all).expect("an answer");
    assert_eq!(shown(&got), value!([{"proto": "udp", "src": "172.18.0.1:1", "dst": good, "rule": 0, "exit": 0}]));
    assert!(matches!(flows(2, &rules(), &value!([{}])), Err(ControllerError::Malformed(_))));
}

// B27. Mutations: each connection its own chain; every one the first; a chain cut
// to its exit; those left out counted: red.
#[test]
fn b27_connections_of_one_way_share_its_chain() {
    let through = |chain: &[&str], original: &str| {
        let mut one = connection("tcp", ("172.18.0.1", "1"), original, "", "one");
        one["chains"] = value!(chain);
        one
    };
    let (node, direct, good) = (["px.p1.k", "px.p1", "auto"], ["DIRECT"], "203.0.113.1:80");
    let all = value!([through(&["gone"], ""), through(&node, good), through(&direct, good), through(&node, good)]);
    let got = flows(2, &rules(), &all).expect("an answer");
    assert_eq!(got.list.iter().map(|flow| flow.exit).collect::<Vec<_>>(), [0, 1, 0]);
    assert_eq!(got.chains, [node.map(str::to_owned).to_vec(), direct.map(str::to_owned).to_vec()]);
}
