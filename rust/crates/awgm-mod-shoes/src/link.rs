//! Share links (`vless://`, `trojan://`, `ss://`, `vmess://`, `hysteria2://`,
//! `tuic://`) into the settings of a shoes client. Pure: no network, no files.
//! The text comes from someone else's server, and a refusal is a code that
//! quotes nothing from it.

mod spec;
mod stream;
mod uri;
mod xhttp;

pub use spec::*;

/// Every scheme [`parse`] takes; `hy2` is Hysteria2's short name.
pub const SCHEMES: [&str; 7] = ["vless", "trojan", "ss", "vmess", "hysteria2", "hy2", "tuic"];

/// The known scheme `link` starts with, and what follows its `://`.
pub(crate) fn scheme_of(link: &str) -> Option<(&'static str, &str)> {
    let (scheme, rest) = link.split_once("://")?;
    let known = SCHEMES.iter().find(|s| s.eq_ignore_ascii_case(scheme))?;
    Some((known, rest))
}

/// One share link into one node.
pub fn parse(link: &str) -> Result<NodeSpec, LinkError> {
    let (scheme, rest) = scheme_of(link.trim()).ok_or(LinkError::UnknownScheme)?;
    match scheme {
        _ => Err(LinkError::UnknownScheme),
    }
}

#[cfg(test)]
mod tests;
