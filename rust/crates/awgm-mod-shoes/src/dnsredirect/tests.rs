use std::net::Ipv4Addr;
use std::process::Command;

use awgm_devkit::TmpDir;
use awgm_proto::testkit::iface;

use super::plan::*;
use super::script::{FILE, file, script};

fn ports(pairs: &[(&str, u16)]) -> Ports {
    pairs.iter().map(|&(a, p)| (a.parse().expect("address"), p)).collect()
}

#[test]
fn b92_the_addresses_are_those_of_the_bridges() {
    let ifaces = [
        iface("Bridge0", "Bridge", "", "192.168.1.1", ""),
        iface("PPPoE0", "PPPoE", "", "203.0.113.7", ""),
        iface("Bridge1", "Bridge", "", "10.1.30.1", ""),
        iface("Bridge2", "Bridge", "", "", ""),
        iface("Bridge3", "Bridge", "", "0.0.0.0", ""),
    ];
    let expected: Vec<Ipv4Addr> = ["10.1.30.1", "192.168.1.1"].iter().map(|a| a.parse().expect("address")).collect();
    assert_eq!(addresses(&ifaces).into_iter().collect::<Vec<_>>(), expected);
}

#[test]
fn b92_the_chain_is_filled_and_then_entered_first() {
    let dnat = |p: &str| format!("-A AWGM_SHOES_DNS -p {p} -d 192.168.1.1 --dport 53 -j DNAT --to-destination :40000");
    assert_eq!(
        setup(&ports(&[("192.168.1.1", 40000)])),
        [
            "-N AWGM_SHOES_DNS".to_owned(),
            "-F AWGM_SHOES_DNS".to_owned(),
            dnat("udp"),
            dnat("tcp"),
            "-D PREROUTING -j AWGM_SHOES_DNS".to_owned(),
            "-I PREROUTING 1 -j AWGM_SHOES_DNS".to_owned(),
        ]
    );
}

#[test]
fn b95_a_new_address_is_added_before_the_old_one_goes() {
    let was = ports(&[("10.1.30.1", 1000), ("192.168.1.1", 2000)]);
    let now = ports(&[("192.168.2.1", 3000), ("10.1.30.1", 1000)]);
    let line = |op: &str, p: &str, address: &str, port: u16| {
        format!("{op} AWGM_SHOES_DNS -p {p} -d {address} --dport 53 -j DNAT --to-destination :{port}")
    };
    assert_eq!(
        changes(&was, &now),
        [
            line("-A", "tcp", "192.168.2.1", 3000),
            line("-A", "udp", "192.168.2.1", 3000),
            line("-D", "tcp", "192.168.1.1", 2000),
            line("-D", "udp", "192.168.1.1", 2000),
        ]
    );
    assert_eq!(changes(&now, &now), Vec::<String>::new());
}

/// Runs the hook with an `iptables` that records its calls.
fn hook(dir: &TmpDir, comm: &str, table: &str, kind: &str) -> String {
    let log = dir.file("calls", "");
    let text = format!("iptables() {{ echo \"$*\" >>'{}'; }}\n{}", log.display(), script(dir, comm));
    let status = Command::new("/bin/sh").args(["-c", &text]).env("table", table).env("type", kind).status();
    assert!(status.expect("sh").success());
    std::fs::read_to_string(log).expect("calls")
}

#[test]
fn b96_the_hook_applies_the_file_of_a_live_module() {
    let dir = TmpDir::new("redirect");
    let me = std::fs::read_to_string("/proc/self/comm").expect("comm");
    let ports = ports(&[("192.168.1.1", 40000), ("10.1.30.1", 40001)]);
    dir.file(FILE, file(std::process::id(), &ports));
    let expected: String = setup(&ports).iter().map(|line| format!("-w -t nat {line}\n")).collect();
    assert_eq!(hook(&dir, &me, "nat", "iptables"), expected);
}

#[test]
fn b96_the_hook_does_nothing_without_the_module_or_for_another_table() {
    let dir = TmpDir::new("redirect");
    let me = std::fs::read_to_string("/proc/self/comm").expect("comm");
    let ports = ports(&[("192.168.1.1", 40000)]);
    assert_eq!(hook(&dir, &me, "nat", "iptables"), "", "no file");
    dir.file(FILE, file(std::process::id(), &ports));
    assert_eq!(hook(&dir, "awgm-mod-shoes", "nat", "iptables"), "", "the pid of another program");
    assert_eq!(hook(&dir, &me, "filter", "iptables"), "");
    assert_eq!(hook(&dir, &me, "nat", "ip6tables"), "");
    // No process: a pid above the largest the kernel gives.
    dir.file(FILE, file(u32::MAX, &ports));
    assert_eq!(hook(&dir, &me, "nat", "iptables"), "", "no such process");
}
