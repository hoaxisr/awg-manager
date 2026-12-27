//! The whole shoes YAML file.

use std::fmt::Write as _;

use super::*;

/// Seconds a UDP flow through the TUN may stay silent.
///
/// AWG Manager's value for sing-box is `5m0s`
/// (`internal/singbox/router/service_lifecycle.go`); shoes' own default is 120.
const UDP_IDLE_TIMEOUT_SECS: u32 = 300;

/// A reserved name that no client asks for, always present in the group.
///
/// shoes refuses a group without domain conditions, and the module cannot tell
/// whether a rule-set file lists names or only addresses.
const FAKE_DNS_PLACEHOLDER: &str = "awgm-fake.invalid";

/// Name of the TUN entry in the controller. Tags have no dot, so it cannot
/// collide with one; the name shoes would generate, `tun-<n>`, could.
const TUN_NAME: &str = "awgm.tun";

/// Checks the configuration and renders it as shoes YAML.
///
/// The result holds the controller secret: write it only to a 0600 file in the
/// module's run directory ([`crate::ConfigFile`]) and never log it.
pub fn render(config: &EngineConfig) -> Result<String, ConfigError> {
    render_placed(config).map_err(|refused| refused.error)
}

/// [`render`], with the place of what is refused.
pub(crate) fn render_placed(config: &EngineConfig) -> Result<String, Refused> {
    let device = interface(&config.tun.device)?;
    let socket = absolute(&config.controller.socket)?;
    let selections = absolute(&config.controller.selection_file)?;
    let secret = config.controller.secret.expose();
    // It has to survive the Authorization header, which shoes reads as ASCII
    // and HTTP trims.
    let printable = secret.bytes().all(|byte| matches!(byte, b' '..=b'~'));
    if secret.is_empty() || !printable || secret.trim() != secret {
        return Err(ConfigError::InvalidSecret.into());
    }
    let mut tags: Vec<&str> = Vec::new();
    let mut groups = String::new();
    for tunnel in &config.tunnels {
        let tag = tunnel.tag.as_str();
        new_tag(tag, &tags)?;
        tags.push(tag);
        // A client and its group share one controller namespace, so the
        // group cannot carry the tag itself. A tag has no dot: no collision.
        write!(
            groups,
            "- client_group: {group}\n  client_chains:\n    - chain:\n        - name: {name}\n          bind_interface: {bind}\n          protocol: {{type: direct}}\n\n",
            group = quoted(&group_name(tag)),
            name = quoted(tag),
            bind = quoted(interface(&tunnel.interface)?),
        )
        .expect("writing to a String");
    }

    let mut group_tags: Vec<&str> = Vec::new();
    for (index, group) in config.groups.iter().enumerate() {
        let tag = group.tag.as_str();
        let rendered = new_tag(tag, &tags)
            .and_then(|()| new_tag(tag, &group_tags))
            .and_then(|()| client_group(group, &tags));
        groups.push_str(&rendered.map_err(at(format!("groups[{index}]")))?);
        group_tags.push(tag);
    }

    let mut rules = String::new();
    let mut fake_names: Vec<String> = Vec::new();
    // Ahead of the user's rules, as AWG Manager 2.x has it.
    policy(
        &mut rules,
        &leaf("ip_cidr", &PRIVATE_RANGES.map(str::to_owned)),
        &Target::Direct,
        &tags,
        &group_tags,
    )?;
    rules.push_str("      no_resolve: true\n");
    for (index, rule) in config.rules.iter().enumerate() {
        let names = name_leaves(index, rule, &config.tunnels)?;
        let mut destination = names.clone();
        let place = |of: &str| at(format!("rules[{index}]{of}"));
        if !rule.ip_cidrs.is_empty() {
            let ranges = cidrs(index, &rule.ip_cidrs).map_err(place(".ipCidrs"))?;
            destination.push(leaf("ip_cidr", &ranges));
        }
        let mut all = Vec::new();
        if !rule.sources.is_empty() {
            let clients = cidrs(index, &rule.sources).map_err(place(".sources"))?;
            all.push(leaf("source_ip_cidr", &clients));
        }
        if !destination.is_empty() {
            all.push(combined("any", destination));
        }
        if rule.quic {
            all.push("{protocol: quic}".to_owned());
        }
        if all.is_empty() {
            return Err(place("")(ConfigError::EmptyRule { rule: index }));
        }
        policy(
            &mut rules,
            &combined("all", all),
            &rule.target,
            &tags,
            &group_tags,
        )
        .map_err(place(".target"))?;
        // sing-box does not resolve a name to try it against addresses; shoes
        // does, and a failed lookup would drop the flow.
        if !rule.ip_cidrs.is_empty() || !rule.rule_sets.is_empty() {
            rules.push_str("      no_resolve: true\n");
        }
        // A name that goes direct needs no synthetic address: it resolves to
        // its real one and the host forwards it without the TUN.
        if rule.target != Target::Direct {
            for name in names {
                if !fake_names.contains(&name) {
                    fake_names.push(name);
                }
            }
        }
    }
    policy(
        &mut rules,
        "{any_destination: true}",
        &config.fallback,
        &tags,
        &group_tags,
    )
    .map_err(at("fallback"))?;

    let dns = dns(&config.dns)?;

    let mut out = String::new();
    // shoes takes a single `global_settings` entry.
    let mut global = String::new();
    if let Some(directory) = &config.rule_cache_dir {
        writeln!(
            global,
            "    rule_cache_dir: {}",
            quoted(absolute(directory)?)
        )
        .expect("writing to a String");
    }
    if config.dns.suppress_https {
        global.push_str("    dns_https_records: suppress\n");
    }
    if !global.is_empty() {
        writeln!(out, "- global_settings:\n{global}").expect("writing to a String");
    }
    write!(
        out,
        "- clash_api_path: {}\n  secret: {}\n\n- cache_file_path: {}\n\n{groups}",
        quoted(socket),
        quoted(secret),
        quoted(selections)
    )
    .expect("writing to a String");
    if config.dns.fake_ip.is_some() {
        writeln!(
            out,
            "- rule_source_group: {FAKE_DNS_GROUP}\n  rules:\n    - {}",
            leaf("domain", &[FAKE_DNS_PLACEHOLDER.to_owned()])
        )
        .expect("String");
        for name in &fake_names {
            writeln!(out, "    - {name}").expect("String");
        }
        out.push('\n');
    }
    write!(
        out,
        "- device_name: {}\n  name: {TUN_NAME}\n  external_configuration: true\n  mtu: {}\n  udp_idle_timeout_secs: {UDP_IDLE_TIMEOUT_SECS}\n  sniff: true\n  dns_hijack: true\n{dns}  rules:\n{rules}",
        quoted(device),
        config.tun.mtu,
    )
    .expect("writing to a String");
    Ok(out)
}
