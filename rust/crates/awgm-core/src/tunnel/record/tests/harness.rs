//! Заготовки тестов записи: значения и сборщики.

use super::*;

pub(super) const KEY_A: &str = "AAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAAA=";
pub(super) const KEY_B: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
pub(super) const KEY_C: &str = "CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCA=";

pub(super) fn id(s: &str) -> TunnelId {
    s.parse().unwrap()
}

pub(super) fn new(name: &str) -> TunnelCreate {
    TunnelCreate {
        name: name.into(),
        enabled: false,
        backend: Backend::Kernel,
        default_route: false,
        wan: WanRef::Auto,
        interface: AwgInterface {
            private_key: KEY_A.into(),
            addresses: vec!["10.0.0.2/32".into(), "fd00::2/128".into()],
            mtu: 1420,
            dns: vec!["1.1.1.1".parse().unwrap()],
            awg: AwgParams { jc: 4, h1: "1".into(), i1: "<b 0x01>".into(), ..AwgParams::default() },
        },
        peer: AwgPeer {
            public_key: KEY_B.into(),
            preshared_key: Some(KEY_C.into()),
            endpoint: "vpn.example.net:51820".into(),
            allowed_ips: vec!["0.0.0.0/0".into(), "::/0".into()],
            persistent_keepalive: Some("25".into()),
        },
        relay_port: None,
        check: None,
    }
}

pub(super) fn with(ids: &[&str]) -> CoreData {
    let mut d = CoreData::default();
    for (n, i) in ids.iter().enumerate() {
        create(&mut d, id(i), new(&format!("tun{n}")), None, 1_700_000_000 + n as u64).unwrap();
    }
    d
}

pub(super) fn child(name: &str, parent: &str) -> TunnelCreate {
    TunnelCreate { wan: WanRef::Tunnel(id(parent)), ..new(name) }
}

pub(super) fn link() -> Link {
    Link::from_system(Backend::Kernel, "OpkgTun3".into(), "opkgtun3".into())
}

pub(super) fn route() -> EndpointRoute {
    EndpointRoute { ip: "203.0.113.5".parse().unwrap(), dev: "ppp0".into(), wan: Some("PPPoE0".into()), guard: true, parent: None }
}

pub(super) fn full_edit() -> TunnelEdit {
    TunnelEdit {
        name: Some("renamed".into()),
        default_route: Some(true),
        wan: Some(WanRef::Iface("PPPoE0".into())),
        interface: Some(InterfaceEdit {
            private_key: Some(KEY_C.into()),
            addresses: vec!["10.9.9.2/24".into()],
            mtu: 1280,
            dns: vec![],
            awg: AwgParams::default(),
        }),
        peer: Some(PeerEdit {
            public_key: KEY_A.into(),
            preshared_key: Some(KEY_B.into()),
            endpoint: "[2001:db8::1]:443".into(),
            allowed_ips: vec!["10.0.0.0/8".into()],
            persistent_keepalive: None,
        }),
        relay_port: None,
        check: Some(CheckEdit { interval_sec: Some(60), ..CheckEdit::default() }),
    }
}

pub(super) fn json(d: &CoreData) -> Vec<u8> {
    serde_json::to_vec_pretty(d).unwrap()
}
