//! «Оставить» and «Убрать»: mihomo's `filter` and `exclude-filter`, with
//! countries, words and whole names instead of regular expressions.

use serde::{Deserialize, Serialize};

/// One condition; the conditions of a list are joined by "or".
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum Rule {
    /// Two letters, one of [`countries`] of the name.
    Country(String),
    /// A part of the name, in any case.
    Word(String),
    /// The whole name: a server ticked by hand.
    Server(String),
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum State {
    In,
    Dropped,
    NotKept,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Selection {
    /// Places of the servers that are in: by the first "keep" condition they
    /// meet, within one condition as they came.
    pub order: Vec<usize>,
    /// One per name, as they came.
    pub states: Vec<State>,
}

/// "Drop" outweighs "keep"; nothing to keep means everything.
pub fn select(names: &[&str], keep: &[Rule], drop: &[Rule]) -> Selection {
    let mut ranked = Vec::new();
    let states = names
        .iter()
        .enumerate()
        .map(|(place, name)| {
            if drop.iter().any(|rule| rule.matches(name)) {
                return State::Dropped;
            }
            let rank = keep.iter().position(|rule| rule.matches(name));
            if rank.is_none() && !keep.is_empty() {
                return State::NotKept;
            }
            ranked.push((rank, place));
            State::In
        })
        .collect();
    ranked.sort_unstable();
    Selection { order: ranked.into_iter().map(|(_, place)| place).collect(), states }
}

impl Rule {
    fn matches(&self, name: &str) -> bool {
        match self {
            Self::Country(code) => countries(name).iter().any(|found| found.eq_ignore_ascii_case(code)),
            Self::Word(word) => !word.is_empty() && name.to_lowercase().contains(&word.to_lowercase()),
            Self::Server(server) => name == server,
        }
    }
}

/// The countries a name speaks of, one answer for the buttons of the window and
/// for [`Rule::Country`]: its flags, else its codes.
pub fn countries(name: &str) -> Vec<String> {
    let mut found: Vec<String> = flags(name).collect();
    if found.is_empty() {
        found = codes(name);
    }
    found.sort_unstable();
    found.dedup();
    found
}

/// Codes of two letters standing as words. Capitals always count; other
/// spellings only in brackets or beside a number (`[nl]`, `nl-1`, `de2`): there
/// are too many `in` and `to` in prose.
fn codes(name: &str) -> Vec<String> {
    let text: Vec<char> = name.chars().collect();
    let at = |place: Option<usize>| place.and_then(|i| text.get(i)).copied().unwrap_or(' ');
    let number = |near: Option<usize>, next: Option<usize>| {
        at(near).is_ascii_digit() || (matches!(at(near), '-' | '_') && at(next).is_ascii_digit())
    };
    let mut found = Vec::new();
    let mut end = 0;
    for run in text.chunk_by(|a, b| a.is_alphabetic() == b.is_alphabetic()) {
        let start = end;
        end += run.len();
        let code: String = run.iter().map(char::to_ascii_uppercase).collect();
        if run.len() != 2 || !ISO.split(' ').any(|known| known == code) {
            continue;
        }
        let (before, after) = (start.checked_sub(1), Some(end));
        // Between two numbers it is a word again: `3-in-1`.
        let numbered = number(before, start.checked_sub(2)) != number(after, Some(end + 1));
        let bracketed = matches!((at(before), at(after)), ('[', ']') | ('(', ')') | ('{', '}') | ('<', '>'));
        if run.iter().all(char::is_ascii_uppercase) || numbered || bracketed {
            // One country, one button: its flag says GB.
            found.push(if code == "UK" { "GB".to_string() } else { code });
        }
    }
    found
}

/// A flag is two regional indicators.
fn flags(name: &str) -> impl Iterator<Item = String> + '_ {
    let letter = |c: char| {
        let n = u32::from(c).checked_sub(0x1F1E6).filter(|n| *n < 26)?;
        char::from_u32(u32::from('A') + n)
    };
    let mut first = None;
    name.chars().filter_map(move |c| match (first.take(), letter(c)) {
        (Some(a), Some(b)) => Some(String::from_iter([a, b])),
        (None, this) => {
            first = this;
            None
        }
        (Some(_), None) => None,
    })
}

/// ISO 3166-1, with `UK` and `EU` as panels write them.
const ISO: &str = "AD AE AF AG AI AL AM AO AQ AR AS AT AU AW AX AZ BA BB BD BE BF BG BH BI BJ BL BM BN BO BQ \
BR BS BT BV BW BY BZ CA CC CD CF CG CH CI CK CL CM CN CO CR CU CV CW CX CY CZ DE DJ DK DM DO DZ EC EE EG EH \
ER ES ET EU FI FJ FK FM FO FR GA GB GD GE GF GG GH GI GL GM GN GP GQ GR GS GT GU GW GY HK HM HN HR HT HU ID \
IE IL IM IN IO IQ IR IS IT JE JM JO JP KE KG KH KI KM KN KP KR KW KY KZ LA LB LC LI LK LR LS LT LU LV LY MA \
MC MD ME MF MG MH MK ML MM MN MO MP MQ MR MS MT MU MV MW MX MY MZ NA NC NE NF NG NI NL NO NP NR NU NZ OM PA \
PE PF PG PH PK PL PM PN PR PS PT PW PY QA RE RO RS RU RW SA SB SC SD SE SG SH SI SJ SK SL SM SN SO SR SS ST \
SV SX SY SZ TC TD TF TG TH TJ TK TL TM TN TO TR TT TV TW TZ UA UG UK UM US UY UZ VA VC VE VG VI VN VU WF WS \
YE YT ZA ZM ZW";
