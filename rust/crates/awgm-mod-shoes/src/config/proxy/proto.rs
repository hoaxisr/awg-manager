//! The protocols themselves.

use super::fields::Fields;
use super::layers::{quic, wrapped};
use super::*;

/// `protocol` of the client and, for one over QUIC, the `quic_settings` beside it.
pub(super) fn written(proto: &Proto) -> (String, Option<String>) {
    match proto {
        Proto::Vless(vless) => {
            let fields = Fields::of("vless")
                .text("user_id", vless.uuid.expose())
                .secret("encryption", vless.encryption.as_ref())
                .on("vision", vless.vision);
            (wrapped(&vless.layers, fields.end()), None)
        }
        Proto::Trojan(trojan) => {
            let fields = Fields::of("trojan").text("password", trojan.password.expose());
            (wrapped(&trojan.layers, fields.end()), None)
        }
        Proto::Shadowsocks(ss) => {
            let fields = Fields::of("shadowsocks").text("cipher", ss.cipher);
            (fields.text("password", ss.password.expose()).end(), None)
        }
        Proto::Vmess(vmess) => {
            let fields = Fields::of("vmess").text("cipher", vmess.cipher).text("user_id", vmess.uuid.expose());
            (wrapped(&vmess.layers, fields.end()), None)
        }
        Proto::Hysteria2(hy2) => (hysteria2(hy2), quic(&hy2.tls)),
        Proto::Tuic(tuic) => {
            let fields = Fields::of("tuic")
                .text("uuid", tuic.uuid.expose())
                .text("password", tuic.password.expose())
                .maybe("udp_relay_mode", tuic.udp_relay_mode);
            (fields.end(), quic(&tuic.tls))
        }
    }
}

fn hysteria2(hy2: &Hy2) -> String {
    let mut fields = Fields::of("hysteria2").text("password", hy2.password.expose());
    if let Some(password) = &hy2.obfs {
        fields = fields.plain("obfs", Fields::of("salamander").text("password", password.expose()).end());
    }
    if let Some(hopping) = &hy2.hopping {
        let ports = Fields::default().text("ports", &hopping.ports);
        let ports = match hopping.interval {
            Some((from, to)) => ports.plain("min_interval_secs", from).plain("max_interval_secs", to),
            None => ports,
        };
        fields = fields.plain("hopping", ports.end());
    }
    fields.end()
}
