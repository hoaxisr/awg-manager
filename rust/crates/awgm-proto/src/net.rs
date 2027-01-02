//! An address range: parsing, masking, overlap. Common to the engines and the servers.

use std::net::{IpAddr, Ipv4Addr};

/// Слова отказа соединения, когда дороги к адресу у роутера нет: о самом узле они не говорят ничего.
pub const NO_ROUTE: &str = "нет маршрута к сети";

/// Адрес из интернета: не частный, не служебный и не за NAT провайдера.
pub fn is_public(ip: IpAddr) -> bool {
    match unwrap_v4(ip) {
        IpAddr::V4(ip) => {
            let [a, b, ..] = ip.octets();
            // 100.64/10 — адреса за NAT провайдера (RFC 6598).
            let shared = a == 100 && (64..128).contains(&b);
            !(ip.is_private() || ip.is_loopback() || ip.is_link_local() || ip.is_multicast() || a == 0 || ip.is_broadcast() || shared)
        }
        IpAddr::V6(ip) => !(ip.is_unspecified() || ip.is_loopback() || ip.is_multicast() || ip.is_unique_local() || ip.is_unicast_link_local()),
    }
}

/// Адрес, который кому-то выдан в интернете: [`is_public`] без сетей примеров и замеров, протокольных и
/// зарезервированных. Сюда же — 198.18/15, пул Fake DNS: такого узла нет.
pub fn is_global(ip: IpAddr) -> bool {
    is_public(ip)
        && match unwrap_v4(ip) {
            IpAddr::V4(ip) => {
                let [a, b, c, _] = ip.octets();
                let special = matches!((a, b, c), (192, 0, 0 | 2) | (198, 18 | 19, _) | (198, 51, 100) | (203, 0, 113));
                !special && a < 240
            }
            // Выдаётся только 2000::/3. Из него 2001::/23 — протоколам (Teredo), 2001:db8::/32 и 3fff::/20 — примерам.
            IpAddr::V6(ip) => {
                let [a, b, ..] = ip.segments();
                a & 0xe000 == 0x2000 && !(a == 0x2001 && (b < 0x200 || b == 0xdb8)) && !(a == 0x3fff && b < 0x1000)
            }
        }
}

/// IPv4, вложенный в IPv6: `::ffff:0:0/96`, NAT64 `64:ff9b::/96`, 6to4 `2002::/16`. Прочий адрес — как есть.
pub fn unwrap_v4(ip: IpAddr) -> IpAddr {
    let IpAddr::V6(v6) = ip else { return ip };
    let bits = u128::from(v6);
    match v6.segments() {
        [0, 0, 0, 0, 0, 0xffff, ..] | [0x64, 0xff9b, 0, 0, 0, 0, ..] => Ipv4Addr::from(bits as u32).into(),
        [0x2002, ..] => Ipv4Addr::from((bits >> 80) as u32).into(),
        _ => ip,
    }
}

/// Имя хоста LDH: метки 1…63 из `[A-Za-z0-9-]`, не с `-` по краям, всё ≤ 253; последняя
/// метка не из одних цифр (RFC 3696 §2: такое — испорченный IPv4, а не имя).
pub fn is_hostname(s: &str) -> bool {
    s.len() <= 253
        && !s.rsplit('.').next().is_some_and(|l| l.bytes().all(|c| c.is_ascii_digit()))
        && s.split('.').all(|l| {
            (1..=63).contains(&l.len())
                && !l.starts_with('-')
                && !l.ends_with('-')
                && l.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'-')
        })
}

/// An address range with its host bits cleared.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Net {
    pub address: IpAddr,
    pub prefix: u8,
}

impl Net {
    /// `a.b.c.d/n`, or a lone address as a range of one.
    pub fn parse(value: &str) -> Option<Net> {
        let (address, prefix) = match value.split_once('/') {
            Some((address, prefix)) => (address, Some(prefix.parse().ok()?)),
            None => (value, None),
        };
        let address: IpAddr = address.parse().ok()?;
        let host = Net::host(address);
        let prefix = prefix.unwrap_or(host.prefix);
        (prefix <= host.prefix).then(|| Net {
            address: masked(address, prefix),
            prefix,
        })
    }

    /// `address` under a dotted mask, the form of NDMS.
    pub fn with_mask(address: &str, mask: &str) -> Option<Net> {
        let mask: Ipv4Addr = mask.parse().ok()?;
        Net::parse(&format!("{address}/{}", u32::from(mask).leading_ones()))
    }

    /// The range of one address.
    pub fn host(address: IpAddr) -> Net {
        let prefix = if address.is_ipv4() { 32 } else { 128 };
        Net { address, prefix }
    }

    /// Every address of `other` is an address of this range.
    pub fn contains(&self, other: &Net) -> bool {
        self.prefix <= other.prefix && self.overlaps(other)
    }

    pub fn overlaps(&self, other: &Net) -> bool {
        let prefix = self.prefix.min(other.prefix);
        self.address.is_ipv4() == other.address.is_ipv4()
            && masked(self.address, prefix) == masked(other.address, prefix)
    }
}

impl std::fmt::Display for Net {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{}/{}", self.address, self.prefix)
    }
}

/// The dotted mask of an IPv4 prefix.
pub fn mask4(prefix: u8) -> Ipv4Addr {
    u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0).into()
}

/// `address` with everything after `prefix` bits cleared.
pub fn masked(address: IpAddr, prefix: u8) -> IpAddr {
    match address {
        IpAddr::V4(a) => {
            IpAddr::V4(a & mask4(prefix))
        }
        IpAddr::V6(a) => {
            let mask = u128::MAX.checked_shl(128 - u32::from(prefix)).unwrap_or(0);
            IpAddr::V6((u128::from(a) & mask).into())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутации: снята любая из проверок (частные, 100.64/10, v4-в-v6 трёх видов, ULA) → красный.
    #[test]
    fn is_public_b21_only_addresses_of_the_internet() {
        let public = |s: &str| is_public(s.parse().expect("адрес"));
        assert!(public("93.184.216.34") && public("2606:4700::1111") && public("::ffff:93.184.216.34") && public("100.128.0.1"));
        assert!(public("64:ff9b::5db8:d822") && public("2002:5db8:d822::1"));
        for no in ["10.0.0.1", "172.16.0.1", "192.168.1.1", "127.0.0.1", "169.254.1.1", "224.0.0.1", "0.1.2.3", "255.255.255.255",
                   "100.64.0.1", "100.127.255.255", "::", "::1", "fe80::1", "fd00::1", "ff02::1", "::ffff:10.0.0.1",
                   "64:ff9b::10.0.0.1", "2002:a00:1::1"] {
            assert!(!public(no), "{no}");
        }
    }

    // Края каждой сети. Мутации: снята любая из сетей; `is_public` не спрошен; IPv6 вне 2000::/3 — чей-то → красный.
    #[test]
    fn is_global_leaves_out_what_nobody_has() {
        for no in ["10.0.0.1", "100.64.0.1", "192.0.0.1", "192.0.2.1", "198.18.0.0", "198.19.255.255", "198.51.100.7", "203.0.113.133",
                   "240.0.0.1", "255.255.255.255", "fd00::1", "fec0::1", "64:ff9b:1::1.1.1.1", "::1.1.1.1", "2001::1", "2001:1ff::1",
                   "2001:db8::1", "3fff:fff::1", "4000::1", "1fff::1", "::ffff:198.18.0.1", "64:ff9b::192.0.2.1"] {
            assert!(!is_global(no.parse().expect("адрес")), "{no}");
        }
        for yes in ["1.1.1.1", "192.0.1.1", "192.0.3.1", "198.17.255.255", "198.20.0.0", "198.51.99.1", "198.51.101.1", "203.0.112.1", "203.0.114.1",
                    "223.255.255.255", "2000::1", "2001:200::1", "2001:db7::1", "2001:db9::1", "2606:4700::1111", "3fff:1000::1",
                    "::ffff:1.1.1.1", "64:ff9b::1.1.1.1"] {
            assert!(is_global(yes.parse().expect("адрес")), "{yes}");
        }
    }

    // Mutations: host bits kept; `overlaps` by the longer prefix; `contains` without the prefix check: red.
    #[test]
    fn net_b9_parse_overlap_contains() {
        let net = |s| Net::parse(s).expect("a range");
        assert_eq!(net("192.168.5.7/24").to_string(), "192.168.5.0/24");
        assert_eq!(net("2001:db8::1/32").to_string(), "2001:db8::/32");
        assert!(net("10.0.0.0/8").overlaps(&net("10.1.0.0/16")) && net("10.1.0.0/16").overlaps(&net("10.0.0.0/8")));
        assert!(net("10.0.0.0/8").contains(&net("10.1.0.0/16")) && !net("10.1.0.0/16").contains(&net("10.0.0.0/8")));
        assert!(!net("10.0.0.0/8").overlaps(&net("::/0")));
        assert_eq!(Net::parse("10.0.0.0/33"), None);
        assert_eq!(Net::with_mask("192.168.5.7", "255.255.255.0"), Some(net("192.168.5.0/24")));
        assert_eq!(Net::with_mask("192.168.5.7", ""), None);
        assert_eq!([0, 22, 32].map(|p| mask4(p).to_string()), ["0.0.0.0", "255.255.252.0", "255.255.255.255"]);
    }
}
