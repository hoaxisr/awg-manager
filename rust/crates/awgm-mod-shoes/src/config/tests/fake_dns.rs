//! Fake DNS (B16).

use super::*;

// B16: only names that a rule sends somewhere other than direct get a
// synthetic address; the group is valid without any, and neither a family
// without a pool nor an HTTPS record gives a real address.
#[test]
fn b16_fake_dns_covers_only_diverted_names() {
    let mut config = minimal();
    config.dns.fake_ip = Some(FakeIp {
        ipv4_range: "198.18.0.0/15".to_owned(),
        ipv6_range: None,
        state_file: PathBuf::from("/run/x/fake-ip.json"),
    });
    config.rules = vec![Rule {
        domains: strings(&["direct.example"]),
        ..Rule::default()
    }];
    let yaml = render(&config).expect("renders");
    assert!(yaml.contains(
        "- rule_source_group: awgm-fake\n  rules:\n    - {domain: [\"awgm-fake.invalid\"]}\n\n"
    ));
    assert!(yaml.contains(
        "    fake_ip:\n      ipv4_range: \"198.18.0.0/15\"\n      state_file: \"/run/x/fake-ip.json\"\n      max_entries: 65536\n      missing_family: nodata\n      https_records: suppress\n      only_rule_source_group: awgm-fake\n"
    ));

    config.rules[0].target = Target::Block;
    let yaml = render(&config).expect("renders");
    assert!(yaml.contains(
        "    - {domain: [\"awgm-fake.invalid\"]}\n    - {domain: [\"direct.example\"]}\n\n"
    ));

    config.dns.fake_ip = None;
    let yaml = render(&config).expect("renders");
    assert!(!yaml.contains("fake"), "{yaml}");
    assert!(yaml.contains("  dns_hijack: true\n"), "{yaml}");
}

// B16: the number of names fits a small pool; a pool without room for one
// is refused.
#[test]
fn b16_fake_dns_entries_fit_the_pool() {
    let with = |range: &str| {
        let mut config = minimal();
        config.dns.fake_ip = Some(FakeIp {
            ipv4_range: range.to_owned(),
            ipv6_range: None,
            state_file: PathBuf::from("/run/x/fake-ip.json"),
        });
        render(&config)
    };
    for (range, entries) in [
        ("10.128.0.0/9", 65_536),
        ("198.20.0.0/16", 65_533),
        ("198.51.100.0/24", 253),
        ("198.51.100.0/30", 1),
    ] {
        let yaml = with(range).expect("renders");
        assert!(
            yaml.contains(&format!("      max_entries: {entries}\n")),
            "{yaml}"
        );
    }
    for range in ["198.51.100.0/31", "198.51.100.1"] {
        assert_eq!(
            with(range),
            Err(ConfigError::InvalidFakeRange {
                value: range.to_owned()
            })
        );
    }
}
