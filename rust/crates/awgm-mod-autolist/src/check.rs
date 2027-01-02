//! Проверка сайта с роутера (B10, B11): напрямую и через выход правила «Автосписок».

use std::collections::HashSet;
use std::net::IpAddr;
use std::time::{Duration, Instant};

use awgm_net::{is_outside, resolve_v4_via_dns};
use awgm_proto::fetch::client::{FetchClient, FetchError, FetchRequest, Reach};
use awgm_proto::fetch::{CERT_NOT_YET_VALID, TOO_LARGE, url_ok};
use awgm_proto::hotspot::{self, Mac};
use awgm_proto::log;
use awgm_proto::net::NO_ROUTE;
use awgm_proto::policies::Policies;

use crate::capture::Suspect;
use crate::shoes::Exit;

/// Сайт, по которому видно, есть ли интернет.
const KNOWN: &str = "https://ya.ru/robots.txt";
/// Срок одного запроса.
const LIMIT_SEC: u64 = 5;
/// Столько страницы хватает: блокировка по объёму срабатывает раньше.
const ENOUGH: u64 = 256 * 1024;
/// Запросов на одну страницу вместе с перенаправлениями.
const HOPS: usize = 4;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Verdict {
    /// Напрямую не открывается, через выход — да.
    Found { address: IpAddr, exit_ms: u64 },
    /// Открывается и напрямую.
    Opens,
    /// Не открывается и через выход.
    Dead,
    /// Домен уже идёт по правилам Shoes.
    Ruled,
    /// У устройства свой путь: оно в политике доступа.
    Policy,
    /// Ничего не доказано: нет интернета, не отвечает Shoes, адрес домашний.
    Unclear,
}

/// Кто ходит в интернет по политике доступа: их обрывы говорят о другом подключении.
#[derive(Default)]
pub struct Routed {
    devices: HashSet<Mac>,
    bridges: HashSet<String>,
}

impl From<Policies> for Routed {
    fn from(all: Policies) -> Routed {
        let mut out = Routed::default();
        for p in all.policies {
            out.devices.extend(p.devices.iter().filter_map(|m| hotspot::mac(m)));
            out.bridges.extend(p.segments);
        }
        out
    }
}

impl Routed {
    pub fn has(&self, s: &Suspect) -> bool {
        self.devices.contains(&s.device) || self.bridges.contains(&*s.bridge)
    }
}

/// `own` — адреса самого роутера.
pub async fn site(fetch: &FetchClient, exit: &Exit, s: &Suspect, own: &[IpAddr]) -> Verdict {
    let domain = s.domain.as_str();
    let deadline = Instant::now() + Duration::from_secs(LIMIT_SEC);
    let Ok(v4) = resolve_v4_via_dns(domain, 443, None, &[exit.dns], deadline.into()).await else { return Verdict::Unclear };
    if v4.iter().any(|a| exit.is_fake(a.ip())) {
        return Verdict::Ruled;
    }
    // Неисправный IPv6 дома — не закрытый сайт: пока у сайта есть IPv4, проверяется он.
    let address = match (s.address, v4.first()) {
        (IpAddr::V6(_), Some(v4)) => v4.ip(),
        (seen, _) => seen,
    };
    if !is_outside(address, own) {
        return Verdict::Unclear;
    }
    let direct = Reach { address: Some(address), socks_port: None };
    // Второй раз — после того, как интернет ответил: связь могла пропасть только на время первого.
    match page(fetch, domain, direct).await {
        Some(false) => {}
        answer => return settled(answer),
    }
    if matches!(opens(fetch, KNOWN, Reach::default()).await, None | Some(Answer::Shut)) {
        return Verdict::Unclear;
    }
    match page(fetch, domain, direct).await {
        Some(false) => {}
        answer => return settled(answer),
    }
    let started = Instant::now();
    match page(fetch, domain, Reach { address: None, socks_port: Some(exit.port) }).await {
        Some(true) => Verdict::Found { address, exit_ms: started.elapsed().as_millis() as u64 },
        Some(false) => Verdict::Dead,
        None => Verdict::Unclear,
    }
}

fn settled(opens: Option<bool>) -> Verdict {
    if opens.is_some() { Verdict::Opens } else { Verdict::Unclear }
}

enum Answer {
    Open,
    Shut,
    /// Открылся и отправил на другой адрес.
    Moved(String),
}

/// Открылся ли сайт; `None` — ничего не узнано. Блокировка по объёму видна только на самой странице, поэтому
/// перенаправления выполняются, но лишь внутри домена: чужой адрес мог бы оказаться и домашним.
async fn page(fetch: &FetchClient, domain: &str, reach: Reach) -> Option<bool> {
    let home = format!("https://{domain}");
    let mut url = format!("{home}/");
    for _ in 0..HOPS {
        url = match opens(fetch, &url, reach).await? {
            Answer::Open => return Some(true),
            Answer::Shut => return Some(false),
            Answer::Moved(to) if to.starts_with('/') && !to.starts_with("//") => format!("{home}{to}"),
            Answer::Moved(to) if to.strip_prefix(&home).is_some_and(|rest| rest.starts_with('/')) => to,
            Answer::Moved(_) => return Some(true),
        };
        if !url_ok(&url, false) {
            break;
        }
    }
    Some(true)
}

/// Ответ сервера любой: закрытый сайт не отвечает вовсе.
async fn opens(fetch: &FetchClient, url: &str, reach: Reach) -> Option<Answer> {
    let req = FetchRequest { method: "GET", url, headers: &[], body: "", route: None, timeout_sec: Some(LIMIT_SEC), max_bytes: Some(ENOUGH) };
    match fetch.request_to(req, reach).await {
        Ok((300..=399, mut headers, _)) => Some(headers.remove("location").map_or(Answer::Open, Answer::Moved)),
        Ok(_) | Err(FetchError::BadResponse(_)) => Some(Answer::Open),
        Err(FetchError::Network(e)) if e.contains(TOO_LARGE) => Some(Answer::Open),
        // Часы роутера отстают; дороги к адресу нет — дело не в сайте.
        Err(FetchError::Tls(e)) if e.contains(CERT_NOT_YET_VALID) => None,
        Err(FetchError::Network(e)) if e.contains(NO_ROUTE) => None,
        Err(FetchError::Network(_) | FetchError::Tls(_)) => Some(Answer::Shut),
        // Домена в этих словах нет: их пишет клиент о самом себе.
        Err(FetchError::Unavailable(e) | FetchError::Socks(e)) => {
            log::warn(format_args!("сайты не проверяются: {e}"));
            None
        }
        Err(FetchError::InvalidRequest(_) | FetchError::Cancelled) => None,
    }
}

#[cfg(test)]
mod tests;
