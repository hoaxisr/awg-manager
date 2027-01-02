//! Downloads a subscription as the application of its profile does (P16, P56).
//! What `awgm-fetch` says of a failure is not passed on: only its kind is.

use awgm_proto::fail::Fail;
use awgm_proto::fetch::client::{FetchClient, FetchError, FetchRequest};
use awgm_proto::fetch::{CERT_NOT_YET_VALID, MAX_REDIRECTS, MAX_RESPONSE_LIMIT};
use serde_json::json;

use super::{Body, BodyError, Usage, parse_body, parse_usage};
use crate::data::{Profile, Subscription};
use crate::manager;

pub struct Fetched {
    pub body: Body,
    pub usage: Option<Usage>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubError {
    Unavailable,
    Tls,
    /// The certificate is one of the future: the clock of the router is not set.
    Clock,
    Status(u16),
    /// Not a list of servers.
    Format,
    /// A list without one.
    Empty,
    /// The module stops.
    Stopped,
}

pub async fn fetch(client: &FetchClient, subscription: &Subscription) -> Result<Fetched, SubError> {
    let request = FetchRequest {
        method: "GET",
        url: subscription.url.expose(),
        headers: &headers(subscription),
        body: "",
        route: None,
        timeout_sec: None,
        max_bytes: Some(MAX_RESPONSE_LIMIT),
    };
    let (status, headers, body) = client.request_following(request, MAX_REDIRECTS).await?;
    if !(200..300).contains(&status) {
        return Err(SubError::Status(status));
    }
    // Reading can take long, and the module has one thread for its requests.
    let body = tokio::task::spawn_blocking(move || parse_body(body.as_bytes()))
        .await
        .map_err(|_| SubError::Stopped)?
        .map_err(|e| match e {
            BodyError::NotLinks => SubError::Format,
            BodyError::Empty => SubError::Empty,
        })?;
    let usage = headers.get("subscription-userinfo").and_then(|value| parse_usage(value));
    Ok(Fetched { body, usage })
}

/// The headers of the profile, and those of the user over them. Those of Happ
/// and v2rayN are the ones AWG Manager 2.x sends
/// (`internal/singbox/subscription/header_profiles.go`).
fn headers(subscription: &Subscription) -> Vec<(&str, &str)> {
    let mut headers = match subscription.profile {
        Profile::Clash => vec![("User-Agent", "clash.meta/v1.19.36")],
        Profile::V2rayN => vec![("User-Agent", "v2rayN/6.42 (Windows NT 10.0; Win64; x64)")],
        Profile::Happ => vec![
            ("User-Agent", "Happ/4.6.0/ios/1766000000"),
            ("X-Device-OS", "iOS"),
            ("X-Device-Locale", "ru"),
            ("X-Ver-OS", "18.1"),
            ("X-App-Version", "4.6.0"),
            ("X-Device-Model", "iPhone 16 Pro"),
        ],
    };
    if let (Profile::Happ, Some(hwid)) = (subscription.profile, &subscription.hwid) {
        headers.push(("X-HWID", hwid.expose()));
    }
    let own = &subscription.headers;
    headers.retain(|(name, _)| !own.iter().any(|header| header.name.eq_ignore_ascii_case(name)));
    headers.extend(own.iter().map(|header| (header.name.as_str(), header.value.expose())));
    headers
}

impl From<FetchError> for SubError {
    fn from(error: FetchError) -> SubError {
        match error {
            FetchError::Tls(reason) if reason.contains(CERT_NOT_YET_VALID) => SubError::Clock,
            FetchError::Tls(_) => SubError::Tls,
            // Not a text, or a longer one than any list is.
            FetchError::BadResponse(_) => SubError::Format,
            FetchError::Cancelled => SubError::Stopped,
            FetchError::Network(_) | FetchError::Socks(_) | FetchError::Unavailable(_) | FetchError::InvalidRequest(_) => {
                SubError::Unavailable
            }
        }
    }
}

impl From<SubError> for Fail {
    fn from(error: SubError) -> Fail {
        let (code, message) = match error {
            SubError::Unavailable => ("shoes.sub_unavailable", "the server of the subscription did not answer"),
            SubError::Tls => ("shoes.sub_tls", "the certificate of the subscription server is not valid"),
            SubError::Clock => ("shoes.sub_clock", "the clock of the router is not set"),
            SubError::Status(status) => {
                let message = format!("the server of the subscription answered {status}");
                return Fail::module(502, "shoes.sub_status", message).with_details(json!({ "status": status }));
            }
            SubError::Format => ("shoes.sub_format", "the answer is neither Clash YAML nor a list of links"),
            SubError::Empty => ("shoes.sub_empty", "there is no server in the subscription"),
            SubError::Stopped => return manager::gone(),
        };
        Fail::module(502, code, message)
    }
}
