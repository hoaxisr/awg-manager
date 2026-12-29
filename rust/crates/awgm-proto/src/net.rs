//! An address range: parsing, masking, overlap. Common to the engines and the servers.

use std::net::IpAddr;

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

/// `address` with everything after `prefix` bits cleared.
pub fn masked(address: IpAddr, prefix: u8) -> IpAddr {
    match address {
        IpAddr::V4(a) => {
            let mask = u32::MAX.checked_shl(32 - u32::from(prefix)).unwrap_or(0);
            IpAddr::V4((u32::from(a) & mask).into())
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
    }
}
