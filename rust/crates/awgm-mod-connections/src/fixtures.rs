//! Строки conntrack для тестов — как их пишет прошивка, адреса из документационных сетей — и роутер вокруг них.

use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::Path;

use awgm_proto::ndms::IfaceOut;
use awgm_proto::testkit::FakeCore;
use serde_json::{Value, json};

use crate::keeper::System;

/// TCP из домашней сети через интерфейс 59, с меткой и MAC.
pub const TCP: &str = "ipv4     2 tcp      6 1187 ESTABLISHED src=192.168.1.15 dst=203.0.113.133 sport=49158 dport=443 packets=14 bytes=3389 src=203.0.113.133 dst=172.16.0.2 sport=443 dport=51012 packets=12 bytes=6182 [ASSURED] [FASTNAT] mark=268434092 nmark=0 sc=0 ifw=59 ifl=35 mac=b0:4a:b4:74:80:f8 slan attrs= use=2";
/// UDP самого роутера: ни интерфейса, ни MAC.
pub const UDP: &str = "ipv4     2 udp      17 98 src=198.51.100.207 dst=198.51.100.74 sport=53907 dport=53 packets=2 bytes=154 src=198.51.100.74 dst=198.51.100.207 sport=53 dport=53907 packets=2 bytes=331 [ASSURED] [FASTNAT] mark=0 nmark=256 sc=0 nomac swan no_if attrs= use=2";
/// ICMP без срока.
pub const ICMP: &str = "ipv4     2 icmp     1 src=172.16.0.2 dst=198.51.100.8 type=8 code=0 id=6184 packets=1 bytes=84 src=198.51.100.8 dst=172.16.0.2 type=0 code=0 id=0 packets=1 bytes=84 [FASTNAT] mark=0 nmark=0 sc=0 use=2";
/// IPv6 прошивка пишет развёрнуто.
pub const V6: &str = "ipv6     10 udp      17 8 src=fe80:0000:0000:0000:85b2:42a1:1ffb:996e dst=ff02:0000:0000:0000:0000:0000:0000:00fb sport=5353 dport=5353 packets=42 bytes=3654 [UNREPLIED] src=ff02:0000:0000:0000:0000:0000:0000:00fb dst=fe80:0000:0000:0000:85b2:42a1:1ffb:996e sport=5353 dport=5353 packets=0 bytes=0 mark=0 nmark=0 sc=0 ifl=28 mac=98:de:d0:0d:ab:c3 slan attrs= use=2";

/// Туннель из примера контракта.
pub fn tunnel(id: &str, name: &str, kernel: Option<&str>, state: &str) -> Value {
    let mut t: Value = serde_json::from_str(include_str!("../../awgm-proto/testdata/tunnel.json")).unwrap();
    t["id"] = id.into();
    t["name"] = name.into();
    t["state"] = state.into();
    t["link"] = kernel.map_or(Value::Null, |k| json!({"ndms": "X0", "kernel": k}));
    t
}

/// Интерфейс роутера; `global` — на нём стоит `ip global`.
pub fn iface(id: &str, description: &str, kernel: Option<&str>, global: bool) -> IfaceOut {
    IfaceOut { kernel: kernel.map(str::to_owned), global, ..awgm_proto::testkit::iface(id, "", description, "", "") }
}

pub fn addrs() -> io::Result<Vec<(String, IpAddr)>> {
    let all = [("nwg1", "172.16.0.2"), ("opkgtun10", "198.18.0.1"), ("ppp0", "198.51.100.207"), ("br0", "192.168.1.1"), ("lo", "127.0.0.1")];
    Ok(all.map(|(d, ip)| (d.to_owned(), ip.parse().unwrap())).into())
}

/// Здесь никто не отвечает.
pub const NO_DNS: SocketAddr = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), 0);

/// Роутер, у которого ничего не прочесть.
pub fn nowhere() -> System {
    System {
        conntrack: "/nonexistent/nf_conntrack".into(),
        sysfs: "/nonexistent/net".into(),
        addrs: || Err(io::Error::other("нет")),
        dns: NO_DNS,
        kill: Box::new(|_, _, _| Err(io::Error::other("нет"))),
    }
}

/// Роутер с таблицей `table` и устройствами теста в каталоге `dir`.
pub fn router(dir: &Path, table: &str) -> System {
    for (n, device) in [(59, "nwg1"), (60, "opkgtun10"), (36, "ppp0"), (35, "br0")] {
        std::fs::create_dir_all(dir.join("net").join(device)).unwrap();
        std::fs::write(dir.join("net").join(device).join("ifindex"), format!("{n}\n")).unwrap();
    }
    std::fs::write(dir.join("net/bonding_masters"), "").unwrap();
    std::fs::write(dir.join("conntrack"), table).unwrap();
    System { conntrack: dir.join("conntrack"), sysfs: dir.join("net"), addrs, dns: NO_DNS, kill: Box::new(|_, _, _| Ok(())) }
}

/// Ответ Shoes о соединении [`TCP`], пришедшем в TUN после SNAT: сайт, правило и выход.
pub fn shoes() -> Value {
    let one = json!({"proto": "tcp", "src": "172.16.0.2:51012", "dst": "203.0.113.133:443", "host": "film.example", "rule": 1, "exit": 1});
    let exits = json!([{"name": {"ru": "Напрямую", "en": "Direct"}}, {"name": "Нидерланды 1", "groups": ["Мой VPN", "Кино"]}, null]);
    json!({"connections": [one], "rules": ["Соцсети", "Видео и музыка", {"ru": "Всё остальное", "en": "Everything else"}], "exits": exits})
}

/// Что ядро панели знает о роутере [`router`]: туннель, TUN движка, провайдер, домашняя сеть.
pub fn known(fake: &FakeCore) {
    fake.rule("GET", "/tunnels", 200, json!([tunnel("t-aaaaaa", "Работа", Some("nwg1"), "running"), tunnel("t-bbbbbb", "Дача", Some("nwg9"), "running")]));
    fake.rule("GET", "/ndms/interfaces", 200, serde_json::to_value(ifaces()).unwrap());
    fake.rule("GET", "/ndms/rci/show/ip/hotspot", 200, json!({"host": [{"mac": "b0:4a:b4:74:80:f8", "name": "Ноутбук", "hostname": ""}]}));
    let entry = json!([{"fqdn": "video.example.net", "parent": "example.net", "ipv4": [{"address": "203.0.113.133"}]}]);
    fake.rule("GET", "/ndms/rci/show/object-group/fqdn", 200, json!({"policy": [{"policy-name": "default", "group": [{"group-name": "Видео", "entry": entry}]}]}));
    fake.rule("GET", "/shared/firc.groups", 200, json!({"groups": [{"name": "Зарубежное", "mark": 0x4005_0000}, {"name": "Без метки", "mark": 0}]}));
    fake.rule("GET", "/shared/awgserver.clients", 200, json!({"clients": [{"name": "Планшет", "address": "10.8.0.3"}]}));
    fake.rule("GET", "/shared/shoes.connections", 200, shoes());
}

pub fn ifaces() -> Vec<IfaceOut> {
    vec![
        iface("Wireguard1", "Работа [awgm:t-aaaaaa]", Some("nwg1"), true),
        iface("OpkgTun10", "Shoes [awgm:shoes/tun]", Some("opkgtun10"), true),
        iface("PPPoE0", "Провайдер", Some("ppp0"), true),
        iface("Bridge0", "", Some("br0"), false),
        iface("UsbModem0", "Модем", None, true),
    ]
}
