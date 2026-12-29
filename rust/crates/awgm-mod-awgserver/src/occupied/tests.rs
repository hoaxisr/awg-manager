//! Случаи `service_occupied` 2.x.

use serde_json::json;

use super::*;
use crate::data::Server;
use crate::fixtures::{iface, parse, record, server};
use crate::subnet::free_of;

fn ifaces() -> Vec<IfaceOut> {
    vec![
        iface("Bridge0", "Bridge", "Home", "192.168.1.1"),
        iface("Wireguard0", "Wireguard", "office [awgm:t-abcdef]", "10.99.0.1"),
        iface("Wireguard2", "Wireguard", "Дом [awgm:awgserver/s-0a1b2c3d]", "10.8.0.1"),
        iface("PPPoE0", "PPPoE", "", "93.184.216.34"),
    ]
}

fn routes() -> Value {
    json!([
        {"destination": "0.0.0.0/0", "interface": "PPPoE0"},
        {"destination": "default", "interface": "PPPoE0"},
        {"destination": "192.168.1.0/24", "interface": "Bridge0"},
        {"destination": "10.99.0.0/24", "interface": "Wireguard0"},
        {"destination": "10.8.0.0/24", "interface": "Wireguard2"},
        {"destination": "192.168.50.0/24", "interface": "Wireguard2"},
        {"destination": "172.20.0.0/16", "interface": "PPPoE0"},
    ])
}

/// Сервер «Дом» на `Wireguard2` с клиентом «Дача» и его сетью, и второй — «Офис».
fn data() -> Data {
    let mut first = record(server());
    first.peers[0].name = "Дача".into();
    first.peers[0].remote_subnets = vec!["192.168.50.0/24".into()];
    let mut second: Server = record(server());
    second.id = "s-00000002".parse().expect("id");
    second.name = "Офис".into();
    second.address = [10, 9, 0, 1].into();
    second.peers[0].remote_subnets = vec!["192.168.60.0/24".into()];
    let mut data = Data::default();
    let owned = json!({"link": {"ndms": "Wireguard2", "kernel": "nwg2"}, "staticNat": []});
    data.owned.insert(first.id.clone(), parse(owned));
    data.servers = vec![first, second];
    data
}

/// Кто занимает `net` при этой правке; «свободна» — никто.
fn owner(net: &str, editing: Editing<'_>) -> String {
    let data = data();
    let taken = occupied(Ok(routes()), &ifaces(), &data, editing).map_err(|e| e.1.message).expect("прочитано");
    free_of(Net::parse(net).expect("сеть"), &taken).map_or_else(|e| e.1.details.expect("details")["label"].as_str().expect("label").to_owned(), |()| "свободна".into())
}

// Мутации: любой источник не добавляется; подсеть интерфейса названа маршрутом; метка владельца
// в имени; маршрут по умолчанию считается: красный.
#[test]
fn occupied_b38_names_the_owner() {
    let cases = [
        ("192.168.1.0/25", "домашняя сеть Home"),
        ("10.99.0.5/32", "интерфейс office"),
        ("172.20.1.0/24", "маршрут через PPPoE0"),
        ("192.168.50.0/24", "клиент «Дача» сервера «Дом»"),
        ("10.9.0.0/24", "сервер «Офис»"),
        ("8.8.8.0/24", "свободна"),
    ];
    for (net, want) in cases {
        assert_eq!(owner(net, Editing::Create), want, "{net}");
    }
}

// Мутации: свои сети клиента или маршруты своего интерфейса в счёте; исключён клиент того же id
// на другом сервере; правка сервера не видит сетей своих клиентов: красный.
#[test]
fn occupied_b38_own_nets_do_not_count() {
    let (first, second) = (data().servers[0].id.clone(), data().servers[1].id.clone());
    let peer = Editing::Peer(&first, Some("p-1"));
    assert_eq!(owner("192.168.50.0/24", peer), "свободна");
    assert_eq!(owner("192.168.60.0/24", peer), "клиент «Ноутбук» сервера «Офис»");
    assert_eq!(owner("10.8.0.0/24", peer), "сервер «Дом»");
    assert_eq!(owner("192.168.50.0/24", Editing::Peer(&first, None)), "клиент «Дача» сервера «Дом»");
    // Интерфейс «Офиса» модулю не назван (нет в `owned`): маршруты чужого ему интерфейса в счёте.
    assert_eq!(owner("192.168.50.0/24", Editing::Peer(&second, Some("p-1"))), "клиент «Дача» сервера «Дом»");
    assert_eq!(owner("10.8.0.0/24", Editing::Server(&first)), "свободна");
    assert_eq!(owner("192.168.50.0/24", Editing::Server(&first)), "клиент «Дача» сервера «Дом»");
}

// «Чтение не удалось» и неразобранный ответ — отказ, а не пустой список. Мутации: `unwrap_or_default`
// на чтении; не-массив как пустой; непонятная запись пропускается: красный.
#[test]
fn occupied_b38_unread_routes_refuse() {
    let refused = |routes: Result<Value, CoreError>| occupied(routes, &ifaces(), &data(), Editing::Create).err().map(|e| e.0.as_u16());
    assert_eq!(refused(Err(CoreError::Transport("обрыв".into()))), Some(503));
    for wrong in [json!({}), json!(null), json!([{"interface": "PPPoE0"}]), json!([{"destination": "x"}])] {
        assert_eq!(refused(Ok(wrong.clone())), Some(503), "{wrong}");
    }
    assert_eq!(refused(Ok(json!([]))), None);
}
