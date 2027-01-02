//! What of the proxies is cut out of what shoes prints before it reaches the
//! journal or the state (P43, P45): the servers of the nodes, the names they
//! are asked for by, and their credentials. A server becomes the node in the
//! controller's words, a credential `***`. Of a DNS server goes the path.

use std::collections::BTreeMap;
use std::net::{IpAddr, SocketAddr};

use crate::config::{ProxyGroup, ProxyNode, Secret, node_name, proxy_name};
use crate::link::{Layers, Proto, Security, Transport};
use crate::rulelist::shown_origin;

/// Shorter secrets would cut pieces out of ordinary words; shoes prints none
/// of them.
const SECRET_LEN: usize = 6;
const HOST_LEN: usize = 4;

/// What may not be shown, with what stands for it. It only grows: connections
/// of a node that was removed still fail after the reload.
#[derive(Default)]
pub(crate) struct Hidden {
    hosts: BTreeMap<String, String>,
    secrets: BTreeMap<String, String>,
}

impl Hidden {
    pub(crate) fn learn(&mut self, groups: &[ProxyGroup]) {
        for group in groups {
            let name = proxy_name(&group.id);
            for node in &group.nodes {
                self.node(&node_name(&name, &node.key), node);
            }
        }
    }

    /// The address of a DoH server can be personal, as in `/dns-query/<id>`; what
    /// is left of it is what the module shows itself (B48).
    pub(crate) fn resolvers(&mut self, servers: &[String]) {
        for server in servers {
            let origin = shown_origin(server);
            if origin == *server {
                continue;
            }
            // shoes also says the path by itself.
            let rest = server.split_once("://").map_or("", |(_, rest)| rest);
            let path = rest.find('/').map_or("", |at| &rest[at..]);
            let path = path.split(['?', '#']).next().unwrap_or_default();
            if path.len() >= SECRET_LEN {
                self.secrets.insert(path.to_owned(), "***".to_owned());
            }
            self.secrets.insert(server.clone(), origin);
        }
    }

    fn node(&mut self, label: &str, node: &ProxyNode) {
        self.host(&node.host, label);
        match &node.proto {
            Proto::Vless(p) => {
                self.secret(&p.uuid);
                p.encryption.iter().for_each(|s| self.secret(s));
                self.layers(&p.layers, label);
            }
            Proto::Trojan(p) => {
                self.secret(&p.password);
                self.layers(&p.layers, label);
            }
            Proto::Shadowsocks(p) => {
                self.secret(&p.password);
                if let Some(tls) = &p.shadow_tls {
                    self.secret(&tls.password);
                    self.host(&tls.sni, label);
                }
            }
            Proto::AnyTls(p) => {
                self.secret(&p.password);
                self.layers(&p.layers, label);
            }
            Proto::Naive(p) => {
                self.secret(&p.username);
                self.secret(&p.password);
                self.layers(&p.layers, label);
            }
            Proto::Vmess(p) => {
                self.secret(&p.uuid);
                self.layers(&p.layers, label);
            }
            Proto::Hysteria2(p) => {
                self.secret(&p.password);
                p.obfs.iter().for_each(|s| self.secret(s));
                p.tls.sni.iter().for_each(|sni| self.host(sni, label));
            }
            Proto::Tuic(p) => {
                self.secret(&p.uuid);
                self.secret(&p.password);
                p.tls.sni.iter().for_each(|sni| self.host(sni, label));
            }
        }
    }

    fn layers(&mut self, layers: &Layers, label: &str) {
        match &layers.security {
            Security::None => {}
            Security::Tls(tls) => tls.sni.iter().for_each(|sni| self.host(sni, label)),
            Security::Reality(r) => {
                // Mostly another site's, but it may be the user's own domain.
                r.sni.iter().for_each(|sni| self.host(sni, label));
                self.secret(&r.public_key);
                r.short_id.iter().chain(&r.mldsa65_verify).for_each(|s| self.secret(s));
            }
        }
        let (host, path, headers) = match &layers.transport {
            Transport::Tcp => return,
            Transport::Ws(ws) => (&ws.host, &ws.path, &ws.headers),
            Transport::Xhttp(x) => (&x.host, &x.path, &x.headers),
        };
        host.iter().for_each(|host| self.host(host, label));
        path.iter().chain(headers.iter().map(|(_, v)| v)).for_each(|s| self.secret(s));
    }

    fn host(&mut self, host: &str, label: &str) {
        // shoes writes an address its own way.
        let canonical = host.parse::<IpAddr>().ok().map(|ip| ip.to_string());
        for host in [Some(host), canonical.as_deref()].into_iter().flatten() {
            if host.len() >= HOST_LEN {
                self.hosts.entry(host.to_owned()).or_insert_with(|| label.to_owned());
            }
        }
    }

    fn secret(&mut self, secret: &Secret) {
        if secret.expose().len() >= SECRET_LEN {
            self.secrets.insert(secret.expose().to_owned(), "***".to_owned());
        }
    }

    /// `line` without what may not be shown. The address a host name was
    /// resolved to is not known here, so every public address goes from a line
    /// that names a server, and from the words shoes says of the next hop it
    /// could not reach.
    pub(crate) fn hide(&self, line: &str) -> String {
        let mut all: Vec<_> = self.secrets.iter().chain(&self.hosts).collect();
        // The longest first: one may be a part of another.
        all.sort_by_key(|(needle, _)| std::cmp::Reverse(needle.len()));
        let mut out = line.to_owned();
        let mut server = false;
        for (needle, label) in all {
            if out.contains(needle.as_str()) {
                server |= self.hosts.contains_key(needle);
                out = out.replace(needle.as_str(), label);
            }
        }
        if server {
            return without_addresses(&out);
        }
        match out.split_once(NEXT_HOP) {
            Some((head, tail)) if !self.hosts.is_empty() => {
                format!("{head}{NEXT_HOP}{}", without_addresses(tail))
            }
            _ => out,
        }
    }
}

/// `src/tcp/socket_connector_impl.rs` of shoes.
const NEXT_HOP: &str = "TCP connect to ";

fn without_addresses(text: &str) -> String {
    let parts = |c: char| c.is_whitespace() || ",()'\"={}".contains(c);
    text.split_inclusive(parts)
        .map(|piece| {
            let word = piece.trim_end_matches(|c| parts(c) || c == ':' || c == '.');
            match public_address(word) {
                true => format!("***{}", &piece[word.len()..]),
                false => piece.to_owned(),
            }
        })
        .collect()
}

/// An address of a server somewhere, alone or with a port, also as the first or
/// the last of a list in brackets.
fn public_address(word: &str) -> bool {
    // `[v6]:port` keeps its brackets; `[v4:port`, the first of a list, loses one.
    let open = word.trim_end_matches(']');
    let tries = [word, open, open.trim_start_matches('['), word.trim_matches(['[', ']'])];
    let ip = tries.iter().find_map(|t| {
        let socket = t.parse::<SocketAddr>().map(|s| s.ip());
        socket.or_else(|_| t.parse::<IpAddr>()).ok()
    });
    match ip {
        Some(IpAddr::V4(ip)) => !(ip.is_private() || ip.is_loopback() || ip.is_unspecified()),
        Some(IpAddr::V6(ip)) => !(ip.is_loopback() || ip.is_unspecified()),
        None => false,
    }
}

#[cfg(test)]
mod tests;
