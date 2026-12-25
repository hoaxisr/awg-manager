//! Time servers of the router by address (B68). Its own are names: when the DNS
//! of the router is shoes, they are looked up through upstreams that need the
//! right time (B67), and after a reboot the clock is at 1970.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

use awgm_proto::core::{Core, CoreError};
use awgm_store::StoreHandle;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::data::Data;
use crate::tun;

/// VNIIFTRI and MSK-IX.
const ADDRESSES: [&str; 2] = ["89.109.251.21", "194.190.168.1"];
/// Servers the router uses while its configuration has none.
const NAMES: [&str; 2] = ["1.ntp.keenetic.ru", "2.ntp.keenetic.ru"];

/// 2026-01-01 UTC. No build of this module is older: an earlier time is that of a
/// router that has not asked a time server since it was started.
const OLDEST_BUILD: Duration = Duration::from_secs(1_767_225_600);

pub fn clock_is_set(now: SystemTime) -> bool {
    now >= UNIX_EPOCH + OLDEST_BUILD
}

/// Adds what the router lacks of the two addresses. Any server of the
/// configuration replaces the router's own ones, so without one of the user's
/// their names are added too.
pub async fn add(core: &Core, store: &StoreHandle<Data>) -> Result<(), CoreError> {
    let there = servers(core).await?;
    let mut ours = store.get().owned.ntp.clone();
    ours.retain(|s| there.contains(s));
    let users = there.iter().any(|s| !ours.contains(s));
    let names: &[&str] = if users { &[] } else { &NAMES };
    let all = ADDRESSES.iter().chain(names).map(|s| (*s).to_owned());
    let new: Vec<String> = all.filter(|s| !there.contains(s)).collect();
    // Recorded before it is asked for, as the routes are.
    ours.extend(new.iter().cloned());
    record(store, ours.clone()).await?;
    let written = write(core, &new, false).await;
    // One that somebody added in between is not ours. Without an answer any of
    // them may be there, and stays recorded.
    if let Err(e) = &written
        && let Some(refused) = tun::refused(e)
    {
        let refused: Vec<&String> = refused.iter().filter_map(|i| new.get(*i)).collect();
        ours.retain(|s| !refused.contains(&s));
        record(store, ours).await?;
    }
    written
}

/// Removes the recorded servers that the router has; one that the user removed
/// is not recorded any more. After a refusal all of them stay recorded: the
/// next removal reads which are there.
pub async fn remove(core: &Core, store: &StoreHandle<Data>) -> Result<(), CoreError> {
    let mut ours = store.get().owned.ntp.clone();
    if ours.is_empty() {
        return Ok(());
    }
    let there = servers(core).await?;
    ours.retain(|s| there.contains(s));
    let written = write(core, &ours, true).await;
    if written.is_ok() {
        ours.clear();
    }
    record(store, ours).await?;
    written
}

/// The servers of the router's configuration. A form that is not known is an
/// error: servers of the user's could be among what was not read.
async fn servers(core: &Core) -> Result<Vec<String>, CoreError> {
    let answer = core.ndms_rci("ntp").await?;
    // `{}` when there is none.
    let Some(list) = answer.get("server") else {
        return Ok(Vec::new());
    };
    Vec::deserialize(list)
        .map_err(|_| CoreError::Transport(format!("time servers of an unknown form: {answer}")))
}

async fn write(core: &Core, servers: &[String], no: bool) -> Result<(), CoreError> {
    if servers.is_empty() {
        return Ok(());
    }
    let cmds = servers.iter().map(|s| command(s, no)).collect();
    tun::write(core, cmds, &[]).await
}

/// `no` without `server`, or with the name under another key, removes ALL the
/// servers of the router, the user's too.
fn command(server: &str, no: bool) -> Value {
    let mut entry = json!({ "server": server });
    if no {
        entry["no"] = json!(true);
    }
    json!({ "ntp": { "server": [entry] } })
}

async fn record(store: &StoreHandle<Data>, ntp: Vec<String>) -> Result<(), CoreError> {
    if store.get().owned.ntp == ntp {
        return Ok(());
    }
    let update = store.update(move |data| {
        data.owned.ntp = ntp;
        Ok::<(), std::convert::Infallible>(())
    });
    update
        .await
        .map(drop)
        .map_err(|e| CoreError::Transport(format!("the data file was not written: {e:?}")))
}
