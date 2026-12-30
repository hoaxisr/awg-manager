use std::net::IpAddr;

use awgm_net::build_dns_reply;

use super::*;

/// `\x07example\x00` asked for `qtype`, `RD` set.
pub fn query(qtype: u16) -> Vec<u8> {
    let mut out = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
    out.extend_from_slice(b"\x07example\x00");
    out.extend_from_slice(&qtype.to_be_bytes());
    out.extend_from_slice(&[0, 1]);
    out
}

pub fn reply(qtype: u16, addresses: &[&str]) -> Vec<u8> {
    let addresses: Vec<IpAddr> = addresses.iter().map(|a| a.parse().expect("address")).collect();
    build_dns_reply(&query(qtype), 0, false, &addresses)
}

/// Adds a record at `name` to the section counted at `section` of the header.
pub fn add(packet: &mut Vec<u8>, section: usize, name: &[u8], rtype: u16, class: u16, data: &[u8]) {
    packet[section + 1] += 1;
    packet.extend_from_slice(name);
    for word in [rtype, class, 0, 60, data.len() as u16] {
        packet.extend_from_slice(&word.to_be_bytes());
    }
    packet.extend_from_slice(data);
}

#[test]
fn b93_an_address_of_the_judging_pool_is_told_from_any_other() {
    assert_eq!(judged(&reply(A, &["240.9.9.9"])), Some(true));
    assert_eq!(judged(&reply(A, &["239.255.255.255", "241.0.0.0"])), Some(false));
    assert_eq!(judged(&reply(AAAA, &["100::1"])), Some(true));
    assert_eq!(judged(&reply(AAAA, &["100::ffff:ffff:ffff:ffff"])), Some(true));
    assert_eq!(judged(&reply(AAAA, &["100:0:0:1::1", "fc00::1"])), Some(false));
    assert_eq!(judged(&reply(A, &[])), Some(false));
}

#[test]
fn b93_an_address_is_found_in_any_record_of_any_section() {
    // A CNAME first, its target compressed, then the address under it.
    let mut packet = reply(A, &[]);
    add(&mut packet, 6, &[0xc0, 0x0c], 5, 1, b"\x03cdn\xc0\x0c");
    add(&mut packet, 6, b"\x03cdn\xc0\x0c", A, 1, &[192, 0, 2, 1]);
    assert_eq!(judged(&packet), Some(false));
    add(&mut packet, 6, &[0xc0, 0x0c], A, 1, &[240, 0, 0, 1]);
    assert_eq!(judged(&packet), Some(true));
    for section in [8, 10] {
        let mut packet = reply(A, &["192.0.2.1"]);
        add(&mut packet, section, &[0], A, 1, &[240, 0, 0, 1]);
        assert_eq!(judged(&packet), Some(true), "section at {section}");
    }
}

#[test]
fn b93_a_broken_answer_says_nothing_and_breaks_nothing() {
    let mut whole = reply(A, &["240.9.9.9", "192.0.2.1"]);
    add(&mut whole, 10, &[0], OPT, 1232, &[]);
    for end in 0..whole.len() {
        let cut = &whole[..end];
        assert_eq!(judged(cut), None, "cut at {end}");
        udp_size(cut);
        if is_query(cut) {
            passes_rules(cut);
        }
        fit(cut, 512);
        fit(cut, 0);
        refusal(cut, SERVFAIL);
    }
    // A name that points at itself ends at the pointer.
    let mut looped = reply(A, &[]);
    let itself = [0xc0, looped.len() as u8];
    add(&mut looped, 6, &itself, A, 1, &[240, 0, 0, 1]);
    assert_eq!(judged(&looped), Some(true));
    // Counts with nothing behind them.
    let mut lying = reply(A, &[]);
    lying[4..12].fill(0xff);
    assert_eq!(judged(&lying), None);
    assert_eq!(udp_size(&lying), 512);
}

#[test]
fn b97_a_query_has_a_whole_header_and_is_not_a_response() {
    assert!(is_query(&query(A)) && is_query(&query(A)[..12]));
    assert!(!is_query(&query(A)[..11]) && !is_query(&[]));
    assert!(!is_query(&reply(A, &[])));
}

#[test]
fn b93_a_question_that_would_pass_the_rules_is_told_from_a_plain_one() {
    let with = |change: &dyn Fn(&mut Vec<u8>)| {
        let mut query = query(A);
        change(&mut query);
        passes_rules(&query)
    };
    assert!(!passes_rules(&query(A)) && !passes_rules(&query(16)));
    assert!(passes_rules(&query(ANY)));
    // EDNS with `DO`, as a resolver of a system asks.
    assert!(!with(&|q| add(q, 10, &[0], OPT, 1232, &[])));
    let class = query(A).len() - 1;
    assert!(with(&|q| q[class] = 3), "class CH");
    assert!(with(&|q| q[2] |= 0x02), "TC");
    assert!(with(&|q| q[3] |= 1), "RCODE");
    assert!(with(&|q| add(q, 10, &[0], A, 1, &[192, 0, 2, 1])), "a record that is not OPT");
    for section in [6, 8] {
        assert!(with(&|q| add(q, section, &[0], OPT, 1232, &[])), "section at {section}");
    }
    let edns = |ttl: [u8; 4]| {
        with(&|q| {
            add(q, 10, &[0], OPT, 1232, &[]);
            let at = q.len() - 6;
            q[at..at + 4].copy_from_slice(&ttl);
        })
    };
    assert!(edns([1, 0, 0, 0]), "the upper part of RCODE");
    assert!(!edns([0, 0, 0x80, 0]), "DO");
}

#[test]
fn b97_the_size_of_a_udp_answer_is_what_edns_says_within_bounds() {
    assert_eq!(udp_size(&query(A)), 512);
    for (said, taken) in [(100, 512), (800, 800), (1232, 1232), (4096, 1232)] {
        let mut query = query(A);
        add(&mut query, 10, &[0], OPT, said, &[]);
        assert_eq!(udp_size(&query), taken, "said {said}");
    }
}

#[test]
fn b97_an_answer_too_large_is_cut_to_its_question_with_tc() {
    let mut large = reply(A, &[]);
    while large.len() < 600 {
        add(&mut large, 6, &[0xc0, 0x0c], A, 1, &[192, 0, 2, 1]);
    }
    assert_eq!(fit(&large, 1232).as_deref(), Some(&large[..]));
    assert_eq!(fit(&large, large.len()).as_deref(), Some(&large[..]));
    let mut cut = query(A);
    cut[2..4].copy_from_slice(&[0x83, 0x80]);
    assert_eq!(fit(&large, 512).as_deref(), Some(&cut[..]));
    // A question that does not fit is left out.
    let header = [0x12, 0x34, 0x83, 0x80, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(fit(&large, 20).as_deref(), Some(&header[..]));
}

#[test]
fn b93_a_refusal_carries_the_id_and_the_question_of_the_query() {
    let mut edns = query(ANY);
    add(&mut edns, 10, &[0], OPT, 1232, &[]);
    let mut expected = query(ANY);
    expected[2..4].copy_from_slice(&[0x81, 0x84]);
    assert_eq!(refusal(&edns, NOTIMP), Some(expected.clone()));
    expected[3] = 0x82;
    assert_eq!(refusal(&query(ANY), SERVFAIL), Some(expected));
    // Nothing to copy a question from: the header alone.
    let broken = &query(A)[..15];
    let header = vec![0x12, 0x34, 0x81, 0x82, 0, 0, 0, 0, 0, 0, 0, 0];
    assert_eq!(refusal(broken, SERVFAIL), Some(header));
    assert_eq!(refusal(&query(A)[..11], SERVFAIL), None);
}
