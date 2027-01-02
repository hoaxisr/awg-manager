//! Строки `/proc/net/nf_conntrack` Keenetic: поток, разбор строки без выделений, потолок числа записей.

use std::io::{self, BufRead};
use std::net::{IpAddr, Ipv4Addr};

/// Записей в снимке: около 2,6 МБ памяти. Дальше таблица не читается.
pub const MAX: usize = 32_768;

/// Состояния TCP, как их пишет ядро Linux (`tcp_conntrack_names`); запись снимка хранит номер.
pub const STATES: [&str; 9] =
    ["ESTABLISHED", "SYN_SENT", "SYN_SENT2", "SYN_RECV", "FIN_WAIT", "CLOSE_WAIT", "LAST_ACK", "TIME_WAIT", "CLOSE"];

pub type Mac = [u8; 6];

/// Запись conntrack. Исходящее — то, что шлёт открывший соединение.
#[derive(Debug, PartialEq)]
pub struct Line {
    /// Номер протокола IP.
    pub proto: u8,
    /// Номер в [`STATES`].
    pub state: Option<u8>,
    /// Секунд до снятия записи.
    pub ttl: Option<u32>,
    pub src: IpAddr,
    pub dst: IpAddr,
    pub sport: u16,
    pub dport: u16,
    /// Кому идёт ответ: при SNAT это адрес роутера на выходе.
    pub reply_dst: Option<IpAddr>,
    /// Порт там же; у ICMP его нет.
    pub reply_dport: Option<u16>,
    pub bytes_out: u64,
    pub bytes_in: u64,
    pub packets: u64,
    pub mark: u32,
    /// Номер выходного интерфейса; 0 — прошивка его не назвала.
    pub ifw: u32,
    pub mac: Option<Mac>,
}

/// Отдаёт записи в `keep`; `true` — записей больше [`MAX`], остальные не читались.
pub fn read(mut from: impl BufRead, mut keep: impl FnMut(Line)) -> io::Result<bool> {
    let (mut text, mut kept) = (Vec::with_capacity(512), 0);
    loop {
        text.clear();
        if from.read_until(b'\n', &mut text)? == 0 {
            return Ok(false);
        }
        let Some(line) = std::str::from_utf8(&text).ok().and_then(line) else { continue };
        if kept == MAX {
            return Ok(true);
        }
        keep(line);
        kept += 1;
    }
}

/// `None` — не запись соединения или пара loopback: разговор программ роутера между собой.
pub fn line(text: &str) -> Option<Line> {
    let mut words = text.split_ascii_whitespace();
    if !matches!(words.next(), Some("ipv4" | "ipv6")) {
        return None;
    }
    // Номер L3 и имя протокола; протокол берётся числом, следующим за ними.
    let proto = words.nth(2)?.parse().ok()?;
    let (mut src, mut dst) = (None, None);
    let mut out = Line {
        proto,
        state: None,
        ttl: None,
        src: Ipv4Addr::UNSPECIFIED.into(),
        dst: Ipv4Addr::UNSPECIFIED.into(),
        sport: 0,
        dport: 0,
        reply_dst: None,
        reply_dport: None,
        bytes_out: 0,
        bytes_in: 0,
        packets: 0,
        mark: 0,
        ifw: 0,
        mac: None,
    };
    // Поля идут парами — запрос, потом ответ; у ответа берётся только то, что названо.
    let (mut sport, mut dport, mut bytes_out) = (None, None, None);
    for word in words {
        let Some((key, value)) = word.split_once('=') else {
            if out.ttl.is_none() {
                out.ttl = word.parse().ok();
            }
            if out.state.is_none() {
                out.state = STATES.iter().position(|s| *s == word).map(|i| i as u8);
            }
            continue;
        };
        match key {
            "src" if src.is_none() => src = Some(value.parse().ok()?),
            "dst" if dst.is_none() => dst = Some(value.parse().ok()?),
            "dst" if out.reply_dst.is_none() => out.reply_dst = value.parse().ok(),
            "sport" if sport.is_none() => sport = Some(value.parse().ok()?),
            "dport" if dport.is_none() => dport = Some(value.parse().ok()?),
            "dport" if out.reply_dport.is_none() => out.reply_dport = value.parse().ok(),
            "packets" => out.packets = out.packets.saturating_add(value.parse().unwrap_or(0)),
            "bytes" if bytes_out.is_none() => bytes_out = Some(value.parse().unwrap_or(0)),
            "bytes" => out.bytes_in = value.parse().unwrap_or(0),
            "mark" => out.mark = value.parse().unwrap_or(0),
            "ifw" => out.ifw = value.parse().unwrap_or(0),
            "mac" => out.mac = mac(value),
            _ => {}
        }
    }
    (out.src, out.dst) = (src?, dst?);
    // У ICMP портов нет.
    (out.sport, out.dport) = (sport.unwrap_or(0), dport.unwrap_or(0));
    out.bytes_out = bytes_out.unwrap_or(0);
    (!(out.src.is_loopback() && out.dst.is_loopback())).then_some(out)
}

/// `b0:4a:b4:74:80:f8`, в любом регистре.
pub fn mac(text: &str) -> Option<Mac> {
    let mut parts = text.split(':');
    let mut out = [0; 6];
    for b in &mut out {
        *b = parts.next().filter(|p| p.len() == 2).and_then(|p| u8::from_str_radix(p, 16).ok())?;
    }
    parts.next().is_none().then_some(out)
}

#[cfg(test)]
mod tests;
