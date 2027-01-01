use super::*;
use crate::fixtures::{ICMP, TCP, UDP, addrs, ifaces, tunnel};
use crate::proc::line;

fn routes() -> Routes {
    let tunnels = [tunnel("t-aaaaaa", "Работа", Some("nwg1"), "running"), tunnel("t-bbbbbb", "Дача", None, "stopped")];
    let tunnels = tunnels.map(|t| serde_json::from_value(t).unwrap());
    let names = [(59, "nwg1"), (60, "opkgtun10"), (36, "ppp0"), (35, "br0")].map(|(n, d)| (n, d.to_owned())).into();
    Routes::new(&tunnels, &ifaces(), Devices { names, addrs: addrs().unwrap() })
}

// Мутации: `global` туннеля — провайдер; адрес домашней сети — туннель; ответ не
// смотрится; метка владельца в имени; неизвестное устройство — роутер → красный.
#[test]
fn every_record_has_its_route() {
    let direct = UDP.replace("src=198.51.100.207 dst=198.51.100.74", "src=192.168.1.15 dst=198.51.100.74");
    let snat = direct.replace("dst=198.51.100.207", "dst=172.16.0.2");
    let engine = direct.replace("dst=198.51.100.207", "dst=198.18.0.1");
    let home = UDP.replace("src=198.51.100.207 dst=198.51.100.74", "src=192.168.1.1 dst=192.168.1.15").replace("dst=198.51.100.207", "dst=192.168.1.1");
    let ifw = |n: u32| TCP.replace("ifw=59", &format!("ifw={n}"));
    for (what, text, key, kind, name) in [
        ("туннель по интерфейсу", TCP, "t-aaaaaa", Kind::Tunnel, "Работа"),
        ("TUN движка", &ifw(60), "opkgtun10", Kind::Iface, "Shoes"),
        ("провайдер", &ifw(36), "ppp0", Kind::Direct, "Провайдер"),
        ("домашняя сеть без описания", &ifw(35), "br0", Kind::Iface, "Bridge0"),
        ("устройство, которого уже нет", &ifw(77), "if77", Kind::Iface, "if77"),
        ("источник — адрес туннеля", ICMP, "t-aaaaaa", Kind::Tunnel, "Работа"),
        ("ответ — на адрес туннеля", &snat, "t-aaaaaa", Kind::Tunnel, "Работа"),
        ("ответ — на адрес TUN движка", &engine, "opkgtun10", Kind::Iface, "Shoes"),
        ("ответ — на адрес провайдера", &direct, "ppp0", Kind::Direct, "Провайдер"),
        // Как в 2.x: своё соединение роутера через провайдера от клиентского не отличить.
        ("роутер через провайдера", UDP, "ppp0", Kind::Direct, "Провайдер"),
        ("сам роутер, домашняя сеть", &home, "local", Kind::Local, "Роутер"),
    ] {
        let mut r = routes();
        let n = r.of(&line(text).unwrap());
        let got = &r.list[usize::from(n)];
        assert_eq!((got.key.as_str(), got.kind, got.name.as_str()), (key, kind, name), "{what}");
        assert_eq!(got.iface.is_none(), kind == Kind::Local, "{what}");
    }
}

// Мутация: новый маршрут на каждую запись → красный.
#[test]
fn unknown_device_is_one_route() {
    let mut r = routes();
    let gone = line(&TCP.replace("ifw=59", "ifw=77")).unwrap();
    let before = r.list.len();
    assert_eq!(r.of(&gone), r.of(&gone));
    assert_eq!(r.list.len(), before + 1);
}
