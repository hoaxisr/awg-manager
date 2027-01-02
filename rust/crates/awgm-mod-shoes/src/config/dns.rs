//! The DNS settings of shoes: servers, hosts and Fake DNS.

use crate::rulelist::shown_origin;
use std::fmt::Write as _;
use std::path::Path;

use super::judge::{DNS_GROUP, entries, outside_pools};
use super::*;

/// Rule source group that limits Fake DNS to names the rules send somewhere.
pub(super) const FAKE_DNS_GROUP: &str = "awgm-fake";

/// Names that hold a synthetic address at a time; shoes' own default.
const FAKE_DNS_ENTRIES: u64 = 65_536;

pub(super) struct Pool<'a> {
    pub(super) ipv4: &'a str,
    pub(super) ipv6: Option<&'a str>,
    pub(super) state_file: Option<&'a str>,
    pub(super) entries: u64,
}

/// A DNS group. shoes reports the health of one by its name (B102).
pub(super) fn dns_group(name: &str, servers: &str, hosts: &str, pool: Option<&Pool>) -> String {
    let mut out = format!("- dns_group: {name}\n  dns_servers: [{servers}]\n");
    if !hosts.is_empty() {
        out.push_str("  hosts:\n");
        for line in hosts.lines() {
            writeln!(out, "    {line}").expect("String");
        }
    }
    let Some(pool) = pool else { return out };
    writeln!(out, "  fake_ip:\n    ipv4_range: {}", quoted(pool.ipv4)).expect("String");
    if let Some(ipv6) = pool.ipv6 {
        writeln!(out, "    ipv6_range: {}", quoted(ipv6)).expect("String");
    }
    if let Some(file) = pool.state_file {
        writeln!(out, "    state_file: {}", quoted(file)).expect("String");
    }
    // Forwarding the family without a pool, or HTTPS and SVCB records with
    // their address hints, would hand out the real address and let the
    // client go around the tunnel.
    writeln!(
        out,
        "    max_entries: {}\n    missing_family: nodata\n    https_records: suppress\n    only_rule_source_group: {FAKE_DNS_GROUP}",
        pool.entries
    )
    .expect("String");
    out
}

/// The entries ahead of the TUN entry: its DNS group, which with Fake DNS it
/// shares with `fake.sock` in `run_dir`, and what judges names then.
pub(super) fn dns(dns: &Dns, run_dir: &Path) -> Result<String, Refused> {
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
                value: shown_origin(server),
            }));
        }
        let encrypted = ["tls://", "https://", "h3://"]
            .iter()
            .find_map(|scheme| server.strip_prefix(scheme));
        let authority = encrypted.and_then(|rest| rest.split(['/', '?', '#']).next());
        if authority.is_some_and(|authority| authority.contains('[')) {
            return Err(at("dnsServers")(ConfigError::EncryptedDnsByIpv6 {
                value: shown_origin(server),
            }));
        }
        servers.push(quoted(server));
    }
    let servers = servers.join(", ");

    let mut names = String::new();
    for (name, addresses) in hosts(&dns.rewrites)? {
        let addresses: Vec<String> = addresses
            .iter()
            .map(|address| quoted(&address.to_string()))
            .collect();
        writeln!(names, "{}: [{}]", quoted(&name), addresses.join(", ")).expect("String");
    }

    let Some(fake) = &dns.fake_ip else {
        return Ok(dns_group(DNS_GROUP, &servers, &names, None) + "\n");
    };
    let range = |value: &str, v4: bool| match cidr(value) {
        Some(range) if range.contains(':') != v4 => Ok(range),
        _ => Err(ConfigError::InvalidFakeRange {
            value: value.to_owned(),
        }),
    };
    let place = at("fakeIp.ipv4Range");
    let pool_v4 = range(&fake.ipv4_range, true).map_err(&place)?;
    // shoes refuses more names than the pool has addresses, less the two
    // lowest and the broadcast one.
    let size = pool_v4
        .rsplit_once('/')
        .and_then(|(_, prefix)| prefix.parse::<u32>().ok())
        .map(|prefix| {
            (1u64 << (32 - prefix))
                .saturating_sub(3)
                .min(FAKE_DNS_ENTRIES)
        })
        .filter(|size| *size > 0)
        .ok_or_else(|| ConfigError::InvalidFakeRange {
            value: fake.ipv4_range.clone(),
        })
        .map_err(place)?;
    let pool_v6 = fake
        .ipv6_range
        .as_deref()
        .map(|value| range(value, false))
        .transpose()
        .map_err(at("fakeIp.ipv6Range"))?;
    outside_pools(dns, fake)?;
    let pool = Pool {
        ipv4: &pool_v4,
        ipv6: pool_v6.as_deref(),
        state_file: Some(absolute(&fake.state_file)?),
        entries: size,
    };
    let judge = entries(run_dir, &names, pool_v6.is_some())?;
    Ok(format!("{}\n{judge}", dns_group(DNS_GROUP, &servers, &names, Some(&pool))))
}
