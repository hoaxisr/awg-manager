//! XHTTP of a link, its `extra` included. What changes the wire and shoes
//! lacks refuses the node; what only tunes Xray's own side (`xmux`, …) is
//! passed over. A value shoes would reject refuses the node too: it would
//! fail the whole configuration.

use serde_json::{Map, Value};

use crate::config::Secret;

use super::spec::{BadLink, LinkError, Unsupported, Xhttp};
use super::uri::{Params, param};

const PLACEMENTS: &[&str] = &["path", "query", "header", "cookie"];
const PADDING_PLACEMENTS: &[&str] = &["queryInHeader", "header", "query", "cookie"];
const PADDING_METHODS: &[&str] = &["repeat-x", "tokenish"];
const DATA_PLACEMENTS: &[&str] = &["auto", "body", "header", "cookie"];
/// Headers the transport writes itself.
const FRAMING: &[&str] = &[
    "host", "keep-alive", "proxy-connection", "content-length", "transfer-encoding", "connection",
    "upgrade", "te", "trailer", "referer",
];

type Extra = Map<String, Value>;
/// shoes field and value.
type Options = Vec<(&'static str, Secret)>;

pub(crate) fn parse(params: &Params, host: Option<String>) -> Result<Xhttp, LinkError> {
    let mode = match param(params, "mode").unwrap_or("auto").to_ascii_lowercase().as_str() {
        "auto" => None,
        "packet-up" => Some("packet-up"),
        "stream-up" => Some("stream-up"),
        "stream-one" => Some("stream-one"),
        _ => return Err(Unsupported::XhttpOption.into()),
    };
    let extra = match param(params, "extra") {
        Some(text) => serde_json::from_str::<Extra>(text).map_err(|_| BadLink::Extra)?,
        None => Extra::new(),
    };
    match extra.get("downloadSettings") {
        None | Some(Value::Null) => {}
        Some(Value::Object(o)) if o.is_empty() => {}
        Some(_) => return Err(Unsupported::DownloadSettings.into()),
    }
    // Xray's old name for sessionIDPlacement.
    if !matches!(text(&extra, "sessionPlacement")?, None | Some("path")) {
        return Err(Unsupported::XhttpOption.into());
    }
    let padding_obfs = extra.get("xPaddingObfsMode") == Some(&Value::Bool(true));
    let (options, needs_packet_up) = options(&extra, padding_obfs)?;
    if needs_packet_up && mode != Some("packet-up") {
        return Err(Unsupported::XhttpOption.into());
    }
    Ok(Xhttp {
        path: param(params, "path").map(Secret::new),
        host,
        mode,
        no_grpc_header: extra.get("noGRPCHeader") == Some(&Value::Bool(true)),
        padding_obfs,
        options,
        headers: headers(&extra)?,
    })
}

/// The options under shoes' names, and whether they need `packet-up`.
/// A key is kept only where the option it belongs to is in use.
fn options(extra: &Extra, obfs: bool) -> Result<(Options, bool), LinkError> {
    let mut out = Vec::new();
    let mut put = |name, value: Option<&str>| {
        if let Some(value) = value {
            out.push((name, Secret::new(value)));
        }
        value.is_some()
    };
    put("x_padding_bytes", range(extra, "xPaddingBytes")?.as_deref());
    put("sc_max_each_post_bytes", range(extra, "scMaxEachPostBytes")?.as_deref());
    put("sc_min_posts_interval_ms", range(extra, "scMinPostsIntervalMs")?.as_deref());
    if obfs {
        put("x_padding_key", text(extra, "xPaddingKey")?);
        put("x_padding_header", text(extra, "xPaddingHeader")?);
        put("x_padding_placement", choice(extra, "xPaddingPlacement", PADDING_PLACEMENTS)?);
        put("x_padding_method", choice(extra, "xPaddingMethod", PADDING_METHODS)?);
    }
    let method = text(extra, "uplinkHTTPMethod")?.map(str::to_ascii_uppercase);
    let method = method.as_deref().filter(|m| *m != "POST");
    if method.is_some_and(|m| m == "CONNECT" || !m.bytes().all(|b| b.is_ascii_alphabetic())) {
        return Err(Unsupported::XhttpOption.into());
    }
    put("uplink_http_method", method);
    if put("session_id_placement", choice(extra, "sessionIDPlacement", PLACEMENTS)?) {
        put("session_id_key", text(extra, "sessionIDKey")?);
    }
    if put("session_id_table", text(extra, "sessionIDTable")?) {
        put("session_id_length", range(extra, "sessionIDLength")?.as_deref());
    }
    if put("seq_placement", choice(extra, "seqPlacement", PLACEMENTS)?) {
        put("seq_key", text(extra, "seqKey")?);
    }
    // `body` sends what the default does.
    let data = choice(extra, "uplinkDataPlacement", DATA_PLACEMENTS)?.filter(|p| *p != "body");
    if put("uplink_data_placement", data) {
        put("uplink_data_key", text(extra, "uplinkDataKey")?);
        put("uplink_chunk_size", range(extra, "uplinkChunkSize")?.as_deref());
    }
    let needs_packet_up = data.is_some() || matches!(method, Some("GET" | "HEAD"));
    Ok((out, needs_packet_up))
}

/// Non-empty text under `key`.
fn text<'a>(extra: &'a Extra, key: &str) -> Result<Option<&'a str>, LinkError> {
    match extra.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(s)) => Ok(Some(s.as_str()).filter(|s| !s.is_empty())),
        Some(_) => Err(Unsupported::XhttpOption.into()),
    }
}

/// One of `values`; the first is the default and is left out.
fn choice<'a>(extra: &'a Extra, key: &str, values: &[&str]) -> Result<Option<&'a str>, LinkError> {
    let value = text(extra, key)?;
    if value.is_some_and(|v| !values.contains(&v)) {
        return Err(Unsupported::XhttpOption.into());
    }
    Ok(value.filter(|v| *v != values[0]))
}

/// `100` or `100-1000`; Xray reads zero as its own default.
fn range(extra: &Extra, key: &str) -> Result<Option<String>, LinkError> {
    let text = match extra.get(key) {
        None | Some(Value::Null) => return Ok(None),
        Some(Value::Number(n)) => n.to_string(),
        Some(Value::String(s)) => s.trim().to_string(),
        Some(_) => return Err(Unsupported::XhttpOption.into()),
    };
    let (from, to) = text.split_once('-').unwrap_or((&text, &text));
    let number = |s: &str| s.bytes().all(|b| b.is_ascii_digit()).then(|| s.parse::<u32>().ok()).flatten();
    match (number(from), number(to)) {
        (Some(0), Some(0)) => Ok(None),
        (Some(from), Some(to)) if from <= to => Ok(Some(text)),
        _ => Err(Unsupported::XhttpOption.into()),
    }
}

fn headers(extra: &Extra) -> Result<Vec<(String, Secret)>, LinkError> {
    let map = match extra.get("headers") {
        None | Some(Value::Null) => return Ok(Vec::new()),
        Some(Value::Object(map)) => map,
        Some(_) => return Err(Unsupported::XhttpOption.into()),
    };
    let mut out: Vec<(String, Secret)> = Vec::new();
    for (name, value) in map {
        let token = !name.is_empty()
            && name.bytes().all(|b| b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b));
        let taken = FRAMING.iter().any(|f| name.eq_ignore_ascii_case(f))
            || out.iter().any(|(seen, _)| seen.eq_ignore_ascii_case(name));
        let value = value.as_str().filter(|v| {
            !v.chars().any(|c| c.is_control() && c != '\t') && *v == v.trim_matches([' ', '\t'])
        });
        match value {
            Some(value) if token && !taken => out.push((name.clone(), Secret::new(value))),
            _ => return Err(Unsupported::XhttpOption.into()),
        }
    }
    Ok(out)
}
