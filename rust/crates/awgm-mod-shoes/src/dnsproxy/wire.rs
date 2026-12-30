//! DNS messages as the proxy needs them (B93, B97). Every byte here comes from
//! outside: whatever it is, the answer is a value or `None`.

use std::borrow::Cow;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

use awgm_net::{QTYPE_A as A, QTYPE_AAAA as AAAA, Record, record, skip_name};
use awgm_proto::net::Net;

/// The header of a message.
const HEADER: usize = 12;
const OPT: u16 = 41;
const ANY: u16 = 255;
const IN: u16 = 1;

pub const SERVFAIL: u8 = 2;
pub const NOTIMP: u8 = 4;

/// The pools of the judging group, which nobody routes (B93).
pub const JUDGE_POOL_V4: Net = Net { address: IpAddr::V4(Ipv4Addr::new(240, 0, 0, 0)), prefix: 8 };
pub const JUDGE_POOL_V6: Net = Net { address: IpAddr::V6(Ipv6Addr::new(0x100, 0, 0, 0, 0, 0, 0, 0)), prefix: 64 };

/// The largest UDP answer: without EDNS, and with it (B97).
const PLAIN_UDP: u16 = 512;
const EDNS_UDP: u16 = 1232;

fn word(packet: &[u8], at: usize) -> Option<u16> {
    Some(u16::from_be_bytes(packet.get(at..at + 2)?.try_into().ok()?))
}

/// Whether there is somebody to answer (B97): a header, and not of a response.
pub fn is_query(packet: &[u8]) -> bool {
    packet.len() >= HEADER && packet[2] & 0x80 == 0
}

/// Where the records begin.
fn records_start(packet: &[u8]) -> Option<usize> {
    let mut at = HEADER;
    for _ in 0..word(packet, 4)? {
        at = skip_name(packet, at).ok()? + 4;
    }
    (at <= packet.len()).then_some(at)
}

/// Gives every record of every section to `see`; `None` when the message
/// cannot be read to its last record.
fn records(packet: &[u8], mut see: impl FnMut(Record<'_>)) -> Option<()> {
    let mut at = records_start(packet)?;
    let count: u32 = [6, 8, 10].iter().map(|&i| word(packet, i).map(u32::from)).sum::<Option<u32>>()?;
    for _ in 0..count {
        let (found, next) = record(packet, at).ok()?;
        see(found);
        at = next;
    }
    Some(())
}

/// Whether shoes hands this query to the router without looking whether a rule
/// names it: the answer would be the real address (B93). `query` is one for
/// [`is_query`]; what cannot be read shoes refuses itself.
pub fn passes_rules(query: &[u8]) -> bool {
    let question = skip_name(query, HEADER).ok().filter(|_| word(query, 4) != Some(0));
    let asked = question.and_then(|at| Some((word(query, at)?, word(query, at + 2)?)));
    // `TC`, an RCODE, records of an answer.
    let mut odd = query[2] & 0x02 != 0 || query[3] & 0x0f != 0 || query[6..10] != [0; 4];
    odd |= asked.is_some_and(|(qtype, class)| qtype == ANY || class != IN);
    // The first byte of the TTL of OPT is the upper part of the RCODE.
    let _ = records(query, |r| odd |= r.rtype != OPT || r.ttl >> 24 != 0);
    odd
}

/// Whether `net` holds an address of the judging pools.
pub fn in_judge_pools(net: &Net) -> bool {
    JUDGE_POOL_V4.overlaps(net) || JUDGE_POOL_V6.overlaps(net)
}

/// Whether the answer has an address of the judging pools (B93). `None`: the
/// answer cannot be read, so nothing says that it has none.
pub fn judged(reply: &[u8]) -> Option<bool> {
    let mut found = false;
    records(reply, |r| {
        let address = match r.rtype {
            A => <[u8; 4]>::try_from(r.rdata).ok().map(IpAddr::from),
            AAAA => <[u8; 16]>::try_from(r.rdata).ok().map(IpAddr::from),
            _ => None,
        };
        found |= address.is_some_and(|address| in_judge_pools(&Net::host(address)));
    })?;
    Some(found)
}

/// How large a UDP answer to this query may be (B97): what its EDNS says, from
/// 512 to 1232; 512 without it.
pub fn udp_size(query: &[u8]) -> usize {
    // The class of the OPT record is the size the client takes.
    let mut size = PLAIN_UDP;
    let read = records(query, |r| {
        if r.rtype == OPT {
            size = r.class.clamp(PLAIN_UDP, EDNS_UDP);
        }
    });
    usize::from(if read.is_some() { size } else { PLAIN_UDP })
}

/// A message of the header of `packet` with these flags, and of its question
/// when there is one that fits into `limit`.
fn bare(packet: &[u8], flags: [u8; 2], limit: usize) -> Option<Vec<u8>> {
    let mut out = packet.get(..HEADER)?.to_vec();
    out[2..4].copy_from_slice(&flags);
    out[4..].fill(0);
    let question = records_start(packet).filter(|&end| word(packet, 4) == Some(1) && end <= limit);
    if let Some(end) = question {
        out[5] = 1;
        out.extend_from_slice(&packet[HEADER..end]);
    }
    Some(out)
}

/// `reply` as it goes over UDP to a client that takes `limit` bytes (B97): the
/// whole of it, or the header and the question with `TC`. `None`: shorter than
/// a header.
pub fn fit(reply: &[u8], limit: usize) -> Option<Cow<'_, [u8]>> {
    let &[_, _, high, low, ..] = reply else { return None };
    if reply.len() <= limit {
        return (reply.len() >= HEADER).then_some(Cow::Borrowed(reply));
    }
    bare(reply, [high | 0x02, low], limit).map(Cow::Owned)
}

/// The answer of the module itself to `query`, `SERVFAIL` or `NOTIMP`. `None`:
/// shorter than a header, there is nobody to answer.
pub fn refusal(query: &[u8], rcode: u8) -> Option<Vec<u8>> {
    // A response with the opcode and `RD` of the query, `RA` set.
    let flags = [0x80 | (query.get(2)? & 0x79), 0x80 | rcode];
    bare(query, flags, usize::MAX)
}

#[cfg(test)]
pub(crate) mod tests;
