//! `naive+https://user:password@host:port?padding=&extra-headers=#name`:
//! NaiveProxy over HTTP/2.

use crate::config::Secret;

use super::spec::*;
use super::stream::{lower, tls_layers};
use super::uri::{node, param, percent_decode, split_uri};

pub(super) fn parse(rest: &str) -> Result<NodeSpec, LinkError> {
    let mut u = split_uri(rest, 443)?;
    let (username, password) = u.userinfo.split_once(':').ok_or(BadLink::Credential)?;
    let (username, password) = (percent_decode(username), percent_decode(password));
    if username.is_empty() || password.is_empty() {
        return Err(BadLink::Credential.into());
    }
    let padding = !["false", "0", "no"].contains(&lower(&u.params, "padding").as_str());
    let extra = param(&u.params, "extra-headers").is_some();
    // The protocol is HTTP/2, whatever the link says.
    u.params.insert("alpn".into(), "h2".into());
    let (layers, mut notes) = tls_layers(u.params)?;
    if extra {
        notes.push(Note::ExtraHeaders);
    }
    let proto = Proto::Naive(Naive { username: Secret::new(username), password: Secret::new(password), padding, layers });
    node(&u.fragment, u.host, u.port, proto, notes)
}
