//! Язык `iperf3` (pingcheck B22): аргументы запуска, строки его вывода и причины отказа словами.

use std::net::Ipv6Addr;
use std::num::NonZeroU16;

use serde::{Deserialize, Serialize};

use super::record::is_server;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Download,
    Upload,
}

/// Имя или адрес сервера: параметром `iperf3` стать не может.
#[derive(Debug, Deserialize)]
#[serde(try_from = "String")]
struct Host(String);

impl TryFrom<String> for Host {
    type Error = &'static str;

    fn try_from(s: String) -> Result<Host, &'static str> {
        if is_server(&s) || s.parse::<Ipv6Addr>().is_ok() { Ok(Host(s)) } else { Err("host: нужен домен сервера или его адрес") }
    }
}

/// Что мерить — тело запроса.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Goal {
    host: Host,
    port: NonZeroU16,
    pub direction: Direction,
}

impl Goal {
    /// `dev` — устройство туннеля.
    pub(super) fn args(&self, dev: &str) -> Vec<String> {
        let port = self.port.to_string();
        let mut a = vec!["-c", &self.host.0, "-p", &port, "-t", "10", "--forceflush", "--bind-dev", dev];
        if self.direction == Direction::Download {
            a.push("-R");
        }
        a.into_iter().map(str::to_owned).collect()
    }
}

#[derive(Debug, PartialEq)]
pub(super) enum Line {
    Second { second: u32, mbps: f64 },
    /// Итог всего замера, посчитанный сервером или нами: кто из нас принимал.
    Total { receiver: bool, mbps: f64 },
}

/// `[  5]   0.00-1.00   sec   256 KBytes  2.10 Mbits/sec …`; у итога последнее слово — `sender` или `receiver`.
pub(super) fn parse(line: &str) -> Option<Line> {
    let words: Vec<&str> = line.strip_prefix('[')?.split_once(']')?.1.split_whitespace().collect();
    let [span, "sec", rest @ ..] = &words[..] else { return None };
    let (from, to) = span.split_once('-')?;
    let (from, to) = (from.parse::<f64>().ok()?, to.parse::<f64>().ok()?);
    let at = rest.iter().position(|w| w.ends_with("bits/sec"))?;
    let n = rest[..at].last()?.parse::<f64>().ok().filter(|n| n.is_finite())?;
    let mbps = match rest[at] {
        "bits/sec" => n / 1e6,
        "Kbits/sec" => n / 1e3,
        "Mbits/sec" => n,
        "Gbits/sec" => n * 1e3,
        _ => return None,
    };
    match rest.last() {
        Some(&"receiver") => Some(Line::Total { receiver: true, mbps }),
        Some(&"sender") => Some(Line::Total { receiver: false, mbps }),
        // Огрызок последней секунды и итог, обрезанный на полуслове, — не секунда.
        _ => (0.5..1.5).contains(&(to - from)).then_some(Line::Second { second: to.round() as u32, mbps }),
    }
}

/// Причина из строки `iperf3: error - …`.
pub(super) fn error(text: &str) -> Option<&str> {
    text.lines().find_map(|l| Some(l.split_once("error - ")?.1.trim()))
}

/// Сервер занят другим замером: замер стоит повторить на соседнем порте (R141).
pub(super) fn busy(error: &str) -> bool {
    error.contains(BUSY)
}

const BUSY: &str = "server is busy";

/// Причина словами; незнакомая — как есть, но коротко.
pub(super) fn words(error: &str) -> String {
    const LOST: &str = "Соединение с сервером потеряно во время замера";
    let known = [
        (BUSY, "Сервер занят другим замером. Попробуйте позже или выберите другой сервер"),
        ("unable to connect", "Не удалось подключиться к серверу"),
        ("control message", LOST),
        ("control socket", LOST),
        ("server has terminated", LOST),
    ];
    match known.iter().find(|(part, _)| error.contains(part)) {
        Some((_, said)) => (*said).to_owned(),
        None => error.chars().take(200).collect(),
    }
}

#[cfg(test)]
mod tests;
