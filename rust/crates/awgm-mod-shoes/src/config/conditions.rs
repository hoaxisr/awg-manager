//! The routing rules: conditions, targets and rule sets.

use std::fmt::Write as _;

use super::*;

/// Appends one policy: a condition and where its flows go.
pub(super) fn policy(
    out: &mut String,
    conditions: &str,
    target: &Target,
    known: &Known,
) -> Result<(), ConfigError> {
    writeln!(out, "    - conditions: {conditions}").expect("writing to a String");
    match target {
        Target::Direct => out.push_str("      client_chain: {protocol: {type: direct}}\n"),
        Target::Block => out.push_str("      action: block\n"),
        Target::Tunnel(tag) => {
            writeln!(out, "      client_chain: {}", quoted(&known.tunnel(tag)?)).expect("String");
        }
        Target::Proxy(id) => {
            writeln!(out, "      client_chain: {}", quoted(&known.proxy(id)?)).expect("String");
        }
        Target::Group(tag) => {
            if !known.groups.contains(&tag.as_str()) {
                return Err(ConfigError::UnknownGroup { tag: tag.clone() });
            }
            writeln!(out, "      client_chain: {}", quoted(tag)).expect("String");
        }
    }
    Ok(())
}

/// The rule's conditions on the destination name, one flow mapping each.
pub(super) fn name_leaves(index: usize, rule: &Rule, tunnels: &[Tunnel]) -> Result<Vec<String>, Refused> {
    let mut leaves = Vec::new();
    for (key, field, values) in [
        ("domain", "domains", &rule.domains),
        ("domain_suffix", "domainSuffixes", &rule.domain_suffixes),
    ] {
        if values.is_empty() {
            continue;
        }
        let names = values
            .iter()
            .map(|value| {
                domain(value).ok_or_else(|| ConfigError::InvalidDomain {
                    rule: index,
                    value: value.clone(),
                })
            })
            .collect::<Result<Vec<_>, _>>()
            .map_err(at(format!("rules[{index}].{field}")))?;
        leaves.push(leaf(key, &names));
    }
    for set in &rule.rule_sets {
        let set = rule_set(index, set, tunnels);
        leaves.push(set.map_err(at(format!("rules[{index}].ruleSets")))?);
    }
    Ok(leaves)
}

fn rule_set(index: usize, set: &RuleSet, tunnels: &[Tunnel]) -> Result<String, ConfigError> {
    let name = |format: &RuleSetFormat| match format {
        RuleSetFormat::Binary => "srs",
        RuleSetFormat::Source => "singbox_json",
    };
    match set {
        RuleSet::Remote {
            name: label,
            url,
            format,
            update_interval,
            via,
        } => {
            if !valid_url(url) {
                return Err(ConfigError::InvalidRuleSetUrl { rule: index });
            }
            let interface = match via {
                Target::Direct => String::new(),
                Target::Tunnel(tag) => {
                    let tunnel = tunnels
                        .iter()
                        .find(|tunnel| tunnel.tag == *tag)
                        .ok_or_else(|| ConfigError::UnknownTunnel { tag: tag.clone() })?;
                    format!("bind_interface: {}, ", quoted(&tunnel.interface))
                }
                Target::Block | Target::Group(_) | Target::Proxy(_) => {
                    return Err(ConfigError::UnsupportedDownloadRoute { rule: index });
                }
            };
            let interval = update_interval
                .as_ref()
                .map(|interval| format!("update_interval: {}, ", quoted(interval)))
                .unwrap_or_default();
            Ok(format!(
                "{{name: {}, url: {}, format: {}, {interval}download: {{client_chain: {{{interface}protocol: {{type: direct}}}}, bootstrap_url: system}}}}",
                quoted(label),
                quoted(url),
                name(format)
            ))
        }
    }
}

/// An HTTP(S) URL that shoes takes for a rule set.
pub(crate) fn valid_url(url: &str) -> bool {
    ["http://", "https://"].iter().any(|scheme| {
        url.strip_prefix(scheme)
            .is_some_and(|rest| !rest.is_empty() && rest.chars().all(|c| c.is_ascii_graphic()))
    })
}

pub(super) fn cidrs(index: usize, values: &[String]) -> Result<Vec<String>, ConfigError> {
    values
        .iter()
        .map(|value| {
            cidr(value).ok_or_else(|| ConfigError::InvalidCidr {
                rule: index,
                value: value.clone(),
            })
        })
        .collect()
}

/// `{key: ["a", "b"]}`.
pub(super) fn leaf(key: &str, values: &[String]) -> String {
    format!("{{{key}: {}}}", list(values))
}

/// One expression as is; several under `all` or `any`.
pub(super) fn combined(operator: &str, mut parts: Vec<String>) -> String {
    if parts.len() == 1 {
        parts.remove(0)
    } else {
        format!("{{{operator}: [{}]}}", parts.join(", "))
    }
}
