//! Домены из ответов DNS, которые роутер передал устройствам (B5): нужны соединению, не дошедшему до приветствия
//! TLS. Ответ назначает домен адресу только для того, кто спрашивал.

use std::collections::HashMap;
use std::net::IpAddr;
use std::time::Duration;

use awgm_net::{QTYPE_A, QTYPE_AAAA, name, record, skip_name};
use awgm_proto::net::{is_global, is_public};
use tokio::time::Instant;

use crate::domain::Domain;

/// Пар «устройство и адрес» в памяти; дальше уходит та, что истекает первой.
pub const MAX: usize = 1024;
/// Доменов на одной паре.
const PER_ADDRESS: usize = 4;
/// Устройство помнит ответ и дольше короткого срока записи, а суточные записи таблице не нужны.
const TTL: [u32; 2] = [60, 3600];
const CLASS_IN: u16 = 1;

struct Hint {
    domains: Vec<(Domain, Instant)>,
    by_router: bool,
}

/// Домен адреса глазами устройства.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Named {
    /// `None` — на адресе несколько несвязанных доменов.
    pub domain: Option<Domain>,
    /// Ответил роутер, а не сервер в интернете.
    pub by_router: bool,
}

#[derive(Default)]
pub struct Names(HashMap<(IpAddr, IpAddr), Hint>);

impl Names {
    pub fn len(&self) -> usize {
        self.0.len()
    }

    /// Ответ сервера `from` устройству `to`.
    pub fn learn(&mut self, to: IpAddr, from: IpAddr, answer: &[u8], now: Instant) {
        let Some((domain, addresses)) = parse(answer) else { return };
        for (ip, ttl) in addresses {
            let until = now + Duration::from_secs(ttl.clamp(TTL[0], TTL[1]).into());
            let key = (to, ip);
            if self.0.len() >= MAX && !self.0.contains_key(&key) {
                let first = self.0.iter().min_by_key(|(_, h)| h.last()).map(|(k, _)| *k);
                first.and_then(|k| self.0.remove(&k));
            }
            let hint = self.0.entry(key).or_insert_with(|| Hint { domains: Vec::new(), by_router: false });
            hint.by_router = !is_public(from);
            hint.domains.retain(|(d, t)| *t > now && *d != domain);
            if hint.domains.len() == PER_ADDRESS {
                hint.domains.remove(0);
            }
            hint.domains.push((domain.clone(), until));
        }
    }

    pub fn of(&self, device: IpAddr, address: IpAddr, now: Instant) -> Option<Named> {
        let hint = self.0.get(&(device, address))?;
        let live: Vec<&Domain> = hint.domains.iter().filter(|(_, until)| *until > now).map(|(d, _)| d).collect();
        let short = *live.iter().min_by_key(|d| d.as_str().len())?;
        let domain = live.iter().all(|d| short.covers(d)).then(|| short.clone());
        Some(Named { domain, by_router: hint.by_router })
    }
}

impl Hint {
    fn last(&self) -> Option<Instant> {
        self.domains.iter().map(|(_, until)| *until).max()
    }
}

/// Домен вопроса и адреса интернета из ответа. Псевдонимы (CNAME) в ответе — путь к адресу, домен остаётся из вопроса.
fn parse(answer: &[u8]) -> Option<(Domain, Vec<(IpAddr, u32)>)> {
    let head = answer.get(..12)?;
    // Ответ (QR), обычный запрос, без ошибки, один вопрос.
    if head[2] & 0xf8 != 0x80 || head[3] & 0x0f != 0 || head[4..6] != [0, 1] {
        return None;
    }
    let domain = Domain::parse(&name(answer, 12)?)?;
    let mut at = skip_name(answer, 12).ok()? + 4;
    let mut out = Vec::new();
    for _ in 0..u16::from_be_bytes([head[6], head[7]]).min(64) {
        let Ok((rec, next)) = record(answer, at) else { break };
        at = next;
        let ip: Option<IpAddr> = match rec.rtype {
            QTYPE_A => <[u8; 4]>::try_from(rec.rdata).ok().map(Into::into),
            QTYPE_AAAA => <[u8; 16]>::try_from(rec.rdata).ok().map(Into::into),
            _ => None,
        };
        out.extend(ip.filter(|ip| rec.class == CLASS_IN && is_global(*ip)).map(|ip| (ip, rec.ttl)));
    }
    Some((domain, out))
}

#[cfg(test)]
mod tests {
    use super::super::fixtures::answer;
    use super::*;
    use awgm_net::build_records_reply;

    const ROUTER: &str = "192.168.1.1";
    const SITE: &str = "198.20.0.24";

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }

    struct T(Names, Instant);

    impl T {
        fn new() -> T {
            T(Names::default(), Instant::now())
        }

        fn learn(&mut self, to: &str, from: &str, domain: &str, address: &str) {
            self.0.learn(ip(to), ip(from), &answer(domain, &[address]), self.1);
        }

        fn of(&self, device: &str, after: u64) -> Option<(Option<String>, bool)> {
            let named = self.0.of(ip(device), ip(SITE), self.1 + Duration::from_secs(after))?;
            Some((named.domain.map(|d| d.as_str().to_owned()), named.by_router))
        }
    }

    fn named(s: &str, by_router: bool) -> Option<(Option<String>, bool)> {
        Some((Some(s.to_owned()), by_router))
    }

    // B5 (`TestDNSHintsAreIsolatedPerClient`). Мутации: ключ без устройства; кто ответил, не различается; срок записи
    // не действует → красный.
    #[test]
    fn names_b5_belong_to_the_one_who_asked_until_they_expire() {
        let mut t = T::new();
        t.learn("192.168.1.15", ROUTER, "forum.example.com", SITE);
        t.learn("192.168.1.16", "8.8.8.8", "photos.example.net", SITE);
        assert_eq!(t.of("192.168.1.15", 59), named("forum.example.com", true));
        assert_eq!(t.of("192.168.1.16", 59), named("photos.example.net", false));
        assert_eq!((t.of("192.168.1.17", 0), t.of("192.168.1.15", 61)), (None, None));
    }

    // B5 (`TestDNSHintsAggregateOneRegisteredZone`, `TestDNSHintsRejectDifferentRegisteredZones`). Мутации: первый
    // попавшийся домен; самый длинный; общий домен там, где его нет → красный.
    #[test]
    fn names_b5_several_domains_need_one_above_the_others() {
        let mut t = T::new();
        t.learn("192.168.1.15", ROUTER, "www.example.com", SITE);
        t.learn("192.168.1.15", ROUTER, "example.com", SITE);
        assert_eq!(t.of("192.168.1.15", 0), named("example.com", true));
        t.learn("192.168.1.15", ROUTER, "example.net", SITE);
        assert_eq!(t.of("192.168.1.15", 0), Some((None, true)));
    }

    // B3, B5. Мутации: предела нет; уходит не истекающая первой; доменов на адресе без предела → красный.
    #[test]
    fn names_b3_are_bounded() {
        let mut t = T::new();
        t.learn("192.168.1.15", ROUTER, "first.example.com", SITE);
        t.1 += Duration::from_secs(1);
        for n in 0..MAX - 1 {
            t.learn(&format!("10.0.{}.{}", n / 256, n % 256), ROUTER, "example.com", SITE);
        }
        assert_eq!((t.0.len(), t.of("192.168.1.15", 0)), (MAX, named("first.example.com", true)));
        t.learn("10.9.9.9", ROUTER, "example.com", SITE);
        assert_eq!((t.0.len(), t.of("192.168.1.15", 0), t.of("10.9.9.9", 0)), (MAX, None, named("example.com", true)));
        for n in 0..9 {
            t.learn("10.9.9.9", ROUTER, &format!("n{n}.example.net"), SITE);
        }
        assert_eq!(t.0.0[&(ip("10.9.9.9"), ip(SITE))].domains.len(), PER_ADDRESS);
    }

    // B5 (`TestDNSResponseMapsAddressToName`, `TestDNSResponseRejectsWrongClassAndCompressionLoop`). Мутации: домен из
    // псевдонима; чужой класс, вопрос вместо ответа, отказ сервера, домашний адрес или домен приняты → красный.
    #[test]
    fn answer_b5_gives_the_domain_of_the_question() {
        let good = answer("a.example.com", &[SITE]);
        let alias = build_records_reply(&good, 0, false, &[(5, b"\x03cdn\xc0\x0c".to_vec()), (1, vec![198, 20, 0, 24])]);
        let want = Some((Domain::parse("a.example.com").unwrap(), vec![(ip(SITE), 60)]));
        assert_eq!((parse(&good), parse(&alias)), (want.clone(), want));
        let v6 = parse(&answer("a.example.com", &["2606:4700::24"])).unwrap();
        assert_eq!(v6.1, [(ip("2606:4700::24"), 60)]);
        assert_eq!(parse(&answer("nas.lan", &[SITE])), None);
        for address in ["192.168.1.5", "198.18.0.7", "127.0.0.1"] {
            assert_eq!(parse(&answer("a.example.com", &[address])).unwrap().1, [], "{address}");
        }
        let with = |at: usize, value: u8| {
            let mut raw = good.clone();
            raw[at] = value;
            raw
        };
        for (at, value, what) in [(2, 1, "вопрос"), (3, 0x83, "отказ"), (5, 2, "два вопроса"), (12, 0xc0, "указатель на себя")] {
            assert_eq!(parse(&with(at, value)), None, "{what}");
        }
        // Класс записи — в 4 байтах от её начала (указатель на вопрос, тип).
        let record = good.len() - 16;
        assert_eq!(parse(&with(record + 5, 3)).unwrap().1, [], "чужой класс");
        (0..good.len()).for_each(|n| drop(parse(&good[..n])));
    }
}
