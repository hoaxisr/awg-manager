//! Time servers of the router by address (B68). Its own are names: when the DNS
//! of the router is shoes, they are looked up through upstreams that need the
//! right time (B67), and after a reboot the clock is at 1970.

use std::time::{Duration, Instant, SystemTime};

use awgm_proto::core::{Core, CoreError};
use awgm_proto::error::{Code, ErrorBody};
use awgm_store::StoreHandle;
use serde::Deserialize;
use serde_json::{Value, json};

use crate::data::Data;
use crate::tun;

/// VNIIFTRI and MSK-IX.
pub const ADDRESSES: [&str; 2] = ["89.109.251.21", "194.190.168.1"];
/// Servers the router uses while its configuration has none.
pub const NAMES: [&str; 2] = ["1.ntp.keenetic.ru", "2.ntp.keenetic.ru"];

/// What an NTP update moves a clock that is right by is seconds. A certificate
/// can be refused by one that is off by less than this, but hardly is.
const SET_BY: Duration = Duration::from_secs(3600);

/// Whether the clock was set between two looks at it and at the time that passed.
pub fn clock_was_set(then: (SystemTime, Instant), now: (SystemTime, Instant)) -> bool {
    let expected = then.0 + (now.1 - then.1);
    let by = now.0.duration_since(expected);
    by.unwrap_or_else(|e| e.duration()) > SET_BY
}

/// Adds what the router lacks of the two addresses. Any server of the
/// configuration replaces the router's own ones, so without one of the user's
/// their names are added too. It is done when the router has them all, whatever it
/// answered. On an error it is still to be done, and [`unanswered`] tells when.
pub async fn add(core: &Core, store: &StoreHandle<Data>) -> Result<(), CoreError> {
    let mut ours = store.get().owned.ntp.clone();
    let there = match servers(core).await {
        Ok(there) => there,
        Err(e) => {
            record(store, ours, true).await?;
            return Err(e);
        }
    };
    ours.retain(|s| there.contains(s));
    let users = there.iter().any(|s| !ours.contains(s));
    let names: &[&str] = if users { &[] } else { &NAMES };
    let all = ADDRESSES.iter().chain(names).map(|s| (*s).to_owned());
    let new: Vec<String> = all.filter(|s| !there.contains(s)).collect();
    // Recorded before it is asked for, as the routes are.
    ours.extend(new.iter().cloned());
    record(store, ours.clone(), !new.is_empty()).await?;
    let mut written = write(core, &new, false).await;
    if let Err(e) = &written {
        // One that somebody added in between is refused by name: it is not ours.
        for index in tun::refused(e).unwrap_or_default() {
            ours.retain(|s| Some(s) != new.get(index));
        }
        let there = keep_there(core, &mut ours).await;
        if there.is_some_and(|there| new.iter().all(|s| there.contains(s))) {
            written = Ok(());
        }
    }
    record(store, ours, written.is_err()).await?;
    written
}

/// Whether an adding failed for want of an answer. What the router refused it would
/// refuse again: each event would cost it a command and a save of its settings, and
/// the data file two writes.
pub fn unanswered(error: &CoreError) -> bool {
    match error {
        CoreError::Transport(_) => true,
        CoreError::Api { body, .. } => {
            [Code::NdmsTimeout, Code::Unavailable].map(Code::as_str).contains(&body.code.as_str())
        }
    }
}

/// Removes the recorded servers that the router has; one that the user removed
/// is not recorded any more.
pub async fn remove(core: &Core, store: &StoreHandle<Data>) -> Result<(), CoreError> {
    let mut ours = store.get().owned.ntp.clone();
    let mut written = Ok(());
    if !ours.is_empty() {
        let there = servers(core).await?;
        ours.retain(|s| there.contains(s));
        written = write(core, &ours, true).await;
        if written.is_ok() {
            ours.clear();
        } else {
            keep_there(core, &mut ours).await;
        }
    }
    record(store, ours, false).await?;
    written
}

/// After a write that failed only the router knows what became of it: no answer
/// says nothing, and a refusal of the whole request names its first command.
/// Returns what the router has, when it says so.
async fn keep_there(core: &Core, ours: &mut Vec<String>) -> Option<Vec<String>> {
    let there = servers(core).await.ok()?;
    ours.retain(|s| there.contains(s));
    Some(there)
}

/// The servers of the router's configuration. With none it has no `server`, be it
/// empty or with other settings of the time. A form that is not known is an error:
/// servers of the user's could be among what was not read. So is `status`, by which
/// RCI tells of an error.
async fn servers(core: &Core) -> Result<Vec<String>, CoreError> {
    // As the core says it of an answer that it cannot read.
    let unknown = |form| CoreError::Api {
        status: Code::Internal.status(),
        body: ErrorBody::new(
            Code::Internal,
            format!("time servers of an unknown form, {form}"),
        ),
    };
    let answer = core.ndms_rci("ntp").await?;
    let settings = answer.as_object().filter(|s| !s.contains_key("status"));
    let Some(settings) = settings else {
        return Err(unknown(form(&answer)));
    };
    let Some(list) = settings.get("server") else {
        return Ok(Vec::new());
    };
    Vec::deserialize(list).map_err(|_| unknown(format!("server: {}", form(list))))
}

/// The form of a value without what is in it: the journal goes into reports.
fn form(value: &Value) -> String {
    match value {
        Value::Null => "null".to_owned(),
        Value::Bool(_) => "a boolean".to_owned(),
        Value::Number(_) => "a number".to_owned(),
        Value::String(_) => "a string".to_owned(),
        Value::Array(list) => match list.iter().find(|v| !v.is_string()) {
            Some(odd) => format!("a list with {}", form(odd)),
            None => "a list".to_owned(),
        },
        Value::Object(object) => {
            let names: Vec<&str> = object.keys().take(5).map(String::as_str).collect();
            format!("an object with {}", names.join(", "))
        }
    }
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

/// The store writes nothing when it is the same.
async fn record(
    store: &StoreHandle<Data>,
    ntp: Vec<String>,
    unfinished: bool,
) -> Result<(), CoreError> {
    let update = store.update(move |data| {
        data.owned.ntp = ntp;
        data.owned.ntp_unfinished = unfinished;
        Ok::<(), std::convert::Infallible>(())
    });
    update
        .await
        .map(drop)
        .map_err(|e| CoreError::Transport(format!("the data file was not written: {e:?}")))
}
