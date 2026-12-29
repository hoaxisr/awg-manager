//! Случаи `service_occupied` 2.x.

use serde_json::json;

use super::*;
use crate::data::Server;
use crate::fixtures::{SHOW_IP_POLICY, SHOW_IP_ROUTE, iface, parse, record, server};
use crate::subnet::free_of;

fn ifaces() -> Vec<IfaceOut> {
    vec![
        iface("Bridge0", "Bridge", "Home", "192.168.1.1", "255.255.255.0"),
        iface("Wireguard0", "Wireguard", "office [awgm:t-abcdef]", "10.99.0.1", "255.255.255.0"),
        iface("Wireguard2", "Wireguard", "Дом [awgm:awgserver/s-0a1b2c3d]", "10.8.0.1", "255.255.255.0"),
        iface("PPPoE0", "PPPoE", "", "93.184.216.34", "255.255.255.255"),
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
    let taken = occupied(Ok(routes()), Ok(json!([])), &ifaces(), &data, editing).map_err(|e| e.1.message).expect("прочитано");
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
    let refused = |routes: Result<Value, CoreError>| occupied(routes, Ok(json!([])), &ifaces(), &data(), Editing::Create).err().map(|e| e.0.as_u16());
    assert_eq!(refused(Err(CoreError::Transport("обрыв".into()))), Some(503));
    for wrong in [json!({}), json!(null), json!([{"interface": "PPPoE0"}]), json!([{"destination": "x"}])] {
        assert_eq!(refused(Ok(wrong.clone())), Some(503), "{wrong}");
    }
    assert_eq!(refused(Ok(json!([]))), None);
}

/// Подписи пересечений с `net` при пустом модуле.
fn labels(routes: Value, statics: Value, ifaces: &[IfaceOut], net: &str) -> Vec<String> {
    let taken = occupied(Ok(routes), Ok(statics), ifaces, &Data::default(), Editing::Create).map_err(|e| e.1.message).expect("прочитано");
    let net = Net::parse(net).expect("сеть");
    taken.into_iter().filter(|o| o.net.overlaps(&net)).map(|o| o.label).collect()
}

// Снимок KN-1810: адресов OpkgTun0 и Wireguard0 в `show/ip/route` нет. Мутации: интерфейсы не в счёте;
// маска не читается; без маски адрес пропущен; повтор сети добавляется: красный.
#[test]
fn occupied_b38_interfaces_missing_from_the_table() {
    let snapshot: Value = serde_json::from_str(SHOW_IP_ROUTE).expect("снимок");
    let policy: Value = serde_json::from_str(SHOW_IP_POLICY).expect("снимок");
    assert_eq!(policy["Policy0"]["route4"]["route"], snapshot);
    let ifaces = [
        iface("Bridge0", "Bridge", "Home", "192.168.0.1", "255.255.255.0"),
        iface("OpkgTun0", "OpkgTun", "", "203.0.113.1", "255.255.255.255"),
        iface("Wireguard0", "Wireguard", "office", "172.16.0.2", ""),
        iface("Wireguard1", "Wireguard", "lab", "10.66.0.1", "255.255.255.0"),
    ];
    let of = |net| labels(snapshot.clone(), json!([]), &ifaces, net);
    assert_eq!(of("203.0.113.0/24"), ["интерфейс OpkgTun0"]);
    assert_eq!(of("172.16.0.0/24"), ["интерфейс office"]);
    assert_eq!(of("10.66.0.200/32"), ["интерфейс lab"]);
    assert_eq!(of("192.168.0.0/24"), ["домашняя сеть Home"]);
    assert!(of("10.10.0.0/24").is_empty());
}

// Статические маршруты опущенных интерфейсов есть только в настройках. Мутации: `ip/route` не в счёте;
// маршрут по умолчанию из настроек отвергает всё; свой интерфейс в счёте; отказ чтения или чужая
// форма — «занятых нет»: красный.
#[test]
fn occupied_b38_static_routes_of_down_interfaces() {
    let statics = json!([
        {"network": "10.55.0.0", "mask": "255.255.255.0", "interface": "Wireguard9"},
        {"host": "10.56.0.1", "interface": "Wireguard9"},
        {"network": "192.168.1.0", "mask": "255.255.255.0", "interface": "PPPoE0"},
        {"default": true, "interface": "PPPoE0"},
    ]);
    let of = |net| labels(json!([]), statics.clone(), &ifaces(), net);
    assert_eq!(of("10.55.0.0/16"), ["маршрут через Wireguard9"]);
    assert_eq!(of("10.56.0.1/32"), ["маршрут через Wireguard9"]);
    // Та же сеть у интерфейса и маршрутом: называется интерфейс, один раз.
    assert_eq!(of("192.168.1.0/24"), ["домашняя сеть Home"]);
    let data = data();
    let own = json!([{"host": "10.57.0.1", "interface": "Wireguard2"}]);
    let taken = occupied(Ok(json!([])), Ok(own), &[], &data, Editing::Server(&data.servers[0].id)).map_err(|e| e.1.message).expect("прочитано");
    assert!(taken.iter().all(|o| !o.router));
    let refused = |statics| occupied(Ok(json!([])), statics, &[], &data, Editing::Create).err().map(|e| e.0.as_u16());
    assert_eq!(refused(Err(CoreError::Transport("обрыв".into()))), Some(503));
    assert_eq!(refused(Ok(json!([{"interface": "PPPoE0"}]))), Some(503));
    assert_eq!(refused(Ok(json!({}))), None);
}
