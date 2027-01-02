//! The entry other modules check sites through (B107).

use std::net::Ipv4Addr;

use super::*;

/// Of the entry in the controller; as [`TUN_NAME`], no tag can be it.
const CHECK_NAME: &str = "awgm.check";

/// A SOCKS5 entry of this router alone that leads to one exit past the rules.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Check {
    pub port: u16,
    pub target: Target,
}

impl Check {
    /// It asks the DNS of the TUN, so that a site is the same one the clients
    /// get. TCP only: a check opens a page.
    pub(super) fn entry(&self, known: &Known) -> Result<String, ConfigError> {
        let mut out = format!(
            "- address: \"{}:{}\"\n  name: {CHECK_NAME}\n  protocol: {{type: socks, udp_enabled: false}}\n  dns: {{servers: {DNS_GROUP}}}\n  rules:\n",
            Ipv4Addr::LOCALHOST,
            self.port
        );
        policy(&mut out, "{any_destination: true}", &self.target, known)?;
        out.push('\n');
        Ok(out)
    }
}
