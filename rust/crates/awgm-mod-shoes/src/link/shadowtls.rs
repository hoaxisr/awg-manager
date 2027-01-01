//! The `shadow-tls` plugin of Shadowsocks, as SIP003 writes it:
//! `name;key=value;…`, with `\` before a `;`, `=` or `\` that is meant as one.
//! shoes has version 3 alone.

use crate::config::Secret;

use super::check;
use super::spec::*;

pub(super) fn plugin(spec: &str) -> Result<ShadowTls, LinkError> {
    let mut items = items(spec).into_iter();
    if items.next().is_none_or(|(name, _)| name != "shadow-tls") {
        return Err(Unsupported::Plugin.into());
    }
    let (mut host, mut password, mut version) = (String::new(), String::new(), String::new());
    for (key, value) in items {
        match key.as_str() {
            "host" => host = value,
            "password" => password = value,
            "version" => version = value,
            // Nothing the node depends on: the engine checks no certificate,
            // the password is what proves the server.
            "" | "alpn" | "skip-cert-verify" => {}
            _ => return Err(Unsupported::Plugin.into()),
        }
    }
    if version != "3" {
        return Err(Unsupported::Plugin.into());
    }
    if !check::server_name(&host) {
        return Err(BadLink::Sni.into());
    }
    if password.is_empty() {
        return Err(BadLink::Credential.into());
    }
    Ok(ShadowTls { password: Secret::new(password), sni: host })
}

/// A plugin and its options as a link writes them.
pub(crate) fn plugin_spec<'a>(name: &str, options: impl Iterator<Item = (&'a str, String)>) -> String {
    let escaped = |text: &str| text.replace('\\', r"\\").replace(';', r"\;").replace('=', r"\=");
    options.fold(escaped(name), |spec, (key, value)| format!("{spec};{}={}", escaped(key), escaped(&value)))
}

/// The items of `spec`, each as its key and value.
fn items(spec: &str) -> Vec<(String, String)> {
    let mut items = vec![(String::new(), String::new())];
    let (mut in_value, mut escaped) = (false, false);
    for c in spec.chars() {
        match c {
            '\\' if !escaped => {
                escaped = true;
                continue;
            }
            ';' if !escaped => {
                items.push(Default::default());
                in_value = false;
            }
            '=' if !escaped && !in_value => in_value = true,
            c => {
                if let Some((key, value)) = items.last_mut() {
                    if in_value { value.push(c) } else { key.push(c) }
                }
            }
        }
        escaped = false;
    }
    items
}
