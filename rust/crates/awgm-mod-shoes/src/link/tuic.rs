//! `tuic://uuid:password@host:port?…#name`.

use crate::config::Secret;

use super::spec::*;
use super::stream::quic_tls;
use super::uri::{Params, flag, node, param, percent_decode, split_uri};

pub(crate) fn parse(rest: &str) -> Result<NodeSpec, LinkError> {
    let u = split_uri(rest, 443)?;
    let (uuid, password) = u.userinfo.split_once(':').ok_or(BadLink::Credential)?;
    let (proto, notes) = from_params(percent_decode(uuid), percent_decode(password), &u.params)?;
    node(&u.fragment, u.host, u.port, proto, notes)
}

pub(crate) fn from_params(uuid: String, password: String, params: &Params) -> Result<(Proto, Vec<Note>), LinkError> {
    // shoes takes any version here, in the 32 or 36 character form.
    let groups: Vec<usize> = uuid.split('-').map(str::len).collect();
    let hex = uuid.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit());
    if !hex || !(groups == [32] || groups == [8, 4, 4, 4, 12]) {
        return Err(Unsupported::Uuid.into());
    }
    if password.is_empty() {
        return Err(BadLink::Credential.into());
    }
    let udp_relay_mode = match param(params, "udp_relay_mode") {
        None => None,
        Some("native") => Some("native"),
        Some("quic") => Some("quic"),
        Some(_) => return Err(Unsupported::UdpRelayMode.into()),
    };
    let mut notes = Vec::new();
    if param(params, "congestion_control").is_some() {
        notes.push(Note::CongestionControl);
    }
    let tls = quic_tls(params, &mut notes)?;
    let proto = Proto::Tuic(Tuic {
        uuid: Secret::new(uuid),
        password: Secret::new(password),
        udp_relay_mode,
        tls: QuicTls { no_sni: flag(params, "disable_sni"), ..tls },
    });
    Ok((proto, notes))
}
