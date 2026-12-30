//! What is refused, what is hidden, and how a change is applied.

use super::*;

// B19: every invalid part refuses the whole configuration and names itself.
#[test]
fn b19_invalid_parts_are_refused() {
    let edit = |change: fn(&mut EngineConfig)| {
        let mut config = full(Path::new("/run/x"));
        change(&mut config);
        error(&config)
    };
    let invalid_interface = |value: &str| ConfigError::InvalidInterface {
        value: value.to_owned(),
    };

    assert_eq!(edit(|c| c.tun.device.clear()), invalid_interface(""));
    assert_eq!(
        edit(|c| c.tun.device = "sixteen-chars-xx".to_owned()),
        invalid_interface("sixteen-chars-xx")
    );
    assert_eq!(
        edit(|c| c.tunnels[0].interface = "a b".to_owned()),
        invalid_interface("a b")
    );
    assert_eq!(
        edit(|c| c.controller.socket = PathBuf::from("clash.sock")),
        ConfigError::InvalidPath {
            path: PathBuf::from("clash.sock")
        }
    );
    assert_eq!(
        edit(|c| c.controller.secret = Secret::new("")),
        ConfigError::InvalidSecret
    );
    for secret in ["a\nb", "a ", "\u{e9}"] {
        let mut config = minimal();
        config.controller.secret = Secret::new(secret);
        assert_eq!(error(&config), ConfigError::InvalidSecret);
    }
    assert_eq!(edit(|c| c.dns.servers.clear()), ConfigError::NoDnsServers);
    for server in ["192.168.1.1", "udp://", "system", "tls://a b"] {
        let mut config = minimal();
        config.dns.servers = strings(&[server]);
        assert_eq!(
            error(&config),
            ConfigError::InvalidDnsServer {
                value: server.to_owned()
            }
        );
    }
    for (server, shown) in [
        ("https://[2001:db8::53]/dns-query", "https://[2001:db8::53]"),
        ("tls://[2001:db8::53]:853", "tls://[2001:db8::53]:853"),
        ("h3://[2001:db8::53]/dns-query", "h3://[2001:db8::53]"),
    ] {
        let mut config = minimal();
        config.dns.servers = strings(&["https://1.1.1.1/dns-query", server]);
        assert_eq!(
            error(&config),
            ConfigError::EncryptedDnsByIpv6 {
                value: shown.to_owned()
            }
        );
    }
    // The path of a DoH server can be personal: a refusal names the server alone.
    for (server, shown) in [
        ("https://u:p@[2001:db8::53]/dns-query/me?t=1", "https://[2001:db8::53]"),
        ("https://u:p@dns.example/me key", "https://dns.example"),
        ("dns.example/me", "dns.example"),
    ] {
        let mut config = minimal();
        config.dns.servers = strings(&[server]);
        let refused = error(&config).to_string();
        assert!(refused.contains(&format!("{shown:?}")), "{refused}");
    }
    let mut config = minimal();
    config.dns.servers = strings(&[
        "udp://[2001:db8::53]",
        "tcp://[2001:db8::53]:53",
        "https://dns.example/[a]",
    ]);
    render(&config).expect("renders");
    assert_eq!(
        edit(|c| c.dns.fake_ip.as_mut().expect("set").ipv4_range = "fc00::/18".to_owned()),
        ConfigError::InvalidFakeRange {
            value: "fc00::/18".to_owned()
        }
    );
    assert_eq!(
        edit(|c| c.dns.fake_ip.as_mut().expect("set").ipv6_range =
            Some("198.18.0.0/15".to_owned())),
        ConfigError::InvalidFakeRange {
            value: "198.18.0.0/15".to_owned()
        }
    );
    assert_eq!(
        edit(|c| c.tunnels[1].tag = "has.dot".to_owned()),
        ConfigError::InvalidTunnelTag {
            tag: "has.dot".to_owned()
        }
    );
    assert_eq!(
        edit(|c| c.tunnels[1].tag = "DIRECT".to_owned()),
        ConfigError::InvalidTunnelTag {
            tag: "DIRECT".to_owned()
        }
    );
    assert_eq!(
        edit(|c| c.rules[2].sources[0] = "::ffff:192.0.2.1".to_owned()),
        ConfigError::InvalidCidr {
            rule: 2,
            value: "::ffff:192.0.2.1".to_owned()
        }
    );
    assert_eq!(
        edit(|c| c.tunnels[1].tag = "t-7f3k2q".to_owned()),
        ConfigError::DuplicateTunnelTag {
            tag: "t-7f3k2q".to_owned()
        }
    );
    assert_eq!(
        edit(|c| c.rules[1] = Rule::default()),
        ConfigError::EmptyRule { rule: 1 }
    );
    assert_eq!(
        edit(|c| c.rules[3].target = Target::Tunnel("gone".to_owned())),
        ConfigError::UnknownTunnel {
            tag: "gone".to_owned()
        }
    );
    assert_eq!(
        edit(|c| c.rules[2].sources[1] = "192.168.1.64/33".to_owned()),
        ConfigError::InvalidCidr {
            rule: 2,
            value: "192.168.1.64/33".to_owned()
        }
    );
    assert_eq!(
        edit(|c| c.rules[2].ip_cidrs[0] = "example.com".to_owned()),
        ConfigError::InvalidCidr {
            rule: 2,
            value: "example.com".to_owned()
        }
    );
    for name in ["*.example.com", ".example.com", "a..b", "exa mple.com", ""] {
        let mut config = full(Path::new("/run/x"));
        config.rules[3].domain_suffixes[0] = name.to_owned();
        assert_eq!(
            error(&config),
            ConfigError::InvalidDomain {
                rule: 3,
                value: name.to_owned()
            }
        );
    }
}

// B18: a secret with YAML metacharacters stays one scalar.
#[test]
fn b18_secret_is_quoted() {
    let mut config = minimal();
    config.controller.secret = Secret::new(r#"a"b\c: #d"#);
    let yaml = render(&config).expect("renders");
    assert!(yaml.contains("  secret: \"a\\\"b\\\\c: #d\"\n"), "{yaml}");
}

// B20: the secret does not show in Debug output of the model.
#[test]
fn b20_debug_hides_the_secret() {
    let debug = format!("{:?}", minimal());
    assert!(!debug.contains("controller-secret"), "{debug}");
    assert!(debug.contains("Secret(***)"), "{debug}");
}

// B10: equal configurations need nothing; the controller, the Fake DNS
// pools and the device need a restart, anything else a reload.
#[test]
fn b10_apply_kind() {
    let running = full(Path::new("/run/x"));
    assert_eq!(apply_kind(&running, &running.clone()), Apply::Unchanged);

    let mut wanted = running.clone();
    wanted.rules.pop();
    assert_eq!(apply_kind(&running, &wanted), Apply::Reload);
    wanted = running.clone();
    wanted.tun.mtu = 1400;
    assert_eq!(apply_kind(&running, &wanted), Apply::Reload);

    wanted = running.clone();
    wanted.controller.secret = Secret::new("another");
    assert_eq!(apply_kind(&running, &wanted), Apply::Restart);
    wanted.rules.pop();
    assert_eq!(apply_kind(&running, &wanted), Apply::Restart);

    wanted = running.clone();
    wanted.dns.fake_ip = None;
    assert_eq!(apply_kind(&running, &wanted), Apply::Restart);
    wanted = running.clone();
    wanted.tun.device = "opkgtun1".to_owned();
    assert_eq!(apply_kind(&running, &wanted), Apply::Restart);
    wanted = running.clone();
    wanted.rule_cache_dir = Some(PathBuf::from("/opt/var/rules"));
    assert_eq!(apply_kind(&running, &wanted), Apply::Restart);
}
