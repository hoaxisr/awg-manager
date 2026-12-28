//! What a TCP protocol is wrapped in: the security outside, the transport
//! inside it, each with the next under `protocol`.

use super::fields::Fields;
use super::*;

pub(super) fn wrapped(layers: &Layers, protocol: String) -> String {
    let protocol = match &layers.transport {
        Transport::Tcp => protocol,
        Transport::Ws(ws) => websocket(ws).plain("protocol", protocol).end(),
        Transport::Xhttp(http) => xhttp(http).plain("protocol", protocol).end(),
    };
    match &layers.security {
        Security::None => protocol,
        Security::Tls(tls) => tls_fields(Fields::of("tls"), tls.sni.as_deref(), &tls.alpn, tls.verify, &tls.pins)
            .plain("client_hello", tls.fingerprint)
            .on("vision", tls.vision)
            .plain("protocol", protocol)
            .end(),
        Security::Reality(reality) => Fields::of("reality")
            .text("public_key", reality.public_key.expose())
            .secret("short_id", reality.short_id.as_ref())
            .secret("mldsa65_verify", reality.mldsa65_verify.as_ref())
            .maybe("sni_hostname", reality.sni.as_deref())
            .plain("client_hello", reality.fingerprint)
            .on("vision", reality.vision)
            .plain("protocol", protocol)
            .end(),
    }
}

/// `quic_settings` of a QUIC protocol; `None` leaves all to the engine.
pub(super) fn quic(tls: &QuicTls) -> Option<String> {
    let fields = Fields::default();
    // Without the field shoes names the server's address.
    let fields = if tls.no_sni { fields.plain("sni_hostname", "null") } else { fields };
    let sni = tls.sni.as_deref().filter(|_| !tls.no_sni);
    let fields = tls_fields(fields, sni, &tls.alpn, tls.verify, &tls.pins);
    (!fields.is_empty()).then(|| fields.end())
}

fn tls_fields(fields: Fields, sni: Option<&str>, alpn: &[String], verify: bool, pins: &[String]) -> Fields {
    let fields = fields.maybe("sni_hostname", sni).list("alpn_protocols", alpn).list("server_fingerprints", pins);
    if verify { fields } else { fields.plain("verify", false) }
}

fn websocket(ws: &Ws) -> Fields {
    let host = ws.host.iter().map(|host| ("Host", host.as_str()));
    let fields = Fields::of("websocket")
        .secret("matching_path", ws.path.as_ref())
        .headers("matching_headers", host.chain(exposed(&ws.headers)));
    match ws.early_data {
        Some(bytes) => fields.plain("max_early_data", bytes).text("early_data_header_name", "Sec-WebSocket-Protocol"),
        None => fields,
    }
}

fn xhttp(http: &Xhttp) -> Fields {
    let fields = Fields::of("xhttp")
        .secret("path", http.path.as_ref())
        .maybe("host", http.host.as_deref())
        .maybe("mode", http.mode)
        .on("no_grpc_header", http.no_grpc_header)
        .on("x_padding_obfs_mode", http.padding_obfs);
    let options = http.options.iter();
    let fields = options.fold(fields, |fields, (field, value)| fields.text(field, value.expose()));
    fields.headers("headers", exposed(&http.headers))
}

fn exposed(headers: &[(String, Secret)]) -> impl Iterator<Item = (&str, &str)> {
    headers.iter().map(|(name, value)| (name.as_str(), value.expose()))
}
