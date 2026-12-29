//! A subscription before it is saved: downloaded and shown, then saved by the
//! id of the preview (P52). A body here holds secrets, as in `sources`.

use super::proxies::new_id;
use super::refresh::unix;
use super::sources::{not_a_subscription, source_of};
use super::*;
use crate::app::random_hex;
use crate::config::Secret;
use crate::data::{HeaderModel, NodeShown, Profile, SourceSeen, Subscription, check_subscription, shown};
use crate::sub::{Attempt, Entry, Fetched, Key, Outcome, Rule, State as Place, Usage, countries, fetch};

/// What was downloaded. One is kept, the last.
pub(super) struct Preview {
    pub(super) id: String,
    /// The source it is of, `None` for a new one.
    pub(super) of: Option<Key>,
    /// Asked for with these; its conditions are those of the source.
    pub(super) subscription: Subscription,
    pub(super) entries: Vec<Entry>,
    usage: Option<Usage>,
    skipped: usize,
    pub(super) fetched_at: u64,
    pub(super) attempt: Attempt,
}

impl Preview {
    pub(super) fn seen(&self) -> SourceSeen {
        SourceSeen {
            error: None,
            usage: self.usage,
            skipped: self.skipped,
            fetched_at: Some(self.fetched_at),
        }
    }
}

/// The kept preview `id`. Another download took its place, it was saved, or the
/// module was started again: it is gone.
fn kept(st: &St, id: &str) -> Result<Arc<Preview>, Fail> {
    st.downloads.preview().filter(|kept| kept.id == id).ok_or_else(gone)
}

fn gone() -> Fail {
    Fail::module(409, "shoes.preview_gone", "the preview is not kept any more, download it again")
}

/// The preview `id` to save as the source `of`.
pub(super) fn preview_of(st: &St, id: &str, of: Option<&Key>) -> Result<Arc<Preview>, Fail> {
    let preview = kept(st, id)?;
    // The device of one source is not another's.
    if preview.of.as_ref() == of { Ok(preview) } else { Err(gone()) }
}

#[derive(Deserialize)]
#[serde(untagged, rename_all_fields = "camelCase", deny_unknown_fields)]
enum PreviewIn {
    /// Other conditions for what is downloaded.
    Kept {
        preview: String,
        #[serde(default)]
        keep: Vec<Rule>,
        #[serde(default)]
        drop: Vec<Rule>,
    },
    /// A source that is kept. What is not sent is as it is there.
    Saved {
        proxy: String,
        source: String,
        url: Option<String>,
        profile: Option<Profile>,
        headers: Option<Vec<HeaderModel>>,
        keep: Option<Vec<Rule>>,
        drop: Option<Vec<Rule>>,
    },
    New {
        url: String,
        profile: Option<Profile>,
        #[serde(default)]
        headers: Vec<HeaderModel>,
        #[serde(default)]
        keep: Vec<Rule>,
        #[serde(default)]
        drop: Vec<Rule>,
    },
}

#[derive(Serialize)]
pub(super) struct PreviewOut {
    preview: String,
    usage: Option<Usage>,
    skipped: usize,
    nodes: Vec<PreviewNode>,
}

#[derive(Serialize)]
struct PreviewNode {
    #[serde(flatten)]
    shown: NodeShown,
    /// By the function the conditions go by.
    countries: Vec<String>,
    state: Place,
}

pub(super) async fn post(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<Json<PreviewOut>, Fail> {
    let (of, mut subscription) = match body::secret(raw)? {
        PreviewIn::Kept { preview, keep, drop } => {
            let preview = kept(&st, &preview)?;
            let mut subscription = preview.subscription.clone();
            (subscription.keep, subscription.drop) = (keep, drop);
            check_subscription(&subscription, "")?;
            return Ok(Json(out(&st, &preview, &subscription)));
        }
        PreviewIn::Saved { proxy, source, url, profile, headers, keep, drop } => {
            let key = (proxy, source);
            let kept = source_of(&st.store.get(), &key)?.subscription.clone();
            let mut subscription = kept.ok_or_else(not_a_subscription)?;
            if let Some(url) = url {
                subscription.url = Subscription::new(&url).url;
            }
            subscription.profile = profile.unwrap_or(subscription.profile);
            subscription.headers = headers.unwrap_or(subscription.headers);
            subscription.keep = keep.unwrap_or(subscription.keep);
            subscription.drop = drop.unwrap_or(subscription.drop);
            (Some(key), subscription)
        }
        PreviewIn::New { url, profile, headers, keep, drop } => {
            let mut subscription = Subscription::new(&url);
            subscription.profile = profile.unwrap_or(subscription.profile);
            (subscription.headers, subscription.keep, subscription.drop) = (headers, keep, drop);
            (None, subscription)
        }
    };
    check_subscription(&subscription, "")?;
    give_hwid(&st, &mut subscription)?;
    // Not a change (B66): when the client goes away, so does the download.
    let attempt = st.downloads.attempt(Outcome::Done);
    let Fetched { body, usage } = fetch(&st.downloads.client, &subscription).await?;
    let preview = Arc::new(Preview {
        id: new_id('v')?,
        of,
        subscription,
        entries: body.entries,
        usage,
        skipped: body.skipped,
        fetched_at: unix(attempt.clock),
        attempt,
    });
    st.downloads.keep_preview(Arc::clone(&preview));
    Ok(Json(out(&st, &preview, &preview.subscription)))
}

/// The device a panel counts for the Happ profile (P56): made once for a source,
/// so a second preview of the same address has the one of the first.
fn give_hwid(st: &St, subscription: &mut Subscription) -> Result<(), Fail> {
    if subscription.profile != Profile::Happ || subscription.hwid.is_some() {
        return Ok(());
    }
    let last = st.downloads.preview().filter(|last| last.subscription.url == subscription.url);
    subscription.hwid = match last.and_then(|last| last.subscription.hwid.clone()) {
        Some(hwid) => Some(hwid),
        None => {
            let random = random_hex(16).map_err(|e| Fail::common(Code::Internal, e.to_string()))?;
            Some(Secret::new(random))
        }
    };
    Ok(())
}

/// The servers of `preview` under the conditions of `subscription`.
fn out(st: &St, preview: &Preview, subscription: &Subscription) -> PreviewOut {
    let fake = st.store.get().model.fake_ip.ranges();
    let names: Vec<&str> = preview.entries.iter().map(|entry| entry.name.as_str()).collect();
    let states = crate::sub::select(&names, &subscription.keep, &subscription.drop).states;
    let nodes = preview.entries.iter().zip(states).map(|(entry, state)| PreviewNode {
        shown: shown(entry, &fake),
        countries: countries(&entry.name),
        state,
    });
    PreviewOut {
        preview: preview.id.clone(),
        usage: preview.usage,
        skipped: preview.skipped,
        nodes: nodes.collect(),
    }
}
