//! What a share link says, in the terms of a shoes client. Credentials are
//! [`Secret`], so no `Debug` here shows one.

use serde::Serialize;

use crate::config::Secret;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NodeSpec {
    /// For the screen only, never written into the engine's configuration.
    pub name: String,
    /// A domain or an address; IPv6 without brackets.
    pub host: String,
    pub port: u16,
    pub proto: Proto,
    /// What the link asked for and shoes does without.
    pub notes: Vec<Note>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Proto {
    Vless(Vless),
    Trojan(Trojan),
    Shadowsocks(Ss),
    Vmess(Vmess),
    Hysteria2(Hy2),
    Tuic(Tuic),
    AnyTls(AnyTls),
    Naive(Naive),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vless {
    pub uuid: Secret,
    pub encryption: Option<Secret>,
    /// Vision on the `vless` client itself: only with its own encryption.
    pub vision: bool,
    pub layers: Layers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Trojan {
    pub password: Secret,
    pub layers: Layers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ss {
    pub cipher: &'static str,
    pub password: Secret,
    pub shadow_tls: Option<ShadowTls>,
}

/// ShadowTLS version 3 around Shadowsocks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ShadowTls {
    pub password: Secret,
    /// The name of the handshake: a server ShadowTLS passes for.
    pub sni: String,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AnyTls {
    pub password: Secret,
    /// Seconds between two looks at the idle sessions, and how long one is
    /// kept; none leaves the engine's default.
    pub idle_check: Option<u32>,
    pub idle_timeout: Option<u32>,
    pub min_idle: Option<u32>,
    pub layers: Layers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Naive {
    pub username: Secret,
    pub password: Secret,
    pub padding: bool,
    pub layers: Layers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Vmess {
    pub uuid: Secret,
    pub cipher: &'static str,
    pub layers: Layers,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hy2 {
    pub password: Secret,
    pub tls: QuicTls,
    /// The salamander password.
    pub obfs: Option<Secret>,
    pub hopping: Option<Hopping>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hopping {
    /// `443,20000-50000`, as shoes takes it.
    pub ports: String,
    /// Seconds, lowest and highest; none leaves the engine's default.
    pub interval: Option<(u16, u16)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tuic {
    pub uuid: Secret,
    pub password: Secret,
    pub udp_relay_mode: Option<&'static str>,
    pub tls: QuicTls,
}

/// TLS of a QUIC protocol: it lives beside the protocol, not as a layer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct QuicTls {
    pub sni: Option<String>,
    pub alpn: Vec<String>,
    pub verify: bool,
    pub pins: Vec<String>,
    /// The handshake names no server at all.
    pub no_sni: bool,
}

/// The layers around a TCP protocol: security outside, transport inside it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Layers {
    pub security: Security,
    pub transport: Transport,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Security {
    None,
    Tls(Tls),
    Reality(Reality),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Tls {
    pub sni: Option<String>,
    pub alpn: Vec<String>,
    pub verify: bool,
    /// SHA-256 of the server's certificate, in hex; it stands in for `verify`.
    pub pins: Vec<String>,
    /// `client_hello`: `chrome` or `firefox`, always written, as the engine's
    /// default is a hello of no browser.
    pub fingerprint: &'static str,
    pub vision: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Reality {
    pub sni: Option<String>,
    pub public_key: Secret,
    pub short_id: Option<Secret>,
    pub mldsa65_verify: Option<Secret>,
    pub fingerprint: &'static str,
    pub vision: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Transport {
    Tcp,
    Ws(Ws),
    Xhttp(Xhttp),
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ws {
    pub path: Option<Secret>,
    /// Always there in a node: shoes takes no early data without it.
    pub host: Option<String>,
    /// Bytes to send in the `Sec-WebSocket-Protocol` header.
    pub early_data: Option<u16>,
    pub headers: Vec<(String, Secret)>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Xhttp {
    pub path: Option<Secret>,
    pub host: Option<String>,
    /// None is `auto`.
    pub mode: Option<&'static str>,
    pub no_grpc_header: bool,
    pub padding_obfs: bool,
    /// The link's `extra`, as shoes field and value.
    pub options: Vec<(&'static str, Secret)>,
    pub headers: Vec<(String, Secret)>,
}

impl Transport {
    pub(super) fn host_mut(&mut self) -> Option<&mut Option<String>> {
        match self {
            Self::Tcp => None,
            Self::Ws(ws) => Some(&mut ws.host),
            Self::Xhttp(xhttp) => Some(&mut xhttp.host),
        }
    }
}

/// The node works; this part of its link is not applied.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Note {
    #[serde(rename = "fp")]
    Fingerprint,
    #[serde(rename = "upmbps")]
    Bandwidth,
    Ech,
    CongestionControl,
    ExtraHeaders,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum LinkError {
    UnknownScheme,
    Bad(BadLink),
    Unsupported(Unsupported),
}

/// The link is broken.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BadLink {
    Address,
    Port,
    Credential,
    /// The name for the TLS handshake.
    Sni,
    /// The fingerprint of a certificate.
    Pin,
    Reality,
    Host,
    Path,
    Header,
    Extra,
    Base64,
    Json,
    Field,
}

/// The link is sound and shoes cannot do what it says.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Unsupported {
    /// A Clash entry of a type the module does not take.
    Protocol,
    Grpc,
    #[serde(rename = "httpupgrade")]
    HttpUpgrade,
    Http2,
    Transport,
    /// XHTTP over QUIC.
    Http3,
    HeaderObfs,
    DownloadSettings,
    XhttpOption,
    Finalmask,
    Security,
    Flow,
    VisionTransport,
    Encryption,
    Uuid,
    Cipher,
    SsKey,
    /// Shadowsocks 2022 keys of a user (`k1:k2`) on a cipher without them.
    SsIdentity,
    Plugin,
    AlterId,
    Obfs,
    UdpRelayMode,
    /// The way to the server is another node.
    DialerProxy,
    /// One more protocol around the node: shadow-tls, restls, …
    Wrapper,
    /// Hysteria2's meeting place instead of an address.
    Realm,
    ClientCertificate,
    /// The certificate is checked for another name than the handshake has.
    CertificateName,
    NaiveQuic,
}

impl From<BadLink> for LinkError {
    fn from(bad: BadLink) -> Self {
        Self::Bad(bad)
    }
}

impl From<Unsupported> for LinkError {
    fn from(what: Unsupported) -> Self {
        Self::Unsupported(what)
    }
}
