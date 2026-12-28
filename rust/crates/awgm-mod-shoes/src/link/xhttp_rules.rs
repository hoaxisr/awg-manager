//! The rules shoes holds XHTTP's options to, beyond the form of each value.
//! Names are compared more strictly than there: a header, a cookie and a query
//! key may not share one, whatever their case, nor `-` stand for `_`.

use std::collections::HashSet;

use crate::config::Secret;

use super::check::{FRAMING, token};
use super::uri::parse_query;
use super::xhttp::Options;

/// Headers a request may have on its own.
const OWN: [&str; 4] = ["content-type", "content-length", "cookie", "access-control-request-method"];

pub(super) struct Request<'a> {
    pub options: &'a Options,
    pub headers: &'a [(String, Secret)],
    pub path: &'a str,
    pub padding_obfs: bool,
}

impl Request<'_> {
    fn get(&self, field: &str) -> Option<&str> {
        self.options.iter().find(|(name, _)| *name == field).map(|(_, value)| value.expose())
    }

    fn bounds(&self, field: &str) -> Option<(u32, u32)> {
        let range = self.get(field)?;
        let (from, to) = range.split_once('-').unwrap_or((range, range));
        Some((from.parse().ok()?, to.parse().ok()?))
    }

    pub(super) fn sound(&self) -> bool {
        self.bounds("x_padding_bytes").is_none_or(|(_, to)| to <= 65536)
            && self.bounds("sc_max_each_post_bytes").is_none_or(|(from, _)| from > 0)
            && self.session_table()
            && self.names()
    }

    /// Characters without repeats, and enough of them for 2^31 sessions.
    fn session_table(&self) -> bool {
        let Some(table) = self.get("session_id_table") else { return true };
        let size = match table {
            "ALPHABET" | "alphabet" => 26,
            "Alphabet" => 52,
            "BASE36" | "base36" => 36,
            "Base62" => 62,
            "HEX" | "hex" => 16,
            "number" => 10,
            own => {
                let mut seen = HashSet::new();
                let sound = |b: u8| b.is_ascii_alphanumeric() || b == b'-' || b == b'_';
                if !own.bytes().all(|b| sound(b) && seen.insert(b)) {
                    return false;
                }
                seen.len() as u32
            }
        };
        self.bounds("session_id_length")
            .is_some_and(|(from, to)| from > 0 && to <= 256 && size.saturating_pow(from) >= 1 << 31)
    }

    fn names(&self) -> bool {
        let data = self.get("uplink_data_key").unwrap_or("x-data");
        let numbered = format!("{}-", fold(data));
        let own = |name: &str| token(name) && !fold(name).starts_with(&numbered);

        let mut taken: HashSet<String> = FRAMING.iter().chain(&OWN).map(|n| fold(n)).collect();
        let query = self.path.split_once('?').map_or("", |(_, q)| q);
        taken.extend(parse_query(query).keys().map(|k| fold(k)));
        taken.extend(self.headers.iter().map(|(name, _)| fold(name)));
        let mut slots = Vec::new();
        for (placement, key, default) in [
            ("session_id_placement", "session_id_key", "x-session"),
            ("seq_placement", "seq_key", "x-seq"),
        ] {
            if self.get(placement).is_some() {
                slots.push(self.get(key).unwrap_or(default));
            }
        }
        if !token(data) || !slots.iter().all(|name| own(name) && taken.insert(fold(name))) {
            return false;
        }
        if self.padding_obfs {
            let free = |name: &str| own(name) && !taken.contains(&fold(name));
            let header = self.get("x_padding_header").unwrap_or("x-padding");
            let referer = header.eq_ignore_ascii_case("referer");
            if !free(self.get("x_padding_key").unwrap_or("x-padding")) || !(referer || free(header)) {
                return false;
            }
        }
        self.headers.iter().all(|(name, value)| match fold(name).as_str() {
            // Cookies of its own could stand for those the options name.
            "cookie" => {
                !self.padding_obfs
                    && self.options.iter().all(|(_, v)| v.expose() != "cookie")
                    && !fold(value.expose()).contains(&numbered)
            }
            "access-control-request-method" => self.get("uplink_http_method") != Some("OPTIONS"),
            name => !name.starts_with(&numbered),
        })
    }
}

fn fold(name: &str) -> String {
    name.to_ascii_lowercase().replace('_', "-")
}
