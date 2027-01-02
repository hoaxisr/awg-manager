use serde_json::json;

use super::*;
use crate::data::{Data, Nat};
use crate::fixtures::{human, key};

fn seen(change: impl FnOnce(&mut Value)) -> Result<Seen, String> {
    let mut rc = human();
    change(&mut rc);
    read(&rc).map_err(|e| format!("{} {} {}", e.0.as_u16(), e.1.code, e.1.message))
}

fn refusal(change: impl FnOnce(&mut Value)) -> String {
    seen(change).err().unwrap_or_default()
}

// B33. Мутации: режим не по маскировке; MTU не читается; имя без `comment` — ключ; выключенный — включён; сеть за
// клиентом потеряна: красный.
#[test]
fn seen_b33_reads_what_stands() {
    let now = seen(|_| ()).unwrap();
    assert!(matches!(now.mode, Mode::Wireguard) && now.asc == AwgParams::default());
    assert_eq!((now.address, now.prefix, now.port, now.mtu), ([10, 20, 0, 1].into(), 24, 51900, 1400));
    let peers: Vec<_> = now.peers.iter().map(|p| (p.key.clone(), p.name.as_str(), p.address.to_string(), p.enabled, p.subnets.join(" "))).collect();
    assert_eq!(
        peers,
        [
            (key(1), "Ноутбук", "10.20.0.2".to_owned(), true, "192.168.77.0/24".to_owned()),
            (key(2), "Клиент 10.20.0.3", "10.20.0.3".to_owned(), false, String::new()),
        ]
    );
    let bare = seen(|rc| drop(rc["ip"].as_object_mut().unwrap().remove("mtu"))).unwrap();
    assert_eq!(bare.mtu, 1420);

    let masked = |asc: Value| seen(|rc| rc["wireguard"]["asc"] = asc).unwrap();
    let two = json!({"jc": "4", "jmin": "70", "jmax": "300", "s1": "20", "s2": "25", "s3": "10", "s4": "8", "h1": "1", "h2": "2", "h3": "3", "h4": "4"});
    assert!(matches!(masked(two.clone()).mode, Mode::Awg(Awg::V2)) && masked(two.clone()).asc.jc == 4);
    let mut three = two;
    (three["s3"], three["s4"], three["random-trailers"]) = (json!("12"), json!("12"), json!("1"));
    three["header-protection-key"] = json!(key(9));
    assert!(matches!(masked(three).mode, Mode::Awg(Awg::V31)));
}

// B33: причина и клиент названы, ключей маскировки в тексте нет. Мутации: любая из проверок снята: красный.
#[test]
fn seen_b33_refuses_what_it_could_not_edit() {
    let net = |address: &str, mask: &str| json!({"address": address, "mask": mask});
    let laptop = |nets: Value| refusal(|rc| rc["wireguard"]["peer"][0]["allow-ips"] = nets);
    let own = net("10.20.0.2", "255.255.255.255");
    let cases = [
        (refusal(|rc| rc["ip"] = json!({})), "не задан адрес"),
        (refusal(|rc| drop(rc["wireguard"].as_object_mut().unwrap().remove("listen-port"))), "не задан порт"),
        (refusal(|rc| rc["wireguard"]["asc"] = json!({"jc": "4", "h1": {"secret": key(9)}})), "маскировку модуль не поддерживает"),
        (laptop(json!([net("192.168.77.0", "255.255.255.0")])), "клиент «Ноутбук»: в allow-ips нужен один адрес"),
        (laptop(json!([net("10.20.0.1", "255.255.255.255")])), "клиент «Ноутбук»: в allow-ips нужен один адрес"),
        (laptop(json!([own, net("10.20.0.0", "255.255.255.0")])), "клиент «Ноутбук»: в allow-ips нужен один адрес"),
        (laptop(json!([own, net("10.20.0.9", "255.255.255.255")])), "клиент «Ноутбук»: в allow-ips нужен один адрес"),
        (laptop(json!([own, net("0.0.0.0", "0.0.0.0")])), "клиент «Ноутбук»: в allow-ips стоит 0.0.0.0/0"),
        (laptop(json!([own, net("fd00::2", "128")])), "клиент «Ноутбук»: в allow-ips стоит fd00::2/128"),
        (laptop(json!([own, net("172.16.0.0", "255.240.0.0"), net("172.16.5.0", "255.255.255.0")])), "клиент «Ноутбук»: сети за клиентом"),
        (laptop(json!([net("10.20.0.3", "255.255.255.255")])), "у клиентов «Ноутбук» и «Клиент 10.20.0.3» один адрес 10.20.0.3"),
    ];
    for (text, want) in cases {
        assert!(text.starts_with("409 awgserver.not_adoptable") && text.contains(want), "{want}: {text:?}");
        assert!(!text.contains(&key(9)), "{text}");
    }
}

/// Запись, которая совпадает с [`human`].
fn recorded() -> Server {
    let now = seen(|_| ()).unwrap();
    let peer = |p: SeenPeer| Peer {
        id: p.name.clone(),
        name: p.name,
        public_key: p.key,
        private_key: None,
        preshared_key: None,
        address: p.address,
        enabled: p.enabled,
        dns: vec![],
        allowed_ips: vec![],
        remote_subnets: p.subnets,
        signature: None,
    };
    let data: Data = crate::fixtures::data();
    let old = data.servers[0].clone();
    Server { mode: now.mode, address: now.address, prefix: now.prefix, port: now.port, mtu: now.mtu, asc: now.asc, nat: Nat::None, peers: now.peers.into_iter().map(peer).collect(), ..old }
}

// B33. Мутации: любая строка разницы снята; правка клиента (имя, выключение, сеть) не замечена: красный.
#[test]
fn seen_b33_drift_names_what_changed() {
    let drift = |change: fn(&mut Value)| drift(&recorded(), &seen(change).unwrap());
    assert_eq!(drift(|_| ()), [""; 0]);
    let all = drift(|rc| {
        rc["wireguard"]["listen-port"]["port"] = json!("51901");
        rc["ip"]["address"]["mask"] = json!("255.255.0.0");
        rc["ip"]["mtu"] = json!("1300");
        rc["wireguard"]["asc"] = json!({"jc": "4", "jmin": "70", "jmax": "300", "s1": "20", "s2": "25", "s3": "10", "s4": "8", "h1": "1", "h2": "2", "h3": "3", "h4": "4"});
        rc["wireguard"]["peer"][0] = json!({"key": key(3), "comment": "Телефон", "allow-ips": [{"address": "10.20.0.4", "mask": "255.255.255.255"}]});
        rc["wireguard"]["peer"][1]["connect"] = json!({});
    });
    let want = ["добавлен «Телефон»", "удалён «Ноутбук»", "изменён «Клиент 10.20.0.3»", "порт 51900 → 51901", "адрес 10.20.0.1/24 → 10.20.0.1/16", "MTU 1400 → 1300", "параметры маскировки"];
    assert_eq!(all, want);
    let first = "изменён «Ноутбук»";
    assert_eq!(drift(|rc| rc["wireguard"]["peer"][0]["comment"] = json!("Мак")), [first]);
    assert_eq!(drift(|rc| drop(rc["wireguard"]["peer"][0]["allow-ips"].as_array_mut().unwrap().pop())), [first]);
}
