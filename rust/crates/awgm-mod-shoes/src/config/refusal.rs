//! Why a configuration is refused, and which part of the model it is about.

use std::error::Error;
use std::fmt;
use std::path::PathBuf;

use crate::dnsproxy::wire::{JUDGE_POOL_V4, JUDGE_POOL_V6};

/// Why a configuration cannot be rendered. `rule` is a zero-based index.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConfigError {
    InvalidInterface {
        value: String,
    },
    InvalidPath {
        path: PathBuf,
    },
    InvalidSecret,
    NoDnsServers,
    InvalidDnsServer {
        value: String,
    },
    /// shoes takes the name for TLS from the URL, brackets included, and refuses
    /// it at every query (`src/dns/parsed.rs`, B67).
    EncryptedDnsByIpv6 {
        value: String,
    },
    InvalidRewritePattern {
        pattern: String,
    },
    RewriteWithoutAddresses {
        pattern: String,
    },
    /// The later pattern would win in shoes although the earlier one is first.
    RewriteOrder {
        earlier: String,
        later: String,
    },
    InvalidFakeRange {
        value: String,
    },
    /// A range, an address or a resolver where the judging pools are (B93).
    InJudgingPool {
        value: String,
    },
    /// The path of a socket of shoes does not fit `SUN_LEN`.
    SocketPathTooLong {
        path: PathBuf,
    },
    InvalidTunnelTag {
        tag: String,
    },
    DuplicateTunnelTag {
        tag: String,
    },
    EmptyGroup {
        tag: String,
    },
    DuplicateGroupMember {
        group: String,
        tag: String,
    },
    UnknownGroup {
        tag: String,
    },
    EmptyRule {
        rule: usize,
    },
    UnknownTunnel {
        tag: String,
    },
    UnknownProxy {
        id: String,
    },
    InvalidCidr {
        rule: usize,
        value: String,
    },
    InvalidDomain {
        rule: usize,
        value: String,
    },
    /// The URL is not repeated: it can hold a token.
    InvalidRuleSetUrl {
        rule: usize,
    },
    UnsupportedDownloadRoute {
        rule: usize,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidInterface { value } => write!(f, "{value:?} is not an interface name"),
            Self::InvalidPath { path } => {
                write!(f, "{} is not an absolute UTF-8 path", path.display())
            }
            Self::InvalidSecret => {
                write!(f, "the controller secret is not printable ASCII text")
            }
            Self::NoDnsServers => write!(f, "no DNS server is set"),
            Self::InvalidDnsServer { value } => write!(f, "{value:?} is not a DNS server URL"),
            Self::EncryptedDnsByIpv6 { value } => write!(
                f,
                "{value:?}: shoes cannot use an encrypted DNS server given by an IPv6 address"
            ),
            Self::InvalidRewritePattern { pattern } => {
                write!(f, "{pattern:?} is not a name or a pattern with one *")
            }
            Self::RewriteWithoutAddresses { pattern } => {
                write!(f, "the rewrite of {pattern:?} has no address")
            }
            Self::RewriteOrder { earlier, later } => write!(
                f,
                "rewrites {earlier:?} and {later:?} overlap and shoes would prefer the later one"
            ),
            Self::InvalidFakeRange { value } => write!(f, "{value:?} is not a Fake DNS range"),
            Self::InJudgingPool { value } => write!(
                f,
                "{value:?}: {JUDGE_POOL_V4} and {JUDGE_POOL_V6} are the module's own, for DNS"
            ),
            Self::SocketPathTooLong { path } => {
                write!(f, "{} is too long for a unix socket", path.display())
            }
            Self::InvalidTunnelTag { tag } => write!(f, "{tag:?} is not a tunnel tag"),
            Self::DuplicateTunnelTag { tag } => write!(f, "tunnel tag {tag:?} is used twice"),
            Self::EmptyGroup { tag } => write!(f, "group {tag:?} has no member"),
            Self::DuplicateGroupMember { group, tag } => {
                write!(f, "group {group:?} has {tag:?} twice")
            }
            Self::UnknownGroup { tag } => write!(f, "there is no group {tag:?}"),
            Self::EmptyRule { rule } => write!(f, "rule {rule} has no condition"),
            Self::UnknownTunnel { tag } => write!(f, "there is no tunnel {tag:?}"),
            Self::UnknownProxy { id } => write!(f, "there is no proxy {id:?}"),
            Self::InvalidCidr { rule, value } => {
                write!(f, "rule {rule}: {value:?} is not an address or a CIDR")
            }
            Self::InvalidDomain { rule, value } => {
                write!(f, "rule {rule}: {value:?} is not a domain name")
            }
            Self::InvalidRuleSetUrl { rule } => {
                write!(f, "rule {rule}: a rule set URL is not an HTTP(S) URL")
            }
            Self::UnsupportedDownloadRoute { rule } => write!(
                f,
                "rule {rule}: a rule set can be downloaded only directly or through a tunnel"
            ),
        }
    }
}

impl Error for ConfigError {}

/// A [`ConfigError`] with the part of the model it is about, in the words of
/// the API: rules, groups and rewrites have the same indices there.
#[derive(Debug)]
pub(crate) struct Refused {
    /// `None`: the module gave the value, not the user.
    pub(crate) field: Option<String>,
    pub(crate) error: ConfigError,
}

impl From<ConfigError> for Refused {
    fn from(error: ConfigError) -> Self {
        Self { field: None, error }
    }
}

pub(super) fn at(field: impl Into<String>) -> impl Fn(ConfigError) -> Refused {
    let field = field.into();
    move |error| Refused {
        field: Some(field.clone()),
        error,
    }
}
