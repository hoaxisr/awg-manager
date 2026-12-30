//! DNS messages as the proxy needs them (B93, B97). Every byte here comes from
//! outside: whatever it is, the answer is a value or `None`.

use std::borrow::Cow;
use std::net::{Ipv4Addr, Ipv6Addr};

use awgm_net::{QTYPE_A as A, QTYPE_AAAA as AAAA, record, skip_name};

/// The header of a message.
const HEADER: usize = 12;
const OPT: u16 = 41;
/// The query type the proxy answers by itself (B93).
pub const ANY: u16 = 255;

pub const SERVFAIL: u8 = 2;
pub const NOTIMP: u8 = 4;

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
fn records(packet: &[u8], mut see: impl FnMut(u16, u16, &[u8])) -> Option<()> {
    let mut at = records_start(packet)?;
    let count: u32 = [6, 8, 10].iter().map(|&i| word(packet, i).map(u32::from)).sum::<Option<u32>>()?;
    for _ in 0..count {
        let (found, next) = record(packet, at).ok()?;
        see(found.rtype, found.class, found.rdata);
        at = next;
    }
    Some(())
}

/// The type of the first question.
pub fn qtype(query: &[u8]) -> Option<u16> {
    if word(query, 4)? == 0 {
        return None;
    }
    word(query, skip_name(query, HEADER).ok()?)
}

/// Whether the answer has an address of the judging pools, `240.0.0.0/8` or
/// `100::/64` (B93). `None`: the answer cannot be read, so nothing says that it
/// has none.
pub fn judged(reply: &[u8]) -> Option<bool> {
    let mut found = false;
    records(reply, |rtype, _, data| {
        found |= match rtype {
            A => <[u8; 4]>::try_from(data).is_ok_and(|o| Ipv4Addr::from(o).octets()[0] == 240),
            AAAA => <[u8; 16]>::try_from(data)
                .is_ok_and(|o| Ipv6Addr::from(o).segments()[..4] == [0x100, 0, 0, 0]),
            _ => false,
        };
    })?;
    Some(found)
}

/// How large a UDP answer to this query may be (B97): what its EDNS says, from
/// 512 to 1232; 512 without it.
pub fn udp_size(query: &[u8]) -> usize {
    // The class of the OPT record is the size the client takes.
    let mut size = PLAIN_UDP;
    let read = records(query, |rtype, class, _| {
        if rtype == OPT {
            size = class.clamp(PLAIN_UDP, EDNS_UDP);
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
pub(super) mod tests;
