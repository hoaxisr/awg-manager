//! `trojan://password@host:port?…#name`; TLS unless the link says otherwise.

use crate::config::Secret;

use super::spec::*;
use super::stream::layers;
use super::uri::{node, percent_decode, split_uri};

pub(crate) fn parse(rest: &str) -> Result<NodeSpec, LinkError> {
    let mut u = split_uri(rest, 443)?;
    let password = percent_decode(u.userinfo);
    if password.is_empty() {
        return Err(BadLink::Credential.into());
    }
    if u.params.get("security").is_none_or(String::is_empty) {
        u.params.insert("security".into(), "tls".into());
    }
    let (layers, notes) = layers(&u.params)?;
    let proto = Proto::Trojan(Trojan { password: Secret::new(password), layers });
    Ok(node(&u.fragment, u.host, u.port, proto, notes))
}
