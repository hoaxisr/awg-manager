//! Configurations the tests start from.

use super::*;

pub(super) fn strings(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

pub(super) fn addresses(values: &[&str]) -> Vec<IpAddr> {
    values
        .iter()
        .map(|value| value.parse().expect("an address"))
        .collect()
}

pub(super) fn rewrite(pattern: &str, to: &[&str]) -> Rewrite {
    Rewrite {
        pattern: pattern.to_owned(),
        addresses: addresses(to),
    }
}

/// The smallest configuration that renders.
pub(super) fn minimal() -> EngineConfig {
    EngineConfig {
        tun: Tun {
            device: "opkgtun0".to_owned(),
            mtu: 1500,
        },
        controller: Controller {
            socket: PathBuf::from("/var/run/awgm-core/mod-shoes/clash.sock"),
            selection_file: PathBuf::from("/var/run/awgm-core/mod-shoes/selections.json"),
            secret: Secret::new("controller-secret"),
        },
        dns: Dns {
            servers: strings(&["udp://192.168.1.1"]),
            rewrites: Vec::new(),
            fake_ip: None,
            suppress_https: false,
        },
        tunnels: Vec::new(),
        proxies: Vec::new(),
        groups: Vec::new(),
        rules: Vec::new(),
        rest: Target::Direct,
        rule_cache_dir: None,
        check: None,
    }
}

/// A configuration that uses every part of the model. `dir` holds the
/// rule-set file and the controller socket.
pub(crate) fn full(dir: &Path) -> EngineConfig {
    let mut config = minimal();
    config.controller.socket = dir.join("clash.sock");
    config.controller.selection_file = dir.join("selections.json");
    config.dns.rewrites = vec![
        rewrite("*.lan.example", &["192.168.1.1", "fd00::1"]),
        rewrite("nas.example", &["192.168.1.10"]),
        rewrite("node*.example", &["192.168.1.11"]),
    ];
    config.dns.fake_ip = Some(FakeIp {
        ipv4_range: "198.18.0.0/15".to_owned(),
        ipv6_range: Some("fc00::/18".to_owned()),
        state_file: dir.join("fake-ip.json"),
    });
    config.tunnels = vec![
        Tunnel {
            tag: "t-7f3k2q".to_owned(),
            interface: "opkgtun3".to_owned(),
        },
        Tunnel {
            tag: "t-work".to_owned(),
            interface: "nwg2".to_owned(),
        },
    ];
    config.rules = vec![
        Rule {
            quic: true,
            target: Target::Block,
            ..Rule::default()
        },
        Rule {
            domains: strings(&["Direct.Example."]),
            target: Target::Direct,
            ..Rule::default()
        },
        Rule {
            sources: strings(&["192.168.1.50", "192.168.1.64/26"]),
            domain_suffixes: strings(&["example.com"]),
            ip_cidrs: strings(&["203.0.113.0/24", "2001:db8::/32"]),
            rule_sets: vec![RuleSet::Remote {
                name: "set".to_owned(),
                url: "https://lists.example/set.json".to_owned(),
                format: RuleSetFormat::Source,
                update_interval: None,
                via: Target::Direct,
            }],
            target: Target::Tunnel("t-7f3k2q".to_owned()),
            ..Rule::default()
        },
        Rule {
            domain_suffixes: strings(&["example.com", "example.org"]),
            target: Target::Tunnel("t-work".to_owned()),
            ..Rule::default()
        },
    ];
    config
}

pub(super) fn error(config: &EngineConfig) -> ConfigError {
    render(config).expect_err("the configuration is refused")
}

pub(super) fn remote(url: &str, update_interval: Option<&str>, via: Target) -> RuleSet {
    RuleSet::Remote {
        name: "ads".to_owned(),
        url: url.to_owned(),
        format: RuleSetFormat::Binary,
        update_interval: update_interval.map(str::to_owned),
        via,
    }
}

pub(super) fn with_remote(set: RuleSet) -> EngineConfig {
    let mut config = minimal();
    config.tunnels = vec![Tunnel {
        tag: "t1".to_owned(),
        interface: "nwg0".to_owned(),
    }];
    config.rules = vec![Rule {
        rule_sets: vec![set],
        target: Target::Block,
        ..Rule::default()
    }];
    config
}

pub(super) fn hosts_of(rewrites: Vec<Rewrite>) -> Vec<(String, Vec<IpAddr>)> {
    hosts(&rewrites).expect("the rewrites translate")
}

pub(super) fn host(name: &str, to: &[&str]) -> (String, Vec<IpAddr>) {
    (name.to_owned(), addresses(to))
}

pub(super) fn group(tag: &str, kind: GroupKind, members: &[&str]) -> Group {
    Group {
        tag: tag.to_owned(),
        kind,
        members: members.iter().map(|tag| GroupMember::Tunnel((*tag).to_owned())).collect(),
    }
}

pub(super) fn with_groups(groups: Vec<Group>) -> EngineConfig {
    let mut config = full(Path::new("/run/x"));
    config.groups = groups;
    config
}
