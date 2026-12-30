//! The file as a whole: fixed entries and the order of the rules.

use super::*;

// B13, B18: the minimal file is the controller entry and the TUN entry;
// the host owns the device, UDP flows idle for 300 s, names are sniffed.
#[test]
fn b13_b18_minimal_file() {
    assert_eq!(
        render(&minimal()).expect("renders"),
        "- clash_api_path: \"/var/run/awgm-core/mod-shoes/clash.sock\"\n\
         \x20 secret: \"controller-secret\"\n\
         \n\
         - cache_file_path: \"/var/run/awgm-core/mod-shoes/selections.json\"\n\
         \n\
         - device_name: \"opkgtun0\"\n\
         \x20 name: awgm.tun\n\
         \x20 external_configuration: true\n\
         \x20 mtu: 1500\n\
         \x20 udp_idle_timeout_secs: 300\n\
         \x20 sniff: true\n\
         \x20 dns_hijack: true\n\
         \x20 dns:\n\
         \x20   servers: [\"udp://192.168.1.1\"]\n\
         \x20 rules:\n\
         \x20   - conditions: {ip_cidr: [\"10.0.0.0/8\", \"172.16.0.0/12\", \"192.168.0.0/16\", \"127.0.0.0/8\", \"169.254.0.0/16\", \"224.0.0.0/4\", \"0.0.0.0/32\", \"fc00::/7\", \"::1/128\", \"fe80::/10\", \"ff00::/8\", \"::/128\"]}\n\
         \x20     client_chain: {protocol: {type: direct}}\n\
         \x20     no_resolve: true\n\
         \x20   - conditions: {any_destination: true}\n\
         \x20     client_chain: {protocol: {type: direct}}\n"
    );
}

// B14-B17: the whole model in one file, byte for byte.
#[test]
fn b14_b17_full_file() {
    let expected = r#"- global_settings:
    dns_https_records: suppress

- clash_api_path: "/run/x/clash.sock"
  secret: "controller-secret"

- cache_file_path: "/run/x/selections.json"

- client_group: "via.t-7f3k2q"
  client_chains:
    - chain:
        - name: "t-7f3k2q"
          bind_interface: "opkgtun3"
          protocol: {type: direct}

- client_group: "via.t-work"
  client_chains:
    - chain:
        - name: "t-work"
          bind_interface: "nwg2"
          protocol: {type: direct}

- client_group: "spare"
  type: fallback
  url: "https://www.gstatic.com/generate_204"
  interval: 60
  lazy: false
  close_on_failure: true
  client_chains:
    - chain: "via.t-work"
    - chain: "via.t-7f3k2q"

- rule_source_group: awgm-fake
  rules:
    - {domain: ["awgm-fake.invalid"]}
    - {domain_suffix: ["example.com"]}
    - {name: "set", url: "https://lists.example/set.json", format: singbox_json, download: {client_chain: {protocol: {type: direct}}, bootstrap_url: system}}
    - {domain_suffix: ["example.com", "example.org"]}

- dns_group: awgm-dns
  dns_servers: ["udp://192.168.1.1"]
  hosts:
    "lan.example": ["192.168.1.1", "fd00::1"]
    "*.lan.example": ["192.168.1.1", "fd00::1"]
    "nas.example": ["192.168.1.10"]
    "node*.example": ["192.168.1.11"]
  fake_ip:
    ipv4_range: "198.18.0.0/15"
    ipv6_range: "fc00::/18"
    state_file: "/run/x/fake-ip.json"
    max_entries: 65536
    missing_family: nodata
    https_records: suppress
    only_rule_source_group: awgm-fake

- dns_group: awgm-judge
  dns_servers: [{url: "udp://127.0.0.1:53", timeout_secs: 3}, {url: "tcp://127.0.0.1:53", timeout_secs: 2}]
  hosts:
    "lan.example": ["192.168.1.1", "fd00::1"]
    "*.lan.example": ["192.168.1.1", "fd00::1"]
    "nas.example": ["192.168.1.10"]
    "node*.example": ["192.168.1.11"]
  fake_ip:
    ipv4_range: "240.0.0.0/8"
    ipv6_range: "100::/64"
    max_entries: 256
    missing_family: nodata
    https_records: suppress
    only_rule_source_group: awgm-fake

- path: "/run/x/judge.sock"
  protocol: {type: portforward, targets: "192.0.2.1:53"}
  dns: {servers: awgm-judge}
  rules: allow-all-direct

- path: "/run/x/fake.sock"
  protocol: {type: portforward, targets: "192.0.2.1:53"}
  dns: {servers: awgm-dns}
  rules: allow-all-direct

- device_name: "opkgtun0"
  name: awgm.tun
  external_configuration: true
  mtu: 1500
  udp_idle_timeout_secs: 300
  sniff: true
  dns_hijack: true
  dns: {servers: awgm-dns}
  rules:
    - conditions: {ip_cidr: ["10.0.0.0/8", "172.16.0.0/12", "192.168.0.0/16", "127.0.0.0/8", "169.254.0.0/16", "224.0.0.0/4", "0.0.0.0/32", "fc00::/7", "::1/128", "fe80::/10", "ff00::/8", "::/128"]}
      client_chain: {protocol: {type: direct}}
      no_resolve: true
    - conditions: {protocol: quic}
      action: block
    - conditions: {domain: ["direct.example"]}
      client_chain: {protocol: {type: direct}}
    - conditions: {all: [{source_ip_cidr: ["192.168.1.50/32", "192.168.1.64/26"]}, {any: [{domain_suffix: ["example.com"]}, {name: "set", url: "https://lists.example/set.json", format: singbox_json, download: {client_chain: {protocol: {type: direct}}, bootstrap_url: system}}, {ip_cidr: ["203.0.113.0/24", "2001:db8::/32"]}]}]}
      client_chain: "via.t-7f3k2q"
      no_resolve: true
    - conditions: {domain_suffix: ["example.com", "example.org"]}
      client_chain: "via.t-work"
    - conditions: {any_destination: true}
      client_chain: {protocol: {type: direct}}
"#;
    let mut config = full(Path::new("/run/x"));
    config.dns.suppress_https = true;
    config.groups = vec![group("spare", GroupKind::Fallback, &["t-work", "t-7f3k2q"])];
    assert_eq!(render(&config).expect("renders"), expected);
}

// B32: private destinations go direct before any rule of the user, even
// one that blocks everything they match, and without resolving names.
#[test]
fn b32_private_destinations_go_direct_first() {
    let mut config = minimal();
    config.rules = vec![Rule {
        ip_cidrs: strings(&["0.0.0.0/0"]),
        target: Target::Block,
        ..Rule::default()
    }];
    let yaml = render(&config).expect("renders");
    let (_, rules) = yaml.split_once("  rules:\n").expect("rules");
    assert!(
        rules.starts_with(
            "    - conditions: {ip_cidr: [\"10.0.0.0/8\", \"172.16.0.0/12\", \
             \"192.168.0.0/16\", \"127.0.0.0/8\", \"169.254.0.0/16\", \"224.0.0.0/4\", \
             \"0.0.0.0/32\", \"fc00::/7\", \"::1/128\", \"fe80::/10\", \"ff00::/8\", \
             \"::/128\"]}\n      client_chain: {protocol: {type: direct}}\n      \
             no_resolve: true\n    - conditions: {ip_cidr: [\"0.0.0.0/0\"]}\n"
        ),
        "{rules}"
    );
}

// B15: a rule that looks at addresses does not make shoes resolve names.
#[test]
fn b15_address_rules_do_not_resolve() {
    let mut config = minimal();
    config.rules = vec![Rule {
        ip_cidrs: strings(&["203.0.113.7"]),
        target: Target::Block,
        ..Rule::default()
    }];
    let yaml = render(&config).expect("renders");
    assert!(yaml.contains(
        "    - conditions: {ip_cidr: [\"203.0.113.7/32\"]}\n      action: block\n      no_resolve: true\n"
    ));
}
