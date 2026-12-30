//! Локальное реле в записи: значения, соседи и порт (B39–B43, B47).

use super::*;

const PORT: u16 = 13255;

/// nativewg через реле.
fn relayed(name: &str, port: u16) -> TunnelCreate {
    TunnelCreate { backend: Backend::NativeWg, relay_port: Some(port), ..new(name) }
}

fn at(ep: &str) -> TunnelEdit {
    let p = new("x").peer;
    let peer = PeerEdit { endpoint: ep.into(), public_key: p.public_key, preshared_key: None, allowed_ips: p.allowed_ips, persistent_keepalive: None };
    TunnelEdit { peer: Some(peer), ..TunnelEdit::default() }
}

fn port(p: u16) -> TunnelEdit {
    TunnelEdit { relay_port: Some(p), ..TunnelEdit::default() }
}

fn add(d: &mut CoreData, i: &str, c: TunnelCreate) -> Result<(), RecordError> {
    create(d, id(i), c, None, 1)
}

fn refused(r: Result<(), RecordError>, word: &str) {
    assert!(matches!(&r, Err(RecordError::Invalid(m)) if m.contains(word)), "{word}: {r:?}");
}

// Порт занят и выключенным туннелем: и создание, и правка — отказ, запись прежняя; свой порт себе не мешает. Мутация:
// проверять только создание / считать занятым свой → красный.
#[test]
fn tunnels_b39_port_belongs_to_one_tunnel() {
    let mut d = CoreData::default();
    add(&mut d, "t-aaaaaa", relayed("a", PORT)).unwrap();
    add(&mut d, "t-bbbbbb", relayed("b", PORT + 1)).unwrap();
    let before = d.clone();
    assert_eq!(add(&mut d, "t-cccccc", relayed("c", PORT)), Err(RecordError::RelayTaken(PORT)));
    assert_eq!(edit(&mut d, &id("t-bbbbbb"), port(PORT), None), Err(RecordError::RelayTaken(PORT)));
    assert_eq!(d, before);
    edit(&mut d, &id("t-aaaaaa"), port(PORT), None).unwrap();
}

// Диапазон и вид; правка без поля порта не меняет, а запись без реле ключа не получает. Мутация: снять любую из
// проверок / правка без поля снимает порт / ключ у каждой записи → красный.
#[test]
fn tunnels_b40_b41_port_range_backend_and_edit() {
    let mut d = CoreData::default();
    refused(add(&mut d, "t-aaaaaa", relayed("a", 1023)), "1024");
    refused(add(&mut d, "t-aaaaaa", TunnelCreate { backend: Backend::Kernel, ..relayed("a", PORT) }), "nativewg");
    add(&mut d, "t-aaaaaa", TunnelCreate { relay_port: None, ..relayed("a", PORT) }).unwrap();
    let text = |d: &CoreData| String::from_utf8(json(d)).unwrap();
    assert!(!text(&d).contains("relay"), "{}", text(&d));
    edit(&mut d, &id("t-aaaaaa"), port(1024), None).unwrap();
    edit(&mut d, &id("t-aaaaaa"), TunnelEdit { name: Some("b".into()), ..TunnelEdit::default() }, None).unwrap();
    assert_eq!(d.tunnels.get(&id("t-aaaaaa")).unwrap().relay_port(), Some(1024));
    assert!(text(&d).contains(r#""relayPort": 1024"#), "{}", text(&d));
}

// Сервером не бывает сам роутер и IPv6; у туннеля без реле — как прежде. Мутация: без проверки / проверка и без реле /
// только при создании → красный.
#[test]
fn tunnels_b42_server_is_name_or_real_v4() {
    let mut d = CoreData::default();
    add(&mut d, "t-aaaaaa", relayed("a", PORT)).unwrap();
    add(&mut d, "t-bbbbbb", TunnelCreate { relay_port: None, ..relayed("b", PORT) }).unwrap();
    for ep in ["127.0.0.1:13255", "[2001:db8::1]:51820", "169.254.1.1:1", "0.0.0.0:51820"] {
        let mut c = relayed("c", PORT + 1);
        c.peer.endpoint = ep.into();
        refused(add(&mut d, "t-cccccc", c), "настоящего сервера");
        refused(edit(&mut d, &id("t-aaaaaa"), at(ep), None), "настоящего сервера");
        edit(&mut d, &id("t-bbbbbb"), at(ep), None).unwrap();
        // И порт к такому серверу не добавить.
        refused(edit(&mut d, &id("t-bbbbbb"), port(PORT + 1), None), "настоящего сервера");
    }
    for ep in ["192.0.2.9:4500", "vpn.example:4500"] {
        edit(&mut d, &id("t-aaaaaa"), at(ep), None).unwrap();
    }
}

// Вместе с родителем — отказ при создании, при правке пути и при правке порта. Мутация: снять проверку → красный.
#[test]
fn tunnels_b43_relay_excludes_parent() {
    let mut d = CoreData::default();
    let native = |c: TunnelCreate| TunnelCreate { backend: Backend::NativeWg, ..c };
    add(&mut d, "t-aaaaaa", native(new("p"))).unwrap();
    add(&mut d, "t-bbbbbb", relayed("r", PORT)).unwrap();
    add(&mut d, "t-cccccc", native(child("c", "t-aaaaaa"))).unwrap();
    let before = d.clone();
    let both = TunnelCreate { wan: WanRef::Tunnel(id("t-aaaaaa")), ..relayed("x", PORT + 1) };
    refused(add(&mut d, "t-dddddd", both), "relayPort");
    let via = TunnelEdit { wan: Some(WanRef::Tunnel(id("t-aaaaaa"))), ..TunnelEdit::default() };
    refused(edit(&mut d, &id("t-bbbbbb"), via, None), "relayPort");
    refused(edit(&mut d, &id("t-cccccc"), port(PORT + 1), None), "relayPort");
    assert_eq!(d, before);
}
