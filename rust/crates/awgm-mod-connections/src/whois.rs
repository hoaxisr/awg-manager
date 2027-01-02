//! «Кто это»: обратное имя адреса и чья это сеть — по нажатию, через DNS роутера. Сеть называет Team Cymru: его
//! записи TXT говорят номер AS, подсеть и страну, по номеру — название. Не запоминается ничего.

use std::net::{IpAddr, SocketAddr};
use std::sync::Arc;
use std::time::Duration;

use awgm_net::{NetError, ptr, reversed, txt};
use awgm_proto::error::Code;
use awgm_proto::fail::Fail;
use awgm_proto::net::{Net, is_global, unwrap_v4};
use axum::extract::{RawQuery, State};
use axum::response::Json;
use serde::Serialize;
use tokio::time::Instant;

use crate::keeper::Keeper;
use crate::query::{bad, pairs};

/// Срок на всё вместе: человек ждёт.
const BOUND: Duration = Duration::from_secs(5);

/// Длиннее названий не бывает, а ответ — чужой.
const NAME_MAX: usize = 200;

#[derive(Debug, Default, PartialEq, Serialize)]
pub struct Found {
    /// Обратная запись.
    #[serde(skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Название сети и её номер.
    #[serde(skip_serializing_if = "Option::is_none")]
    owner: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    country: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    net: Option<String>,
}

pub async fn whois(State(keeper): State<Arc<Keeper>>, RawQuery(raw): RawQuery) -> Result<Json<Found>, Fail> {
    let mut ip = None;
    for pair in pairs(raw.as_deref().unwrap_or_default()) {
        match pair? {
            ("ip", value) => ip = value.parse::<IpAddr>().ok(),
            (unknown, _) => return Err(bad(unknown)),
        }
    }
    let ip = ip.ok_or_else(|| bad("ip"))?;
    if !is_global(ip) {
        return Err(Fail::common(Code::InvalidBody, "это не адрес в интернете: о частных и служебных адресах спрашивать некого"));
    }
    ask(unwrap_v4(ip), keeper.system.dns, Instant::now() + BOUND).await.map(Json)
}

/// Что нашлось. Отказ — только когда не нашлось ничего и хоть один из двух вопросов остался без ответа.
async fn ask(ip: IpAddr, dns: SocketAddr, deadline: Instant) -> Result<Found, Fail> {
    let (names, network) = tokio::join!(ptr(ip, dns, deadline), network(ip, dns, deadline));
    let (silent, mut found) = match network {
        Ok(found) => (names.as_ref().err(), found),
        Err(ref e) => (Some(e), Found::default()),
    };
    found.name = names.as_deref().ok().and_then(|n| n.first().cloned());
    match silent {
        Some(e) if found == Found::default() => Err(Fail::module(502, "connections.whois_unavailable", format!("узнать не удалось: {e}"))),
        _ => Ok(found),
    }
}

/// Сеть адреса; её нет ни у кого — пусто. Название не пришло — остаётся номер.
async fn network(ip: IpAddr, dns: SocketAddr, deadline: Instant) -> Result<Found, NetError> {
    let zone = if ip.is_ipv4() { "origin" } else { "origin6" };
    let texts = txt(&format!("{}.{zone}.asn.cymru.com", reversed(ip)), dns, deadline).await?;
    // Записей бывает несколько — по одной на объявленную подсеть, порядок у них случайный: берётся самая узкая.
    let Some(origin) = texts.iter().filter_map(|t| Origin::parse(t)).max_by_key(|o| o.net.map(|n| n.prefix)) else {
        return Ok(Found::default());
    };
    let about = txt(&format!("AS{}.asn.cymru.com", origin.asn), dns, deadline).await.unwrap_or_default();
    let about = about.first().map(String::as_str).unwrap_or_default();
    Ok(Found {
        name: None,
        owner: Some(owner(origin.asn, about)),
        country: origin.country.or_else(|| country(field(about, 1))),
        net: origin.net.map(|n| n.to_string()),
    })
}

/// `64500 64501 | 192.0.2.0/24 | NL | ripencc | 2010-01-01`: номеров бывает несколько, берётся первый.
struct Origin {
    asn: u32,
    net: Option<Net>,
    country: Option<String>,
}

impl Origin {
    fn parse(text: &str) -> Option<Origin> {
        let asn = field(text, 0).split_ascii_whitespace().next()?.parse().ok().filter(|n| *n != 0)?;
        Some(Origin { asn, net: Net::parse(field(text, 1)), country: country(field(text, 2)) })
    }
}

fn field(text: &str, n: usize) -> &str {
    text.split('|').nth(n).unwrap_or_default().trim()
}

fn country(code: &str) -> Option<String> {
    (code.len() == 2 && code.bytes().all(|b| b.is_ascii_alphabetic())).then(|| code.to_ascii_uppercase())
}

/// `64500 | NL | ripencc | 2010-01-01 | EXAMPLE-NET - Example Hosting B.V., NL` → `EXAMPLE-NET, Example Hosting B.V. (AS64500)`.
fn owner(asn: u32, about: &str) -> String {
    let name = field(about, 4);
    // Страна в конце — та же, что в своём поле.
    let name = name.rsplit_once(',').filter(|(_, tail)| country(tail.trim()).is_some()).map_or(name, |(name, _)| name);
    let name: String = name.replacen(" - ", ", ", 1).chars().filter(|c| !c.is_control()).take(NAME_MAX).collect();
    if name.trim().is_empty() { format!("AS{asn}") } else { format!("{} (AS{asn})", name.trim()) }
}

#[cfg(test)]
mod tests;
