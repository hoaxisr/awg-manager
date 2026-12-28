//! `tuic://uuid:password@host:port?…#name`.

use crate::config::Secret;

use super::spec::*;
use super::stream::quic_tls;
use super::uri::{node, param, percent_decode, split_uri};

pub(crate) fn parse(rest: &str) -> Result<NodeSpec, LinkError> {
    let u = split_uri(rest, 443)?;
    let (uuid, password) = u.userinfo.split_once(':').ok_or(BadLink::Credential)?;
    let (uuid, password) = (percent_decode(uuid), percent_decode(password));
    // shoes takes any version here, in the 32 or 36 character form.
    let groups: Vec<usize> = uuid.split('-').map(str::len).collect();
    let hex = uuid.bytes().all(|b| b == b'-' || b.is_ascii_hexdigit());
    if !hex || !(groups == [32] || groups == [8, 4, 4, 4, 12]) {
        return Err(Unsupported::Uuid.into());
    }
    if password.is_empty() {
        return Err(BadLink::Credential.into());
    }
    let udp_relay_mode = match param(&u.params, "udp_relay_mode") {
        None => None,
        Some("native") => Some("native"),
        Some("quic") => Some("quic"),
        Some(_) => return Err(Unsupported::UdpRelayMode.into()),
    };
    let mut notes = Vec::new();
    if param(&u.params, "congestion_control").is_some() {
        notes.push(Note::CongestionControl);
    }
    let proto = Proto::Tuic(Tuic {
        uuid: Secret::new(uuid),
        password: Secret::new(password),
        udp_relay_mode,
        tls: quic_tls(&u.params),
    });
    Ok(node(&u.fragment, u.host, u.port, proto, notes))
}
