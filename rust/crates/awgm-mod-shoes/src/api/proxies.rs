//! Proxies: the list and the life of one (B74).

use std::collections::BTreeSet;

use awgm_proto::body::present;
use axum::extract::Path;

use super::model::save;
use super::*;
use crate::app::random_hex;
use crate::data::{Invalid, PickModel, ProxyModel, ProxyView, UsedIn, check_proxy, used_in, view};

fn no_proxy() -> Fail {
    Fail::module(404, "shoes.no_proxy", "there is no such proxy")
}

pub(super) fn no_node() -> Fail {
    Fail::module(404, "shoes.no_node", "the proxy has no such node")
}

/// The place of the proxy `id` in the list.
pub(super) fn place(data: &Data, id: &str) -> Result<usize, Fail> {
    data.proxies.iter().position(|p| p.id == id).ok_or_else(no_proxy)
}

/// An id nothing had before: what is left of a removed one is never met again.
pub(super) fn new_id(prefix: char) -> Result<String, Fail> {
    let random = random_hex(6).map_err(|e| Fail::common(Code::Internal, e.to_string()))?;
    Ok(format!("{prefix}{random}"))
}

/// What is answered of the proxy `id` as it is now.
pub(super) fn answer(st: &St, id: &str) -> Result<ProxyView, Fail> {
    let data = st.store.get();
    let at = place(&data, id)?;
    Ok(view(&data.model, &data.proxies[at], &st.downloads.seen()))
}

/// In a mutator: what `change` makes of the proxy `id` is checked whole, then
/// put back. Its place in the list is answered.
pub(super) fn changed(
    data: &mut Data,
    id: &str,
    change: impl FnOnce(&mut ProxyModel) -> Result<(), Fail>,
) -> Result<usize, Fail> {
    let at = place(data, id)?;
    let mut proxy = data.proxies[at].clone();
    change(&mut proxy)?;
    check_proxy(&proxy)?;
    data.proxies[at] = proxy;
    Ok(at)
}

pub(super) async fn list(State(st): State<St>) -> Json<Vec<ProxyView>> {
    let (data, seen) = (st.store.get(), st.downloads.seen());
    Json(data.proxies.iter().map(|proxy| view(&data.model, proxy, &seen)).collect())
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct NewIn {
    title: String,
    icon: Option<String>,
}

pub(super) async fn create(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<(StatusCode, Json<ProxyView>), Fail> {
    let NewIn { title, icon } = body::json(raw)?;
    let proxy = ProxyModel {
        id: new_id('p')?,
        title: title.trim().to_owned(),
        icon,
        enabled: true,
        pick: PickModel::Manual,
        uplink: None,
        sources: Vec::new(),
        disabled: Default::default(),
        chosen: None,
        order: Vec::new(),
    };
    check_proxy(&proxy)?;
    whole(&st.clone(), async move {
        let id = proxy.id.clone();
        let add = move |data: &mut Data| {
            data.proxies.push(proxy);
            Ok(())
        };
        save(&st, manager::PROXIES, add).await?;
        Ok((StatusCode::CREATED, Json(answer(&st, &id)?)))
    })
    .await
}

/// A field that is not sent stays; `null` takes `icon` and `uplink` away.
#[derive(Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct EditIn {
    title: Option<String>,
    #[serde(default, deserialize_with = "present")]
    icon: Option<Option<String>>,
    enabled: Option<bool>,
    pick: Option<PickModel>,
    #[serde(default, deserialize_with = "present")]
    uplink: Option<Option<Exit>>,
    /// The new place in the list, from 0.
    order: Option<usize>,
    /// The keys of the nodes to put first, the whole list.
    node_order: Option<Vec<String>>,
}

pub(super) async fn update(
    State(st): State<St>,
    Path(id): Path<String>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<Json<ProxyView>, Fail> {
    let edit = body::json(raw)?;
    whole(&st.clone(), edited(st, id, edit)).await
}

async fn edited(st: St, id: String, edit: EditIn) -> Result<Json<ProxyView>, Fail> {
    // Why the new uplink cannot be one, asked before the mutator.
    let refusal = match &edit.uplink {
        Some(Some(uplink)) => {
            let of = BTreeSet::from([uplink.clone()]);
            Exits::read_for(&st.core, &st.net, &of).await.map_err(Fail::from)?.refusal(uplink)
        }
        _ => None,
    };
    let of = id.clone();
    let set = move |data: &mut Data| {
        let at = changed(data, &of, |proxy| {
            if let Some(title) = edit.title {
                proxy.title = title.trim().to_owned();
            }
            if let Some(icon) = edit.icon {
                proxy.icon = icon;
            }
            if let Some(enabled) = edit.enabled {
                proxy.enabled = enabled;
            }
            if let Some(pick) = edit.pick {
                proxy.pick = pick;
            }
            if let Some(uplink) = edit.uplink {
                // One that is stored and gone since stays, as in a model (B47).
                if let Some(why) = refusal.filter(|_| uplink != proxy.uplink) {
                    return Err(Invalid::at("uplink", why).fail("shoes.invalid_proxy"));
                }
                proxy.uplink = uplink;
            }
            if let Some(order) = edit.node_order {
                proxy.pin(order).map_err(|e| e.fail("shoes.invalid_proxy"))?;
            }
            Ok(())
        })?;
        if let Some(to) = edit.order {
            let proxy = data.proxies.remove(at);
            data.proxies.insert(to.min(data.proxies.len()), proxy);
        }
        Ok(())
    };
    save(&st, manager::PROXIES, set).await?;
    Ok(Json(answer(&st, &id)?))
}

pub(super) async fn remove(State(st): State<St>, Path(id): Path<String>) -> Result<StatusCode, Fail> {
    whole(&st.clone(), async move {
        let take = move |data: &mut Data| {
            let at = place(data, &id)?;
            // Asked here: a model that names it may have just been written.
            let used = used_in(&data.model, &id);
            if used != UsedIn::default() {
                let message = "rules or groups use the proxy";
                let fail = Fail::module(409, "shoes.proxy_in_use", message);
                return Err(fail.with_details(json!(used)));
            }
            data.proxies.remove(at);
            Ok(())
        };
        save(&st, manager::PROXIES, take).await?;
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}
