//! What the DNS proxy asks shoes (B93).

use super::*;

// B93: without IPv6 in the model the judging pool has none either; the groups
// and the sockets stand between the rule group and the TUN entry.
#[test]
fn b93_groups_and_sockets_without_ipv6() {
    let mut config = minimal();
    config.controller.socket = PathBuf::from("/run/x/clash.sock");
    config.dns.rewrites = vec![rewrite("nas.example", &["192.168.1.10"])];
    config.dns.fake_ip = Some(FakeIp {
        ipv4_range: "198.18.0.0/15".to_owned(),
        ipv6_range: None,
        state_file: PathBuf::from("/run/x/fake-ip.json"),
    });
    let expected = concat!(
        r#"
- dns_group: awgm-dns
  dns_servers: ["udp://192.168.1.1"]
  hosts:
    "nas.example": ["192.168.1.10"]
  fake_ip:
    ipv4_range: "198.18.0.0/15"
    state_file: "/run/x/fake-ip.json"
    max_entries: 65536
    missing_family: nodata
    https_records: suppress
    only_rule_source_group: awgm-fake

- dns_group: awgm-judge
  dns_servers: [{url: "udp://127.0.0.1:53", timeout_secs: 3}, {url: "tcp://127.0.0.1:53", timeout_secs: 2}]
  hosts:
    "nas.example": ["192.168.1.10"]
  fake_ip:
    ipv4_range: "240.0.0.0/8"
    max_entries: 256
    missing_family: nodata
    https_records: suppress
    only_rule_source_group: awgm-fake

"#,
        sockets_and_tun!()
    );
    let yaml = render(&config).expect("renders");
    assert!(yaml.contains(expected), "{yaml}");
}

// B93, B102: without Fake DNS there is neither a judging group nor a socket, and
// the group of the TUN has its name all the same.
#[test]
fn b93_no_fake_dns_no_judging() {
    let mut config = full(Path::new("/run/x"));
    config.dns.fake_ip = None;
    let yaml = render(&config).expect("renders");
    for absent in ["awgm-judge", "fake_ip", "portforward", ".sock\"\n  protocol", "240.0.0.0"] {
        assert!(!yaml.contains(absent), "{absent}: {yaml}");
    }
    assert!(
        yaml.contains(
            "- dns_group: awgm-dns\n  dns_servers: [\"udp://192.168.1.1\"]\n  hosts:\n    \"lan.example\": [\"192.168.1.1\", \"fd00::1\"]\n"
        ),
        "{yaml}"
    );
    assert!(yaml.contains("  dns: {servers: awgm-dns}\n"), "{yaml}");
    // And what only Fake DNS needs is not refused.
    config.dns.rewrites = vec![rewrite("a.example", &["240.1.2.3"])];
    render(&config).expect("renders");
}

// B93: the pools of the judging group belong to the module.
#[test]
fn b93_judging_pools_are_refused() {
    let place = |edit: fn(&mut EngineConfig)| {
        let mut config = full(Path::new("/run/x"));
        edit(&mut config);
        let refused = render_placed(&config).expect_err("refused");
        let ConfigError::InJudgingPool { value } = refused.error else {
            panic!("{:?}", refused.error);
        };
        (refused.field.expect("a place"), value)
    };
    let expect = |field: &str, value: &str| (field.to_owned(), value.to_owned());
    assert_eq!(
        place(|c| c.dns.fake_ip.as_mut().expect("set").ipv4_range = "240.5.0.0/16".to_owned()),
        expect("fakeIp.ipv4Range", "240.5.0.0/16")
    );
    assert_eq!(
        place(|c| c.dns.fake_ip.as_mut().expect("set").ipv4_range = "224.0.0.0/3".to_owned()),
        expect("fakeIp.ipv4Range", "224.0.0.0/3")
    );
    assert_eq!(
        place(|c| c.dns.fake_ip.as_mut().expect("set").ipv6_range = Some("100::/96".to_owned())),
        expect("fakeIp.ipv6Range", "100::/96")
    );
    assert_eq!(
        place(|c| c.dns.rewrites[1] = rewrite("nas.example", &["192.168.1.10", "240.1.2.3"])),
        expect("rewrites[1]", "240.1.2.3")
    );
    assert_eq!(
        place(|c| c.dns.rewrites[0] = rewrite("*.lan.example", &["::ffff:240.1.2.3"])),
        expect("rewrites[0]", "240.1.2.3")
    );
    assert_eq!(
        place(|c| c.dns.servers = strings(&["udp://192.168.1.1", "udp://240.0.0.9"])),
        expect("dnsServers", "udp://240.0.0.9")
    );
    assert_eq!(
        place(|c| c.dns.servers = strings(&["udp://9.9.9.9", "udp://[100::1]"])),
        expect("dnsServers", "udp://[100::1]")
    );
    assert_eq!(
        place(|c| c.dns.servers = strings(&["https://240.0.0.9/me?t=1"])),
        expect("dnsServers", "https://240.0.0.9")
    );
}

// B93: a socket path that shoes would not bind is refused: `shoes check`
// takes it.
#[test]
fn b93_socket_path_fits_sun_len() {
    let with = |length: usize| {
        let mut config = full(Path::new("/run/x"));
        let dir = "d".repeat(length - "//judge.sock".len());
        config.controller.socket = PathBuf::from(format!("/{dir}/clash.sock"));
        render(&config)
    };
    with(107).expect("renders");
    let path = PathBuf::from(format!("/{}/judge.sock", "d".repeat(96)));
    assert_eq!(path.as_os_str().len(), 108);
    assert_eq!(with(108), Err(ConfigError::SocketPathTooLong { path }));
}
