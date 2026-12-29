//! Delay tests, and the member the user chooses in a selector (B24, B34).

use awgm_proto::tunnel::TunnelId;

use super::*;
use crate::data::IfaceId;

/// The time one delay test may take, as the group checks of shoes have it.
pub(super) const DELAY_TIMEOUT: Duration = Duration::from_secs(5);

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DelayIn {
    tunnel: Option<TunnelId>,
    iface: Option<IfaceId>,
    group: Option<String>,
    proxy: Option<String>,
    node: Option<String>,
    url: Option<String>,
}

/// The device a request names, by one of its two kinds.
fn exit(tunnel: Option<TunnelId>, iface: Option<IfaceId>) -> Result<Option<Exit>, Fail> {
    match (tunnel, iface) {
        (Some(_), Some(_)) => Err(Fail::common(Code::InvalidBody, "give one of tunnel and iface")),
        (tunnel, iface) => Ok(tunnel.map(Exit::Tunnel).or(iface.map(Exit::Iface))),
    }
}

pub(super) fn outcome(result: Delay) -> serde_json::Value {
    match result {
        Delay::Millis(ms) => json!({ "outcome": "ok", "delayMs": ms }),
        Delay::TimedOut => json!({ "outcome": "timeout" }),
        Delay::Failed => json!({ "outcome": "failed" }),
    }
}

pub(super) async fn delay(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<Json<serde_json::Value>, Fail> {
    let DelayIn { tunnel, iface, group, proxy, node, url } = body::json(raw)?;
    let url = url.unwrap_or_else(|| GROUP_CHECK_URL.to_owned());
    let model = st.store.get().model.clone();
    let unknown = || Fail::common(Code::NotFound, "the model has no such tunnel or group");
    match (exit(tunnel, iface)?, group, proxy, node) {
        (None, None, Some(id), node) => proxy_nodes::delay(st, id, node, url).await,
        (Some(id), None, None, None) => {
            if !model.exits().contains(&id) {
                return Err(unknown());
            }
            let client = client(&st)?;
            let result = blocking(move || client.delay(&id.to_string(), &url, DELAY_TIMEOUT))
                .await?
                .map_err(engine_error)?;
            Ok(Json(outcome(result)))
        }
        (None, Some(tag), None, None) => {
            if !model.groups.iter().any(|g| g.tag == tag) {
                return Err(unknown());
            }
            let client = client(&st)?;
            let result = blocking(move || client.group_delay(&tag, &url, DELAY_TIMEOUT))
                .await?
                .map_err(engine_error)?;
            let members: BTreeMap<&str, u16> = result
                .iter()
                .map(|(name, ms)| (id_of(name), *ms))
                .collect();
            Ok(Json(json!({ "members": members })))
        }
        _ => Err(Fail::common(
            Code::InvalidBody,
            "give one of tunnel, iface, group or proxy",
        )),
    }
}

/// A member of a group, `{group, tunnel}`, `{group, iface}` or `{group, proxy}`,
/// or a node of a proxy, `{proxy, node}`.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SelectIn {
    group: Option<String>,
    tunnel: Option<TunnelId>,
    iface: Option<IfaceId>,
    proxy: Option<String>,
    node: Option<String>,
}

pub(super) async fn select(
    State(st): State<St>,
    raw: Result<Bytes, BytesRejection>,
) -> Result<StatusCode, Fail> {
    let SelectIn { group, tunnel, iface, proxy, node } = body::json(raw)?;
    match (group, exit(tunnel, iface)?, proxy, node) {
        (Some(group), Some(exit), None, None) => {
            whole(&st.clone(), choose(st, group, exit.into())).await
        }
        (Some(group), None, Some(id), None) => {
            whole(&st.clone(), choose(st, group, Member::Proxy(id))).await
        }
        (None, None, Some(id), Some(key)) => {
            whole(&st.clone(), proxy_nodes::choose(st, id, key)).await
        }
        _ => Err(Fail::common(
            Code::InvalidBody,
            "give group with tunnel, iface or proxy, or proxy with node",
        )),
    }
}

pub(super) fn not_selectable(message: &str) -> Fail {
    Fail::module(400, "shoes.not_selectable", message)
}

async fn choose(st: St, group: String, chosen: Member) -> Result<StatusCode, Fail> {
    let _turn = st.selecting.lock().await;
    let data = st.store.get();
    let Some(found) = data.model.groups.iter().find(|g| g.tag == group) else {
        return Err(Fail::common(Code::NotFound, "there is no such group"));
    };
    if found.kind != GroupKindModel::Selector {
        return Err(not_selectable("the group chooses its member itself"));
    }
    if !found.members.contains(&chosen) {
        return Err(Fail::common(Code::NotFound, "the group has no such member"));
    }
    let choices = data.model.choices(&data.choices);
    let before = choices.get(&group).expect("the group has a member");
    let taken = Taken {
        client: client(&st)?,
        put: Some([chosen.engine_name(), before.engine_name()]),
        shown: [chosen.to_string(), before.to_string()],
        group: group.clone(),
    };
    let write = move |data: &mut Data| {
        data.choices.insert(group, chosen);
        Ok(())
    };
    keep(&st, taken, manager::STATE, write).await
}

/// A choice on its way into shoes and the data file.
pub(super) struct Taken {
    pub(super) client: Arc<Client>,
    /// The name of the group in shoes.
    pub(super) group: String,
    /// The member shoes is given and the one it goes back to; `None` when
    /// shoes does not have the chosen one now.
    pub(super) put: Option<[String; 2]>,
    /// The same two, as a message names them.
    pub(super) shown: [String; 2],
}

/// Gives shoes the choice and writes it with `write`; `resource` is published.
/// One that is not written is taken back from shoes. The caller has the lock of
/// the choices.
pub(super) async fn keep(
    st: &St,
    taken: Taken,
    resource: &str,
    write: impl FnOnce(&mut Data) -> Result<(), Fail> + Send + 'static,
) -> Result<StatusCode, Fail> {
    let Taken { client, group, put, shown: [chosen, before] } = taken;
    let give = async |member: &str| {
        let (client, group, member) = (Arc::clone(&client), group.clone(), member.to_owned());
        blocking(move || client.select(&group, &member)).await
    };
    if let Some([member, _]) = &put {
        give(member).await?.map_err(engine_error)?;
    }
    // What shoes keeps of it is gone with the next start of the module.
    let error = match st.store.update(write).await {
        Ok(_) => {
            manager::publish_change(&st.core, resource).await;
            return Ok(StatusCode::NO_CONTENT);
        }
        Err(UpdateError::Rejected(e)) => return Err(e),
        Err(UpdateError::Io(e)) => e,
        // The module stops, and shoes with it.
        Err(UpdateError::Closed) => return Err(manager::gone()),
    };
    // The state gives the choice of the file, so shoes goes back to it.
    if let Some([_, back]) = &put
        && let Err(e) = give(back).await?
    {
        let message = format!(
            "the choice was not written: {error}. shoes did not go back to {before}: {e}. \
             {chosen} is in use until routing is disabled and enabled again, or the module is \
             restarted"
        );
        log::warn(&message);
        return Err(Fail::module(500, "shoes.choice_not_kept", message));
    }
    let message = format!("the choice was not written, {before} stays in use: {error}");
    Err(Fail::common(Code::Internal, message))
}
