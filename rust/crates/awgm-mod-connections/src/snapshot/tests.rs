use super::{Client, Devices, IpAddr, Rec, Snapshot, Sources};
use crate::fixtures::{ICMP, TCP, UDP, V6, addrs, ifaces, tunnel};
use serde_json::{Value, json};

fn known() -> Sources {
    let tunnels = [("t-aaaaaa", "Работа", "nwg1", "running"), ("t-bbbbbb", "Дача", "nwg9", "running"), ("t-cccccc", "Старый", "nwg8", "stopped")];
    Sources {
        tunnels: tunnels.map(|(id, name, dev, state)| serde_json::from_value(tunnel(id, name, Some(dev), state)).unwrap()).into(),
        ifaces: ifaces(),
        missing: vec!["rules"],
        ..Sources::default()
    }
}

fn snap(text: &str, known: Sources) -> Snapshot {
    let names = [(59, "nwg1"), (36, "ppp0")].map(|(n, d)| (n, d.to_owned())).into();
    Snapshot::read(text.as_bytes(), Devices { names, addrs: addrs().unwrap() }, known).unwrap()
}

/// Снимок в 32 768 записей — 2,6 МБ. Мутация: счётчик или имя строкой в записи → красный.
#[test]
fn record_is_80_bytes() {
    assert!(size_of::<Rec>() <= 80, "{}", size_of::<Rec>());
}

// Форма — как в плане R153. Мутации: работающий туннель без соединений не показан; показан остановленный; icmpv6 — не
// icmp; незнакомый протокол — не в итоге; состояния не по разу; местами принятое и отправленное → красный.
#[test]
fn summary_counts_the_whole_table() {
    let wan = TCP.replace("ifw=59", "ifw=36").replace("ESTABLISHED", "TIME_WAIT");
    let text = [TCP, TCP, &wan, UDP, ICMP, &V6.replace("udp      17", "icmpv6   58"), &V6.replace("udp      17", "unknown  47")].join("\n");
    let s = snap(&text, known());
    let mut got = serde_json::to_value(s.summary()).unwrap();
    let (id, at) = (got["id"].take(), got["at"].take());
    assert_eq!(id, Value::String(s.id.clone()));
    assert!(at.as_u64().unwrap() > 1_700_000_000, "{at}");
    assert_eq!(got, json!({
        "id": null, "at": null, "total": 7, "truncated": false, "bytesIn": 18961, "bytesOut": 17713,
        "protocols": {"tcp": 3, "udp": 1, "icmp": 2}, "states": ["ESTABLISHED", "TIME_WAIT"],
        "routes": [
            {"key": "local", "kind": "local", "name": "Роутер", "count": 2, "bytesIn": 0, "bytesOut": 7308},
            {"key": "t-aaaaaa", "kind": "tunnel", "name": "Работа", "iface": "nwg1", "count": 3, "bytesIn": 12448, "bytesOut": 6862},
            {"key": "t-bbbbbb", "kind": "tunnel", "name": "Дача", "iface": "nwg9", "count": 0, "bytesIn": 0, "bytesOut": 0},
            {"key": "ppp0", "kind": "direct", "name": "Провайдер", "iface": "ppp0", "count": 2, "bytesIn": 6513, "bytesOut": 3543},
        ],
        "missing": ["rules"],
    }));
}

// Мутации: имя клиента сервера главнее имени устройства; номер снимка постоянный → красный.
#[test]
fn device_name_wins_over_the_server_client() {
    let (laptop, tablet) = ("Ноутбук".to_owned(), "Планшет".to_owned());
    let src: IpAddr = "192.168.1.15".parse().unwrap();
    let mac = awgm_proto::hotspot::mac("b0:4a:b4:74:80:f8").unwrap();
    let both = || Sources { devices: [(mac, laptop.clone())].into(), peers: [(src, tablet.clone())].into(), ..known() };
    let s = snap(&format!("{TCP}\n{}", TCP.replace("mac=", "smac=")), both());
    assert_eq!(s.client(&s.recs[0]), Some(&Client { name: laptop.clone(), mac: Some(mac) }));
    assert_eq!(s.client(&s.recs[1]), Some(&Client { name: tablet.clone(), mac: None }));
    assert_ne!(s.id, snap(TCP, both()).id);
}

// Мутации: порт или протокол не сверяется; убрана первая запись → красный.
#[test]
fn forget_removes_exactly_one_connection() {
    let other = TCP.replace("sport=49158 dport=443 packets=14", "sport=49159 dport=443 packets=14");
    let udp = TCP.replace("tcp      6", "udp      17");
    let mut s = snap(&[&other, TCP, &udp].join("\n"), Sources::default());
    s.forget(super::TCP, "192.168.1.15:49158".parse().unwrap(), "203.0.113.133:443".parse().unwrap());
    assert_eq!(s.recs.iter().map(|r| (r.proto, r.sport)).collect::<Vec<_>>(), [(6, 49159), (17, 49158)]);
}
