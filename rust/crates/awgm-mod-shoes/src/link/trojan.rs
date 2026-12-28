//! `trojan://password@host:port?…#name`; TLS unless the link says otherwise.

use crate::config::Secret;

use super::spec::*;
use super::stream::layers;
use super::uri::{Params, node, percent_decode, split_uri};

pub(crate) fn parse(rest: &str) -> Result<NodeSpec, LinkError> {
    let u = split_uri(rest, 443)?;
    let (proto, notes) = from_params(percent_decode(u.userinfo), u.params)?;
    Ok(node(&u.fragment, u.host, u.port, proto, notes))
}

pub(crate) fn from_params(password: String, mut params: Params) -> Result<(Proto, Vec<Note>), LinkError> {
    if password.is_empty() {
        return Err(BadLink::Credential.into());
    }
    if params.get("security").is_none_or(String::is_empty) {
        params.insert("security".into(), "tls".into());
    }
    let (layers, notes) = layers(&params)?;
    Ok((Proto::Trojan(Trojan { password: Secret::new(password), layers }), notes))
}
