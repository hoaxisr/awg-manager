use super::*;
use crate::fixtures::{ICMP, TCP as LINE, V6, shoes};
use crate::proc::line;
use serde_json::json;

fn found(flows: &Flows, text: &str) -> Option<Option<String>> {
    flows.of(&line(text).unwrap()).map(|f| f.host.clone())
}

// Мутации: источник — клиент, а не адресат ответа; порт ответа, порт назначения, адрес назначения или протокол не
// сверяется → красный.
#[test]
fn connection_is_known_by_both_its_sides() {
    let flows: Flows = serde_json::from_value(shoes()).unwrap();
    assert_eq!(found(&flows, LINE), Some(Some("film.example".into())));
    for (was, other) in [
        ("sport=443 dport=51012", "sport=443 dport=49158"),
        ("dst=172.16.0.2", "dst=172.16.0.3"),
        ("sport=49158 dport=443", "sport=49158 dport=444"),
        ("src=192.168.1.15 dst=203.0.113.133", "src=192.168.1.15 dst=203.0.113.134"),
        ("tcp      6", "udp      17"),
    ] {
        assert!(LINE.contains(was), "{was}");
        assert_eq!(found(&flows, &LINE.replacen(was, other, 1)), None, "{other}");
    }
    assert_eq!(found(&flows, ICMP), None);
}

// Мутации: UDP не берётся; IPv6 не сходится с развёрнутой записью; незнакомый протокол — отказ от всего ответа → красный.
#[test]
fn udp_and_v6_and_what_has_no_site() {
    let side = "[fe80::85b2:42a1:1ffb:996e]:5353";
    let udp = json!({"proto": "udp", "src": side, "dst": "[ff02::fb]:5353"});
    let other = json!({"proto": "sctp", "src": side, "dst": "[ff02::fb]:5353", "host": "x.example"});
    let flows: Flows = serde_json::from_value(json!({"connections": [udp, other], "rules": []})).unwrap();
    assert_eq!(found(&flows, V6), Some(None));
}
