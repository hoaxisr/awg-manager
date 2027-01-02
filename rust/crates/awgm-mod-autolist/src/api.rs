//! API модуля за прокси ядра (B20–B22) и список для Shoes.

use std::collections::HashMap;
use std::net::IpAddr;

use awgm_proto::card::{Text, cut};
use awgm_proto::clock::unix_now;
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::hotspot::{self, HOTSPOT, Mac, mac_text};
use awgm_proto::routes::{refusals, same_version};
use awgm_proto::whole::whole;
use awgm_proto::{DIAGNOSTICS_PATH, SHARED_PATH, body, log};
use awgm_store::UpdateError;
use axum::Router;
use axum::body::Bytes;
use axum::extract::State;
use axum::extract::rejection::BytesRejection;
use axum::http::StatusCode;
use axum::response::Json;
use axum::routing::{get, post, put};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};

use crate::capture::Cause;
use crate::card;
use crate::data::{Added, Data, Full, HOURLY, Hidden, Mode};
use crate::desk::{Problem, View};
use crate::domain::Domain;
use crate::life::{SITES, St};
use crate::shoes::Shoes;

/// Ключи инвалидации; они же — в `resources` манифеста (держит тест манифеста).
pub const STATE: &str = "autolist.state";
pub const LISTS: &str = "autolist.lists";

pub const STATE_PATH: &str = "/api/m/autolist/state";

pub fn router(st: St) -> Router {
    let app = Router::new()
        .route(STATE_PATH, get(state))
        .route("/api/m/autolist/lists", get(lists))
        .route("/api/m/autolist/settings", put(settings))
        .route("/api/m/autolist/add", post(add))
        .route("/api/m/autolist/remove", post(remove))
        .route("/api/m/autolist/hide", post(hide))
        .route("/api/m/autolist/unhide", post(unhide))
        .route("/api/m/autolist/card", get(card::get))
        .route(DIAGNOSTICS_PATH, get(diagnostics))
        .route(&format!("{SHARED_PATH}/{SITES}"), get(sites));
    same_version(refusals(app)).with_state(st)
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct StateOut {
    enabled: bool,
    mode: Mode,
    shoes: &'static str,
    /// Выход правила «Автосписок».
    #[serde(skip_serializing_if = "Option::is_none")]
    exit: Option<Text>,
    watching: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    problem: Option<Problem>,
    added_last_hour: usize,
    limit: usize,
    added: usize,
    hidden: usize,
    found: Vec<FoundOut>,
    own_dns: Vec<OwnDnsOut>,
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
struct FoundOut {
    domain: Domain,
    cause: Cause,
    devices: Vec<Device>,
    first: u64,
    last: u64,
    times: u32,
    address: IpAddr,
    exit_ms: u64,
}

#[derive(Serialize)]
struct OwnDnsOut {
    device: Device,
    domain: Domain,
    at: u64,
}

#[derive(Serialize)]
struct Device {
    mac: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
}

pub fn shoes_word(shoes: &Shoes) -> &'static str {
    match shoes {
        Shoes::Absent => "absent",
        Shoes::Waiting => "waiting",
        Shoes::NoDns => "noDns",
        Shoes::NoRule => "noRule",
        Shoes::Ready(_) => "ready",
    }
}

/// B20: найденное — последним вперёд.
async fn state(State(st): State<St>) -> Json<StateOut> {
    let (data, View { shoes, found, own_dns, watching, .. }) = (st.store.get(), st.desk.view());
    let names = if found.is_empty() && own_dns.is_empty() { HashMap::new() } else { names(&st).await };
    let device = |mac: Mac| Device { mac: mac_text(mac), name: names.get(&mac).cloned() };
    let mut found: Vec<FoundOut> = found
        .into_iter()
        .map(|(domain, f)| FoundOut {
            domain,
            cause: f.cause,
            devices: f.devices.into_iter().map(device).collect(),
            first: f.first,
            last: f.last,
            times: f.times,
            address: f.address,
            exit_ms: f.exit_ms,
        })
        .collect();
    found.sort_by_key(|f| std::cmp::Reverse(f.last));
    let mut own_dns: Vec<OwnDnsOut> = own_dns.into_iter().map(|(mac, o)| OwnDnsOut { device: device(mac), domain: o.domain, at: o.at }).collect();
    own_dns.sort_by_key(|o| std::cmp::Reverse(o.at));
    Json(StateOut {
        enabled: data.enabled,
        mode: data.mode,
        shoes: shoes_word(&shoes),
        exit: if let Shoes::Ready(exit) = shoes { Some(exit.title) } else { None },
        watching: watching == Ok(true),
        problem: watching.err(),
        added_last_hour: data.auto_last_hour(unix_now()),
        limit: HOURLY,
        added: data.added.len(),
        hidden: data.hidden.len(),
        found,
        own_dns,
    })
}

/// Имён нет — страница покажет MAC.
async fn names(st: &St) -> HashMap<Mac, String> {
    let read = st.core.ndms_rci(HOTSPOT).await.map_err(|e| e.to_string());
    read.and_then(|v| hotspot::names(v).map_err(|e| e.to_string())).unwrap_or_else(|e| {
        log::warn(format_args!("имена устройств не прочитаны: {e}"));
        HashMap::new()
    })
}

#[derive(Serialize)]
struct ListsOut {
    added: Vec<Added>,
    hidden: Vec<Hidden>,
}

/// Новые вперёд: в файле они в конце.
async fn lists(State(st): State<St>) -> Json<ListsOut> {
    let data = st.store.get();
    Json(ListsOut { added: data.added.iter().rev().cloned().collect(), hidden: data.hidden.iter().rev().cloned().collect() })
}

/// B12: ничего, кроме доменов, сосед не получает.
async fn sites(State(st): State<St>) -> Json<Value> {
    let data = st.store.get();
    Json(json!({ "domains": data.added.iter().map(|a| &a.domain).collect::<Vec<_>>() }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct SettingsIn {
    enabled: Option<bool>,
    mode: Option<Mode>,
}

type Answer = Result<StatusCode, Fail>;
type Raw = Result<Bytes, BytesRejection>;

async fn settings(State(st): State<St>, b: Raw) -> Answer {
    let SettingsIn { enabled, mode } = body::json(b)?;
    whole(async move {
        let set = move |d: &mut Data| {
            d.enabled = enabled.unwrap_or(d.enabled);
            d.mode = mode.unwrap_or(d.mode);
            Ok(())
        };
        st.store.update(set).await.map_err(refused)?;
        st.settings_changed();
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct DomainsIn {
    domains: Vec<String>,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields, rename_all = "camelCase")]
struct HideIn {
    domains: Vec<String>,
    /// Вписан в «Не предлагать», а не скрыт из найденных.
    #[serde(default)]
    by_hand: bool,
}

async fn add(State(st): State<St>, b: Raw) -> Answer {
    let DomainsIn { domains } = body::json(b)?;
    change(st, domains, |d, domains, now| d.add(domains, now)).await
}

async fn remove(State(st): State<St>, b: Raw) -> Answer {
    let DomainsIn { domains } = body::json(b)?;
    change(st, domains, |d, domains, now| d.remove(domains, now)).await
}

async fn hide(State(st): State<St>, b: Raw) -> Answer {
    let HideIn { domains, by_hand } = body::json(b)?;
    change(st, domains, move |d, domains, now| d.hide(domains, by_hand, now)).await
}

async fn unhide(State(st): State<St>, b: Raw) -> Answer {
    let DomainsIn { domains } = body::json(b)?;
    change(st, domains, |d, domains, _| {
        d.unhide(domains);
        Ok(())
    })
    .await
}

/// B21: список целиком или ничего; запись переживает ушедшего со страницы.
async fn change(st: St, domains: Vec<String>, f: impl FnOnce(&mut Data, &[Domain], u64) -> Result<(), Full> + Send + 'static) -> Answer {
    let domains = domains.iter().map(|d| Domain::parse(d).ok_or_else(|| bad_domain(d))).collect::<Result<Vec<_>, _>>()?;
    whole(async move {
        st.store.update(move |d| f(d, &domains, unix_now())).await.map_err(refused)?;
        st.desk.lists_changed(&st.store.get());
        Ok(StatusCode::NO_CONTENT)
    })
    .await
}

fn bad_domain(text: &str) -> Fail {
    let hint = if text.is_ascii() { "" } else { "; кириллический домен пишется как xn--…" };
    let message = format!("нужен домен из интернета, например forum.example.com{hint}");
    Fail::module(400, "autolist.bad_domain", message).with_details(json!({ "domain": cut(text, 128) }))
}

fn refused(e: UpdateError<Full>) -> Fail {
    match e {
        UpdateError::Rejected(Full(limit)) => {
            Fail::module(409, "autolist.full", format!("список полон: {limit} доменов")).with_details(json!({ "limit": limit }))
        }
        UpdateError::Io(e) => Fail::common(Code::Internal, e.to_string()),
        UpdateError::Closed => Fail::common(Code::Unavailable, "хранилище закрыто"),
    }
}

/// B22: сколько, но не кто и не куда.
async fn diagnostics(State(st): State<St>) -> Json<Value> {
    let (data, v) = (st.store.get(), st.desk.view());
    Json(json!({
        "enabled": data.enabled,
        "mode": data.mode,
        "shoes": shoes_word(&v.shoes),
        "watching": v.watching == Ok(true),
        "problem": v.watching.err(),
        "added": data.added.len(),
        "addedLastHour": data.auto_last_hour(unix_now()),
        "hidden": data.hidden.len(),
        "found": v.found.len(),
        "ownDns": v.own_dns.len(),
        "checking": v.pending,
        "dropped": v.dropped,
        "capture": v.counts,
    }))
}
