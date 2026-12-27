//! Ordered first-match rewrites as the `hosts` map of shoes.

use std::net::IpAddr;

use super::*;

enum Pattern {
    Exact(String),
    /// `*.suffix`: the suffix and everything below it.
    Subtree(String),
    /// One `*` inside a label, kept as written.
    InLabel(String),
}

impl Pattern {
    fn parse(value: &str) -> Option<Self> {
        if let Some(suffix) = value.strip_prefix("*.") {
            return domain(suffix).map(Self::Subtree);
        }
        let Some((before, after)) = value.split_once('*') else {
            return domain(value).map(Self::Exact);
        };
        // A letter in place of the `*` leaves the rest to the name rules; a
        // second `*` is not a letter. The last label has to be literal.
        let name = domain(&format!("{before}a{after}"))?;
        let after = after.strip_suffix('.').unwrap_or(after);
        after.contains('.').then(|| {
            Self::InLabel(format!(
                "{}*{}",
                &name[..before.len()],
                &name[before.len() + 1..]
            ))
        })
    }

    /// The key of the wildcard in a shoes `hosts` map.
    fn key(&self) -> String {
        match self {
            Self::Exact(text) | Self::InLabel(text) => text.clone(),
            Self::Subtree(suffix) => format!("*.{suffix}"),
        }
    }

    /// True when every name `later` matches is matched by `self` too.
    fn covers(&self, later: &Self) -> bool {
        match (self, later) {
            (Self::Exact(own), Self::Exact(name)) => own == name,
            (Self::Subtree(suffix), Self::Exact(name) | Self::Subtree(name)) => {
                within(name, suffix)
            }
            // The labels after the one with `*` are the literal ones.
            (Self::Subtree(suffix), Self::InLabel(text)) => text
                .split_once('*')
                .and_then(|(_, after)| after.split_once('.'))
                .is_some_and(|(_, tail)| within(tail, suffix)),
            // `*` stands for any characters but a dot, another `*` included.
            (Self::InLabel(own), Self::Exact(text) | Self::InLabel(text)) => own
                .split_once('*')
                .and_then(|(before, after)| text.strip_prefix(before)?.strip_suffix(after))
                .is_some_and(|rest| !rest.contains('.')),
            (Self::Exact(_), _) | (Self::InLabel(_), Self::Subtree(_)) => false,
        }
    }

    /// True when some name is matched by both wildcards. The bare name of a
    /// subtree does not count: it has a key of its own.
    fn overlaps(&self, other: &Self) -> bool {
        match (self, other) {
            (Self::Subtree(a), Self::Subtree(b)) => within(a, b) || within(b, a),
            (Self::Subtree(suffix), Self::InLabel(text))
            | (Self::InLabel(text), Self::Subtree(suffix)) => {
                text.split('.').count() > suffix.split('.').count() && labels_meet(text, suffix)
            }
            (Self::InLabel(a), Self::InLabel(b)) => {
                a.split('.').count() == b.split('.').count() && labels_meet(a, b)
            }
            (Self::Exact(_), _) | (_, Self::Exact(_)) => false,
        }
    }
}

/// True when `name` is `suffix` or lies below it.
fn within(name: &str, suffix: &str) -> bool {
    name.strip_suffix(suffix)
        .is_some_and(|rest| rest.is_empty() || rest.ends_with('.'))
}

/// Compares labels from the right, as many as both have.
fn labels_meet(a: &str, b: &str) -> bool {
    a.rsplit('.')
        .zip(b.rsplit('.'))
        .all(|(a, b)| match (a.split_once('*'), b.split_once('*')) {
            (None, None) => a == b,
            (Some(pattern), None) => label_matches(pattern, b),
            (None, Some(pattern)) => label_matches(pattern, a),
            (Some((before, after)), Some((other_before, other_after))) => {
                (before.starts_with(other_before) || other_before.starts_with(before))
                    && (after.ends_with(other_after) || other_after.ends_with(after))
            }
        })
}

fn label_matches((before, after): (&str, &str), label: &str) -> bool {
    label
        .strip_prefix(before)
        .is_some_and(|rest| rest.ends_with(after))
}

/// Translates ordered first-match rewrites into a shoes `hosts` map.
///
/// Two differences from sing-box are bridged here. A sing-box `*.x` also
/// answers for `x`, a shoes `*.x` does not, so both keys are written. And
/// sing-box takes the first matching entry while shoes prefers an exact name,
/// then the longest wildcard, then the one that sorts first. An entry that an
/// earlier one covers entirely is left out: sing-box would never reach it. When
/// two wildcards only share some names and shoes would prefer the later one,
/// the map cannot express the order and the rewrites are refused.
pub(super) fn hosts(rewrites: &[Rewrite]) -> Result<Vec<(String, Vec<IpAddr>)>, Refused> {
    let mut earlier: Vec<Pattern> = Vec::new();
    let mut out: Vec<(String, Vec<IpAddr>)> = Vec::new();
    for (index, rewrite) in rewrites.iter().enumerate() {
        let place = at(format!("rewrites[{index}]"));
        let pattern = rewrite.pattern.clone();
        let Some(parsed) = Pattern::parse(&pattern) else {
            return Err(place(ConfigError::InvalidRewritePattern { pattern }));
        };
        if rewrite.addresses.is_empty() {
            return Err(place(ConfigError::RewriteWithoutAddresses { pattern }));
        }
        let addresses: Vec<IpAddr> = rewrite.addresses.iter().map(IpAddr::to_canonical).collect();
        if earlier.iter().any(|entry| entry.covers(&parsed)) {
            continue;
        }
        let key = parsed.key();
        for entry in &earlier {
            let own = entry.key();
            let first = own.len() > key.len() || (own.len() == key.len() && own < key);
            if entry.overlaps(&parsed) && !first {
                return Err(place(ConfigError::RewriteOrder {
                    earlier: own,
                    later: key,
                }));
            }
        }
        if let Pattern::Subtree(suffix) = &parsed {
            let bare = Pattern::Exact(suffix.clone());
            if !earlier.iter().any(|entry| entry.covers(&bare)) {
                out.push((suffix.clone(), addresses.clone()));
            }
        }
        out.push((key, addresses));
        earlier.push(parsed);
    }
    Ok(out)
}
