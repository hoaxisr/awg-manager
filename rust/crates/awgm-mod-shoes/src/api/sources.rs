//! The sources of a proxy and the switches of its nodes (B75, B76). A body
//! here holds secrets: no refusal and no line of the journal quotes it.

use axum::extract::Path;
use axum::http::header::CACHE_CONTROL;

use super::model::{save, tell, write};
use super::preview::{Preview, preview_of};
use super::proxies::{answer, changed, new_id, no_node, place};
use super::*;
use crate::data::{HeaderModel, Invalid, ProxyModel, ProxyView, SourceModel, Subscription, taken};
use crate::link::node_key;
use crate::sub::{Body, Entry, Item, Key, Rule, parse_body};

fn no_source() -> Fail {
    Fail::module(404, "shoes.no_source", "the proxy has no such source")
}

/// The source `key` as it is kept.
pub(super) fn source_of<'a>(data: &'a Data, (proxy, sid): &Key) -> Result<&'a SourceModel, Fail> {
    let proxy = &data.proxies[place(data, proxy)?];
    proxy.sources.iter().find(|s| s.id == *sid).ok_or_else(no_source)
}

/// The same in a mutator.
pub(super) fn source_in<'a>(proxy: &'a mut ProxyModel, sid: &str) -> Result<&'a mut SourceModel, Fail> {
    proxy.sources.iter_mut().find(|s| s.id == sid).ok_or_else(no_source)
}

fn bad_field(field: &str, message: &str) -> Fail {
    Invalid::at(field, message).fail("shoes.invalid_source")
}

pub(super) fn not_a_subscription() -> Fail {
    bad_field("subscription", "the source is not a subscription")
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

#[derive(Deserialize)]
#[serde(
    tag = "kind",
    rename_all = "camelCase",
    rename_all_fields = "camelCase",
    deny_unknown_fields
)]
enum AddIn {
    /// The one that was downloaded and shown.
    Subscription {
        preview: String,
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

/// Writes what `change` makes of the proxy of `key`, and says in the journal
/// what became of the source: ids and a number (P43). `preview` is what the
/// source is saved with.
async fn put_proxy(
    st: &St,
    key: Key,
    preview: Option<&Preview>,
    change: impl FnOnce(&mut ProxyModel) -> Result<(), Fail> + Send + 'static,
) -> Result<ProxyView, Fail> {
    let of = key.0.clone();
    let set = move |data: &mut Data| changed(data, &of, change).map(drop);
    let written = write(st, set).await?;
    if let Some(preview) = preview {
        st.downloads.saved(key.clone(), preview);
    }
    tell(st, manager::PROXIES, written).await;
    let (id, sid) = key;
    let proxy = answer(st, &id)?;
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
    let (mut skipped, mut shown) = (None, None);
    let source = match body::secret(raw)? {
        AddIn::Subscription { preview, keep, drop, refresh_hours } => {
            let preview = preview_of(&st, &preview, None)?;
            let mut subscription = preview.subscription.clone();
            subscription.refresh_hours = refresh_hours.unwrap_or(subscription.refresh_hours);
            subscription.fetched_at = Some(preview.fetched_at);
            (subscription.keep, subscription.drop) = (keep, drop);
            let nodes = taken(&subscription, &preview.entries)?;
            shown = Some(preview);
            SourceModel { id: sid.clone(), subscription: Some(subscription), nodes }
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
        let proxy = put_proxy(&st, (id, sid), shown.as_deref(), add).await?;
        Ok((StatusCode::CREATED, Json(SourcesOut { proxy, skipped })))
    })
    .await
}

/// A field that is not sent stays.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct EditIn {
    /// Another download, and what it was asked for with: the address, the
    /// profile and the headers are saved by it alone.
    preview: Option<String>,
    keep: Option<Vec<Rule>>,
    drop: Option<Vec<Rule>>,
    refresh_hours: Option<u32>,
    /// The links, instead of the ones there were.
    text: Option<String>,
}

impl EditIn {
    fn apply(self, subscription: &mut Subscription, nodes: &mut Vec<Entry>, shown: Option<&Preview>) -> Result<(), Fail> {
        let conditions = shown.is_some() || self.keep.is_some() || self.drop.is_some();
        *subscription = Subscription {
            keep: self.keep.unwrap_or_else(|| subscription.keep.clone()),
            drop: self.drop.unwrap_or_else(|| subscription.drop.clone()),
            refresh_hours: self.refresh_hours.unwrap_or(subscription.refresh_hours),
            fetched_at: shown.map_or(subscription.fetched_at, |shown| Some(shown.fetched_at)),
            ..shown.map_or(&*subscription, |shown| &shown.subscription).clone()
        };
        if conditions {
            // Without a download at once for the servers that are here; what the
            // new conditions let in comes with the next one.
            *nodes = taken(subscription, shown.map_or(nodes, |shown| &shown.entries))?;
        }
        Ok(())
    }

    fn sets_a_subscription(&self) -> bool {
        self.preview.is_some() || self.keep.is_some() || self.drop.is_some() || self.refresh_hours.is_some()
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
    let key = (id, sid);
    let shown = edit.preview.as_ref().map(|preview| preview_of(&st, preview, Some(&key))).transpose()?;
    whole(&st.clone(), async move {
        let (of, with) = (key.1.clone(), shown.clone());
        let set = move |proxy: &mut ProxyModel| {
            let source = source_in(proxy, &of)?;
            match (&mut source.subscription, entries) {
                (Some(_), Some(_)) => return Err(bad_field("text", "a subscription takes no links")),
                (Some(subscription), None) => edit.apply(subscription, &mut source.nodes, with.as_deref())?,
                (None, _) if edit.sets_a_subscription() => return Err(not_a_subscription()),
                (None, Some(entries)) => source.nodes = entries,
                (None, None) => {}
            }
            proxy.forget_gone();
            Ok(())
        };
        let proxy = put_proxy(&st, key, shown.as_deref(), set).await?;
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
            let gone = proxy.sources.remove(at);
            proxy.order.retain(|key| !gone.nodes.iter().any(|node| node_key(&gone.id, &node.name) == *key));
            proxy.forget_gone();
            Ok(())
        };
        put_proxy(&st, (id, sid), None, take).await.map(Json)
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
    let source = source_of(&data, &(id, sid))?;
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
                    return Err(no_node());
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
