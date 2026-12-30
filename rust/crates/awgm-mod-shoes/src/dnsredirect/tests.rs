use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::process::Command;

use awgm_devkit::{TmpDir, within};
use awgm_proto::testkit::iface;
use tokio::runtime::Handle;

use super::plan::*;
use super::script::{FILE, HOOK, file, script};
use super::stand_in::{Calls, iptables, netfilter};
use super::{Redirect, Trouble};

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

#[test]
fn b94_only_what_is_there_is_removed() {
    assert_eq!(removal("-P PREROUTING ACCEPT\n-N _NDM_DNAT\n-A PREROUTING -j _NDM_DNAT\n"), Vec::<String>::new());
    // Another chain whose name begins alike is not ours.
    assert_eq!(removal("-N AWGM_SHOES_DNS2\n-A PREROUTING -j AWGM_SHOES_DNS2\n"), Vec::<String>::new());
    // The firmware took the way in and left the chain.
    assert_eq!(removal("-N AWGM_SHOES_DNS\n"), ["-F AWGM_SHOES_DNS", "-X AWGM_SHOES_DNS"]);
}

/// Runs the hook as the firmware does, for the module with this `comm`.
fn hook(dir: &TmpDir, comm: &str, table: &str, kind: &str) {
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").expect("a path"));
    let mut sh = Command::new("/bin/sh");
    sh.args(["-c", &script(dir, comm)]).env("PATH", path).env("table", table).env("type", kind);
    let out = sh.output().expect("sh");
    assert!(out.status.success() && out.stderr.is_empty(), "{out:?}");
}

fn me() -> String {
    std::fs::read_to_string("/proc/self/comm").expect("comm")
}

/// A directory with the file of this process for one address, and with `iptables`.
fn redirected(port: u16) -> TmpDir {
    let dir = TmpDir::new("redirect");
    iptables(&dir);
    dir.file(FILE, file(std::process::id(), &ports(&[("192.168.1.1", port)])));
    dir
}

/// The table with the rules of [`redirected`].
fn whole(port: u16) -> Vec<String> {
    let rule = |p: &str| format!("-A {CHAIN} -p {p} -d 192.168.1.1 --dport 53 -j DNAT --to-destination :{port}");
    vec![jump(), format!("-N {CHAIN}"), rule("udp"), rule("tcp")]
}

#[test]
fn b96_the_hook_applies_the_file_of_a_live_module() {
    let dir = redirected(9);
    hook(&dir, &me(), "nat", "iptables");
    assert_eq!(dir.table(), whole(9));
    dir.calls();
    // Called again without a reset it leaves the chain alone: an empty one would
    // let queries past the module.
    hook(&dir, &me(), "nat", "iptables");
    assert_eq!(dir.calls(), ["-S PREROUTING"]);
    // The firmware takes the way in and leaves the chain, or puts its own first.
    for before in [vec![format!("-N {CHAIN}")], vec!["-A PREROUTING -j _NDM_DNAT".to_owned(), jump(), format!("-N {CHAIN}")]] {
        dir.leave(&before.iter().map(String::as_str).collect::<Vec<_>>());
        hook(&dir, &me(), "nat", "iptables");
        let ours: Vec<String> = dir.table().into_iter().filter(|l| !l.contains("_NDM_DNAT")).collect();
        assert_eq!((ours, dir.table()[0].clone()), (whole(9), jump()));
    }
}

#[test]
fn b96_the_hook_does_nothing_without_the_module_or_for_another_table() {
    let dir = redirected(9);
    hook(&dir, "awgm-mod-shoes", "nat", "iptables");
    hook(&dir, &me(), "filter", "iptables");
    hook(&dir, &me(), "nat", "ip6tables");
    // No process: a pid above the largest the kernel gives.
    dir.file(FILE, file(u32::MAX, &ports(&[("192.168.1.1", 9)])));
    hook(&dir, &me(), "nat", "iptables");
    std::fs::remove_file(dir.join(FILE)).expect("removed");
    hook(&dir, &me(), "nat", "iptables");
    assert_eq!(dir.calls(), Vec::<String>::new());
}

// B95, B96: the module changes its file while the hook is in the middle of the
// lines it has read. Mutation: the file not read again: red.
#[test]
fn b96_the_hook_ends_with_what_the_file_says_last() {
    let dir = redirected(9);
    dir.file("other", file(std::process::id(), &ports(&[("192.168.1.1", 10)])));
    dir.file("during", "mv \"$D/other\" \"$D/dns-redirect\"");
    hook(&dir, &me(), "nat", "iptables");
    assert_eq!(dir.table(), whole(10));

    let dir = redirected(9);
    dir.file("during", "rm \"$D/dns-redirect\"");
    hook(&dir, &me(), "nat", "iptables");
    assert_eq!(dir.table(), Vec::<String>::new());
}

/// Whether nobody listens there.
fn is_free(address: Ipv4Addr, port: u16) -> bool {
    std::net::UdpSocket::bind((address, port)).is_ok()
}

// B94: the sockets of before are open for as long as a rule may lead to them.
// Mutations: `Old` dropped at once; dropped with a chain that stays; the sockets
// closed with a chain that stays: red.
#[tokio::test]
async fn b94_sockets_live_as_long_as_the_rules_that_lead_to_them() {
    let dir = TmpDir::new("redirect");
    iptables(&dir);
    let mut redirect = Redirect::new(Handle::current(), dir.to_path_buf(), netfilter(&dir));
    let (one, two) = (Ipv4Addr::LOCALHOST, Ipv4Addr::new(127, 0, 0, 2));
    redirect.set(&[one].into()).await;
    assert_eq!((redirect.addresses(), redirect.trouble()), (vec![one], None));
    let rule = dir.table().pop().expect("a rule");
    let port: u16 = rule.rsplit(':').next().expect("a port").parse().expect("a number");

    // The removal is refused.
    dir.refuse("-X");
    redirect.clear().await.expect_err("refused");
    redirect.close();
    tokio::task::yield_now().await;
    assert!(!is_free(one, port));

    // The new address is refused too.
    dir.refuse("127.0.0.2\n-X");
    redirect.set(&[two].into()).await;
    redirect.close();
    tokio::task::yield_now().await;
    assert!(redirect.is_dirty() && redirect.addresses().is_empty());
    let Some(Trouble::Failed(why)) = redirect.trouble() else { panic!("no trouble") };
    assert!(why.starts_with("iptables -A AWGM_SHOES_DNS -p udp -d 127.0.0.2 "), "{why}");
    assert!(!is_free(one, port));

    dir.refuse("");
    redirect.clear().await.expect("removed");
    redirect.close();
    assert_eq!(dir.table(), Vec::<String>::new());
    within("closed sockets", async {
        while !is_free(one, port) {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(redirect.trouble(), None);
}

// B96, B98: what went wrong beside rules that stand is over with the next look at
// the same addresses, and `iptables` is not run for it. Mutation: nothing done for
// the same ports: red.
#[tokio::test]
async fn b98_trouble_beside_standing_rules_ends() {
    let dir = TmpDir::new("redirect");
    iptables(&dir);
    // No directory can be made there.
    dir.file("netfilter.d", "");
    let mut redirect = Redirect::new(Handle::current(), dir.to_path_buf(), netfilter(&dir));
    let one: BTreeSet<_> = [Ipv4Addr::LOCALHOST].into();
    redirect.set(&one).await;
    dir.calls();
    for _ in 0..2 {
        let Some(Trouble::Failed(why)) = redirect.trouble() else { panic!("no trouble") };
        assert!(why.contains(HOOK), "{why}");
        assert_eq!(redirect.addresses(), [Ipv4Addr::LOCALHOST]);
        redirect.set(&one).await;
    }
    std::fs::remove_file(dir.join("netfilter.d")).expect("removed");
    redirect.set(&one).await;
    assert_eq!(redirect.trouble(), None);
    assert!(dir.join("netfilter.d").join(HOOK).exists());

    std::fs::rename(dir.join("iptables"), dir.join("away")).expect("moved");
    redirect.set(&one).await;
    assert_eq!(redirect.trouble(), Some(&Trouble::NoIptables));
    std::fs::rename(dir.join("away"), dir.join("iptables")).expect("moved");
    redirect.set(&one).await;
    assert_eq!((redirect.trouble(), dir.calls()), (None, vec![]));
}

// B92: what `iptables` does not answer in time is a failure, and not the end of
// the module.
#[tokio::test(start_paused = true)]
async fn b98_a_silent_iptables_is_given_up() {
    let dir = TmpDir::new("redirect");
    dir.script("iptables", "exec sleep 600");
    let why = netfilter(&dir).clear().await.expect_err("no answer");
    assert_eq!(why, "iptables -S: no answer in 5 s");
}
