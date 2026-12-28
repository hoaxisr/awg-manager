//! WebSocket of a link. shoes writes path and `Host` into the request as they
//! are, so they are made fit for one here.

use serde_json::Value;

use crate::config::Secret;

use super::check;
use super::spec::{BadLink, Ws};
use super::stream::{host, lower};
use super::uri::{Params, param};

/// The parameter for headers of a Clash entry, a JSON object. No link has it:
/// names in a query are in lower case.
pub(crate) const HEADERS: &str = "wsHeaders";

/// What Xray sends at most by default; twice as much would overrun the
/// engine's line of 4096 bytes.
const MAX_EARLY_DATA: u16 = 2048;

pub(super) fn parse(params: &Params) -> Result<Ws, BadLink> {
    let (path, in_path) = param(params, "path").map(split_early_data).unwrap_or_default();
    // The server has to look for the data where shoes puts it.
    let usual = ["", "sec-websocket-protocol"].contains(&lower(params, "eh").as_str());
    let early_data = in_path.or_else(|| size(param(params, "ed").filter(|_| usual)?));
    let headers = param(params, HEADERS).and_then(|text| serde_json::from_str::<Value>(text).ok());
    Ok(Ws {
        path: if path.is_empty() { None } else { Some(Secret::new(check::path(&escaped(&path))?)) },
        host: host(params)?,
        early_data,
        headers: check::headers(headers.as_ref())?,
    })
}

fn size(text: &str) -> Option<u16> {
    let size: u32 = text.parse().ok()?;
    (size > 0).then(|| size.min(MAX_EARLY_DATA.into()) as u16)
}

/// `ed=N` in the path is Xray's way to ask for early data, not part of the path.
fn split_early_data(path: &str) -> (String, Option<u16>) {
    let Some((base, query)) = path.split_once('?') else {
        return (path.to_string(), None);
    };
    let (early, rest): (Vec<&str>, Vec<&str>) = query.split('&').partition(|pair| pair.starts_with("ed="));
    let early = early.last().and_then(|pair| size(&pair[3..]));
    (if rest.is_empty() { base.to_string() } else { format!("{base}?{}", rest.join("&")) }, early)
}

/// From `/`, and nothing in it that ends a request line. `%` stays: what is
/// escaped already is not escaped twice.
fn escaped(path: &str) -> String {
    let mut out = String::from(if path.starts_with('/') { "" } else { "/" });
    for byte in path.bytes() {
        if byte.is_ascii_graphic() && byte != b'#' {
            out.push(byte.into());
        } else {
            out += &format!("%{byte:02X}");
        }
    }
    out
}
