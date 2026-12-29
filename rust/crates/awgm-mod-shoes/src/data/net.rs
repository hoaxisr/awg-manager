//! Address ranges: parsing, masking and merging.

use std::net::IpAddr;

/// The fewest prefixes that cover exactly what `nets` cover. None is `/0`: the
/// whole of a family stays two halves, not a default route.
pub(super) fn merged(mut nets: Vec<Net>) -> Vec<Net> {
    nets.sort_unstable();
    let width = |address: IpAddr| if address.is_ipv4() { 32 } else { 128 };
    let number = |address: IpAddr| match address {
        IpAddr::V4(a) => u128::from(u32::from(a)),
        IpAddr::V6(a) => u128::from(a),
    };
    // Spans of addresses, `(first, last)`, one family at a time.
    let mut spans: Vec<(u32, u128, u128)> = Vec::new();
    for net in nets {
        let bits = width(net.address);
        let first = number(net.address);
        let host = bits - u32::from(net.prefix);
        let last = first | u128::MAX.checked_shr(128 - host).unwrap_or(0);
        match spans.last_mut() {
            Some((b, _, end)) if *b == bits && first <= end.saturating_add(1) => {
                *end = last.max(*end);
            }
            _ => spans.push((bits, first, last)),
        }
    }
    let mut out = Vec::new();
    for (bits, mut first, last) in spans {
        loop {
            let aligned = first.trailing_zeros().min(bits - 1);
            let fits = (last - first).checked_add(1).map_or(128, u128::ilog2);
            let host = aligned.min(fits);
            let address = match bits {
                32 => IpAddr::V4((first as u32).into()),
                _ => IpAddr::V6(first.into()),
            };
            out.push(Net {
                address,
                prefix: (bits - host) as u8,
            });
            let end = first | u128::MAX.checked_shr(128 - host).unwrap_or(0);
            if end >= last {
                break;
            }
            first = end + 1;
        }
    }
    out
}

pub use awgm_proto::net::Net;
