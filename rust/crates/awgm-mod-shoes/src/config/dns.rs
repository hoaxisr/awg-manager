//! The `dns` block of the TUN entry: servers, hosts and Fake DNS.

use std::fmt::Write as _;

use super::*;

/// Rule source group that limits Fake DNS to names the rules send somewhere.
pub(super) const FAKE_DNS_GROUP: &str = "awgm-fake";

/// Names that hold a synthetic address at a time; shoes' own default.
const FAKE_DNS_ENTRIES: u64 = 65_536;

/// The TUN entry's `dns` block.
pub(super) fn dns(dns: &Dns) -> Result<String, Refused> {
    if dns.servers.is_empty() {
        return Err(at("dnsServers")(ConfigError::NoDnsServers));
    }
    let mut servers = Vec::new();
    for server in &dns.servers {
        let valid = ["udp://", "tcp://", "tls://", "https://", "h3://"]
            .iter()
            .any(|scheme| {
                server.strip_prefix(scheme).is_some_and(|rest| {
                    !rest.is_empty()
                        && rest
                            .chars()
                            .all(|c| !c.is_control() && !c.is_whitespace() && c != '"')
                })
            });
        if !valid {
            return Err(at("dnsServers")(ConfigError::InvalidDnsServer {
                value: server.clone(),
            }));
        }
        let encrypted = ["tls://", "https://", "h3://"]
            .iter()
            .find_map(|scheme| server.strip_prefix(scheme));
        let authority = encrypted.and_then(|rest| rest.split(['/', '?', '#']).next());
        if authority.is_some_and(|authority| authority.contains('[')) {
            return Err(at("dnsServers")(ConfigError::EncryptedDnsByIpv6 {
                value: server.clone(),
            }));
        }
        servers.push(quoted(server));
    }
    let mut out = format!("  dns:\n    servers: [{}]\n", servers.join(", "));

    let hosts = hosts(&dns.rewrites)?;
    if !hosts.is_empty() {
        out.push_str("    hosts:\n");
        for (name, addresses) in hosts {
            let addresses: Vec<String> = addresses
                .iter()
                .map(|address| quoted(&address.to_string()))
                .collect();
            writeln!(out, "      {}: [{}]", quoted(&name), addresses.join(", ")).expect("String");
        }
    }

    if let Some(fake) = &dns.fake_ip {
        let range = |value: &str, v4: bool| match cidr(value) {
            Some(range) if range.contains(':') != v4 => Ok(range),
            _ => Err(ConfigError::InvalidFakeRange {
                value: value.to_owned(),
            }),
        };
        let place = at("fakeIp.ipv4Range");
        let ipv4 = range(&fake.ipv4_range, true).map_err(&place)?;
        // shoes refuses more names than the pool has addresses, less the two
        // lowest and the broadcast one.
        let entries = ipv4
            .rsplit_once('/')
            .and_then(|(_, prefix)| prefix.parse::<u32>().ok())
            .map(|prefix| {
                (1u64 << (32 - prefix))
                    .saturating_sub(3)
                    .min(FAKE_DNS_ENTRIES)
            })
            .filter(|entries| *entries > 0)
            .ok_or_else(|| ConfigError::InvalidFakeRange {
                value: fake.ipv4_range.clone(),
            })
            .map_err(place)?;
        let ipv6 = fake
            .ipv6_range
            .as_deref()
            .map(|value| range(value, false))
            .transpose()
            .map_err(at("fakeIp.ipv6Range"))?;
        writeln!(out, "    fake_ip:\n      ipv4_range: {}", quoted(&ipv4)).expect("String");
        if let Some(ipv6) = ipv6 {
            writeln!(out, "      ipv6_range: {}", quoted(&ipv6)).expect("String");
        }
        writeln!(
            out,
            "      state_file: {}",
            quoted(absolute(&fake.state_file)?)
        )
        .expect("String");
        // Forwarding the family without a pool, or HTTPS and SVCB records with
        // their address hints, would hand out the real address and let the
        // client go around the tunnel.
        writeln!(
            out,
            "      max_entries: {entries}\n      missing_family: nodata\n      https_records: suppress\n      only_rule_source_group: {FAKE_DNS_GROUP}"
        )
        .expect("String");
    }
    Ok(out)
}
