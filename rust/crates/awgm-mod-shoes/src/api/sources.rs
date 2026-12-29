//! The sources of a proxy and the switches of its nodes (B75, B76). A body
//! here holds secrets: no refusal and no line of the journal quotes it.

use axum::extract::Path;
use axum::http::header::CACHE_CONTROL;

use super::model::save;
use super::proxies::{answer, changed, new_id, place};
use super::*;
use crate::app::random_hex;
use crate::config::Secret;
use crate::data::{HeaderModel, Invalid, Profile, ProxyModel, ProxyView, SourceModel, Subscription};
use crate::sub::{Body, Entry, Item, Rule, parse_body};

fn no_source() -> Fail {
    Fail::module(404, "shoes.no_source", "the proxy has no such source")
}

fn bad_field(field: &str, message: &str) -> Fail {
    Invalid::at(field, message).fail("shoes.invalid_source")
}

/// The servers in pasted text.
fn pasted(text: &str) -> Result<Body, Fail> {
    let none = |_| Fail::module(400, "shoes.no_links", "there is no link of a known scheme in the text");
    parse_body(text.as_bytes()).map_err(none)
}

/// What of pasted text was left out.
#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct Skipped {
    skipped: usize,
    skipped_lines: Vec<usize>,
}

#[derive(Serialize)]
pub(super) struct SourcesOut {
    #[serde(flatten)]
    proxy: ProxyView,
    #[serde(flatten)]
    skipped: Option<Skipped>,
}

/// The device a panel counts for the Happ profile (P56).
fn new_hwid() -> Result<Secret, Fail> {
    random_hex(16)
        .map(Secret::new)
        .map_err(|e| Fail::common(Code::Internal, e.to_string()))
}

fn give_hwid(subscription: &mut Subscription, hwid: Secret) {
    if subscription.profile == Profile::Happ && subscription.hwid.is_none() {
        subscription.hwid = Some(hwid);
    }
}

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum AddIn {
    Subscription {
        url: String,
        profile: Option<Profile>,
        #[serde(default)]
        headers: Vec<HeaderModel>,
        #[serde(default)]
        keep: Vec<Rule>,
        #[serde(default)]
        drop: Vec<Rule>,
        refresh_hours: Option<u32>,
    },
    Links {
        text: String,
    },
}

/// Writes what `change` makes of the proxy `id`, and says in the journal what
/// became of its source `sid`: ids and a number (P43).
async fn put_proxy(
    st: &St,
    id: &str,
    sid: &str,
    change: impl FnOnce(&mut ProxyModel) -> Result<(), Fail> + Send + 'static,
) -> Result<ProxyView, Fail> {
    let of = id.to_owned();
    let set = move |data: &mut Data| changed(data, &of, change).map(drop);
    save(st, manager::PROXIES, set).await?;
    let proxy = answer(st, id)?;
    let nodes = proxy.sources.iter().find(|s| s.id == sid).map(|s| s.nodes);
    match nodes {
        Some(nodes) => log::info(format_args!("proxy {id}: source {sid} saved, nodes: {nodes}")),
        None => log::info(format_args!("proxy {id}: source {sid} removed")),
    }
    Ok(proxy)
}

pub(super) async fn add_source(
    State(st): State<St>,
    Path(id): Path<String>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<SourcesOut>), Fail> {
    let sid = new_id('s')?;
    let mut skipped = None;
    let source = match body::secret(raw)? {
        AddIn::Subscription {
            url,
            profile,
            headers,
            keep,
            drop,
            refresh_hours,
        } => {
            let mut subscription = Subscription::new(&url);
            subscription.profile = profile.unwrap_or(subscription.profile);
            subscription.refresh_hours = refresh_hours.unwrap_or(subscription.refresh_hours);
            (subscription.headers, subscription.keep, subscription.drop) = (headers, keep, drop);
            give_hwid(&mut subscription, new_hwid()?);
            // Its servers come with a download.
            SourceModel {
                id: sid.clone(),
                subscription: Some(subscription),
                nodes: Vec::new(),
            }
        }
        AddIn::Links { text } => {
            let body = pasted(&text)?;
            skipped = Some(Skipped {
                skipped: body.skipped,
                skipped_lines: body.skipped_lines,
            });
            SourceModel {
                id: sid.clone(),
                subscription: None,
                nodes: body.entries,
            }
        }
    };
    whole(&st.clone(), async move {
        let add = move |proxy: &mut ProxyModel| {
            proxy.sources.push(source);
            Ok(())
        };
        let proxy = put_proxy(&st, &id, &sid, add).await?;
        Ok((StatusCode::CREATED, Json(SourcesOut { proxy, skipped })))
    })
    .await
}

/// A field that is not sent stays, a secret one too.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EditIn {
    url: Option<String>,
    profile: Option<Profile>,
    headers: Option<Vec<HeaderModel>>,
    keep: Option<Vec<Rule>>,
    drop: Option<Vec<Rule>>,
    refresh_hours: Option<u32>,
    /// The links, instead of the ones there were.
    text: Option<String>,
}

impl EditIn {
    fn apply(self, subscription: &mut Subscription, nodes: &mut Vec<Entry>, hwid: Secret) {
        if let Some(url) = self.url {
            let url = Subscription::new(&url).url;
            if url != subscription.url {
                // Nothing was downloaded from the new address yet.
                (subscription.url, subscription.fetched_at) = (url, None);
            }
        }
        subscription.profile = self.profile.unwrap_or(subscription.profile);
        subscription.refresh_hours = self.refresh_hours.unwrap_or(subscription.refresh_hours);
        if let Some(headers) = self.headers {
            subscription.headers = headers;
        }
        give_hwid(subscription, hwid);
        let conditions = self.keep.is_some() || self.drop.is_some();
        if let Some(keep) = self.keep {
            subscription.keep = keep;
        }
        if let Some(drop) = self.drop {
            subscription.drop = drop;
        }
        if conditions {
            // At once for the servers that are here; what the new conditions
            // let in comes with the next download.
            *nodes = subscription.take(nodes);
        }
    }

    fn sets_a_subscription(&self) -> bool {
        self.url.is_some()
            || self.profile.is_some()
            || self.headers.is_some()
            || self.keep.is_some()
            || self.drop.is_some()
            || self.refresh_hours.is_some()
    }
}

pub(super) async fn update_source(
    State(st): State<St>,
    Path((id, sid)): Path<(String, String)>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<Json<SourcesOut>, Fail> {
    let mut edit: EditIn = body::secret(raw)?;
    let body = edit.text.take().map(|text| pasted(&text)).transpose()?;
    let (entries, skipped): (Option<Vec<Entry>>, _) = match body {
        Some(body) => {
            let skipped = Skipped {
                skipped: body.skipped,
                skipped_lines: body.skipped_lines,
            };
            (Some(body.entries), Some(skipped))
        }
        None => (None, None),
    };
    let hwid = new_hwid()?;
    whole(&st.clone(), async move {
        let of = sid.clone();
        let set = move |proxy: &mut ProxyModel| {
            let source = proxy.sources.iter_mut().find(|s| s.id == of).ok_or_else(no_source)?;
            match (&mut source.subscription, entries) {
                (Some(_), Some(_)) => return Err(bad_field("text", "a subscription takes no links")),
                (Some(subscription), None) => edit.apply(subscription, &mut source.nodes, hwid),
                (None, _) if edit.sets_a_subscription() => {
                    return Err(bad_field("subscription", "the source is not a subscription"));
                }
                (None, Some(entries)) => source.nodes = entries,
                (None, None) => {}
            }
            proxy.forget_gone();
            Ok(())
        };
        let proxy = put_proxy(&st, &id, &sid, set).await?;
        Ok(Json(SourcesOut { proxy, skipped }))
    })
    .await
}

pub(super) async fn remove_source(
    State(st): State<St>,
    Path((id, sid)): Path<(String, String)>,
) -> Result<Json<ProxyView>, Fail> {
    whole(&st.clone(), async move {
        let of = sid.clone();
        let take = move |proxy: &mut ProxyModel| {
            let at = proxy.sources.iter().position(|s| s.id == of).ok_or_else(no_source)?;
            proxy.sources.remove(at);
            proxy.forget_gone();
            Ok(())
        };
        put_proxy(&st, &id, &sid, take).await.map(Json)
    })
    .await
}

/// The secrets of a source, for the one who asks to see them (P57).
#[derive(Serialize)]
#[serde(untagged)]
pub(super) enum Revealed {
    Subscription {
        url: String,
        headers: Vec<HeaderModel>,
    },
    Links {
        links: Vec<String>,
    },
}

pub(super) async fn reveal(
    State(st): State<St>,
    Path((id, sid)): Path<(String, String)>,
) -> Result<([(axum::http::HeaderName, &'static str); 1], Json<Revealed>), Fail> {
    let data = st.store.get();
    let proxy = &data.proxies[place(&data, &id)?];
    let source = proxy.sources.iter().find(|s| s.id == sid).ok_or_else(no_source)?;
    let revealed = match &source.subscription {
        Some(subscription) => Revealed::Subscription {
            url: subscription.url.expose().to_owned(),
            headers: subscription.headers.clone(),
        },
        None => Revealed::Links {
            links: source
                .nodes
                .iter()
                .map(|node| match &node.item {
                    Item::Link(link) => link.clone(),
                    Item::Clash(entry) => entry.to_string(),
                })
                .collect(),
        },
    };
    Ok(([(CACHE_CONTROL, "no-store")], Json(revealed)))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SwitchIn {
    enabled: bool,
}

pub(super) async fn set_node(
    State(st): State<St>,
    Path((id, key)): Path<(String, String)>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<Json<ProxyView>, Fail> {
    let SwitchIn { enabled } = body::json(raw)?;
    whole(&st.clone(), async move {
        let of = id.clone();
        let set = move |data: &mut Data| {
            let switch = |proxy: &mut ProxyModel| {
                if !proxy.node_keys().contains(&key) {
                    return Err(Fail::module(404, "shoes.no_node", "the proxy has no such node"));
                }
                if enabled {
                    proxy.disabled.remove(&key);
                } else {
                    proxy.disabled.insert(key);
                }
                Ok(())
            };
            changed(data, &of, switch).map(drop)
        };
        save(&st, manager::PROXIES, set).await?;
        Ok(Json(answer(&st, &id)?))
    })
    .await
}
