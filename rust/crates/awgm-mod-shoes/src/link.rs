//! Share links (`vless://`, `trojan://`, `ss://`, `vmess://`, `hysteria2://`,
//! `tuic://`, `anytls://`, `naive+https://`) into the settings of a shoes client. Pure: no network, no files.
//! The text comes from someone else's server, and a refusal is a code that
//! quotes nothing from it.

pub(crate) mod anytls;
pub(crate) mod check;
mod encryption;
pub(crate) mod hysteria2;
mod key;
mod naive;
pub(crate) mod shadowtls;
mod spec;
pub(crate) mod ss;
mod stream;
pub(crate) mod trojan;
pub(crate) mod tuic;
pub(crate) mod uri;
pub(crate) mod vless;
pub(crate) mod vmess;
pub(crate) mod ws;
mod xhttp;
mod xhttp_rules;

pub use key::node_key;
pub use spec::*;

use crate::config::Secret;

/// Every scheme [`parse`] takes; `hy2` is Hysteria2's short name.
pub const SCHEMES: [&str; 10] =
    ["vless", "trojan", "ss", "vmess", "hysteria2", "hy2", "tuic", "anytls", "naive+https", "naive+quic"];

/// The known scheme `link` starts with, and what follows its `://`.
pub(crate) fn scheme_of(link: &str) -> Option<(&'static str, &str)> {
    // Only the head is looked at: this runs at every word of a line.
    SCHEMES.iter().find_map(|scheme| {
        let (head, rest) = link.split_at_checked(scheme.len())?;
        let rest = rest.strip_prefix("://")?;
        head.eq_ignore_ascii_case(scheme).then_some((*scheme, rest))
    })
}

/// One share link into one node.
pub fn parse(link: &str) -> Result<NodeSpec, LinkError> {
    let (scheme, rest) = scheme_of(link.trim()).ok_or(LinkError::UnknownScheme)?;
    match scheme {
        "vless" => vless::parse(rest),
        "trojan" => uri::password_link(rest, trojan::from_params),
        "ss" => ss::parse(rest),
        "vmess" => vmess::parse(rest),
        "hysteria2" | "hy2" => hysteria2::parse(rest),
        "tuic" => tuic::parse(rest),
        "anytls" => uri::password_link(rest, anytls::from_params),
        "naive+https" => naive::parse(rest),
        // The engine has NaiveProxy over HTTP/2 alone.
        "naive+quic" => Err(Unsupported::NaiveQuic.into()),
        _ => Err(LinkError::UnknownScheme),
    }
}

/// What a link is called, also when its node is refused: its own name, else
/// its scheme.
pub(crate) fn name_of(link: &str) -> String {
    if let Ok(node) = parse(link) {
        return node.name;
    }
    let Some((scheme, rest)) = scheme_of(link.trim()) else {
        return String::new();
    };
    let fragment = rest.split_once('#').map(|(_, f)| uri::percent_decode(f).trim().to_string());
    let vmess = || (scheme == "vmess").then(|| vmess::name(rest)).flatten();
    fragment.filter(|f| !f.is_empty()).or_else(vmess).unwrap_or_else(|| scheme.to_string())
}

/// The VLESS and VMess user id as shoes reads it: hex with or without dashes,
/// version 4. Anything else would fail the whole configuration.
fn uuid(text: &str) -> Result<Secret, LinkError> {
    let hex: Vec<u8> = text.bytes().filter(|b| *b != b'-').collect();
    let v4 = hex.len() == 32
        && hex.iter().all(u8::is_ascii_hexdigit)
        && hex[12] == b'4'
        && b"89abAB".contains(&hex[16]);
    if v4 { Ok(Secret::new(text)) } else { Err(Unsupported::Uuid.into()) }
}

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_anytls;
#[cfg(test)]
mod tests_naive;
#[cfg(test)]
mod tests_quic;
#[cfg(test)]
mod tests_shadowtls;
#[cfg(test)]
mod tests_tcp;
#[cfg(test)]
mod tests_vless;
#[cfg(test)]
mod tests_xhttp;
