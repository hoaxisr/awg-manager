use std::collections::BTreeSet;
use std::net::Ipv4Addr;
use std::process::Command;

use awgm_devkit::{TmpDir, within};
use awgm_proto::log;
use awgm_proto::ndms::IfaceOut;
use awgm_proto::testkit::iface;
use tokio::runtime::Handle;

use super::plan::*;
use super::script::{FILE, HOOK, file, script};
use super::stand_in::{Calls, LEFT, iptables, netfilter};
use super::{Redirect, Trouble};
use crate::dnsproxy::serve::Shoes;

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
        IfaceOut { global: true, ..iface("Bridge4", "Bridge", "", "100.64.0.7", "") },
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

/// `sh` of this machine and, where there is one, that of the router.
fn shells() -> Vec<Vec<&'static str>> {
    let busybox = ["/bin/busybox", "/usr/bin/busybox", "/usr/lib/initcpio/busybox"];
    let busybox = busybox.into_iter().find(|path| std::path::Path::new(path).exists());
    [Some(vec!["/bin/sh"]), busybox.map(|path| vec![path, "sh"])].into_iter().flatten().collect()
}

/// Runs the hook as the firmware does, for the module with this `comm`.
fn hook(shell: &[&str], dir: &TmpDir, comm: &str, table: &str, kind: &str) {
    let path = format!("{}:{}", dir.display(), std::env::var("PATH").expect("a path"));
    let mut sh = Command::new(shell[0]);
    sh.args(&shell[1..]).args(["-c", &script(dir, comm)]).env("PATH", path).env("table", table).env("type", kind);
    let out = sh.output().expect("sh");
    assert!(out.status.success() && out.stderr.is_empty(), "{shell:?}: {out:?}");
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

/// The hook for a table that was reset, in each shell.
fn reset(dir: &TmpDir, shell: &[&str]) {
    hook(shell, dir, &me(), "nat", "iptables");
}

// B96. Mutations: a chain that is whole filled again; one that lacks a rule taken
// for whole: red.
#[test]
fn b96_the_hook_applies_the_file_of_a_live_module() {
    for shell in shells() {
        let dir = redirected(9);
        reset(&dir, &shell);
        assert_eq!(dir.table(), whole(9));
        dir.calls();
        // Called again without a reset it leaves the chain alone: an empty one would
        // let queries past the module.
        reset(&dir, &shell);
        let checks = whole(9).into_iter().skip(2).map(|rule| rule.replacen("-A", "-C", 1));
        assert_eq!(dir.calls(), std::iter::once("-S PREROUTING".to_owned()).chain(checks).collect::<Vec<_>>());
        let (chain, foreign) = (format!("-N {CHAIN}"), "-A PREROUTING -j _NDM_DNAT".to_owned());
        for before in [
            // The firmware takes the way in and leaves the chain.
            vec![chain.clone()],
            // It puts its own first.
            [vec![foreign], whole(9)].concat(),
            // The chain is entered and has no rule, or not all of them.
            vec![jump(), chain.clone()],
            whole(9)[..3].to_vec(),
        ] {
            dir.leave(&before.iter().map(String::as_str).collect::<Vec<_>>());
            reset(&dir, &shell);
            let ours: Vec<String> = dir.table().into_iter().filter(|l| !l.contains("_NDM_DNAT")).collect();
            assert_eq!((ours, dir.table()[0].clone()), (whole(9), jump()), "{shell:?} {before:?}");
        }
    }
}

#[test]
fn b96_the_hook_does_nothing_without_the_module_or_for_another_table() {
    for shell in shells() {
        let dir = redirected(9);
        hook(&shell, &dir, "awgm-mod-shoes", "nat", "iptables");
        hook(&shell, &dir, &me(), "filter", "iptables");
        hook(&shell, &dir, &me(), "nat", "ip6tables");
        // No process: a pid above the largest the kernel gives.
        dir.file(FILE, file(u32::MAX, &ports(&[("192.168.1.1", 9)])));
        reset(&dir, &shell);
        std::fs::remove_file(dir.join(FILE)).expect("removed");
        reset(&dir, &shell);
        assert_eq!(dir.calls(), Vec::<String>::new());
    }
}

// B95, B96: the module changes its file while the hook is in the middle of the
// lines it has read. Mutations: the file not read again after the lines; not read
// again after the removal: red.
#[test]
fn b96_the_hook_ends_with_what_the_file_says_last() {
    for shell in shells() {
        let dir = redirected(9);
        dir.file("other", file(std::process::id(), &ports(&[("192.168.1.1", 10)])));
        dir.file("during-I", "mv \"$D/other\" \"$D/dns-redirect\"");
        reset(&dir, &shell);
        assert_eq!(dir.table(), whole(10));

        let dir = redirected(9);
        dir.file("during-I", "rm \"$D/dns-redirect\"");
        reset(&dir, &shell);
        assert_eq!(dir.table(), Vec::<String>::new());

        // It takes its rules off, and sets them again while the hook removes them.
        let dir = redirected(9);
        dir.file("ours", whole(9).join("\n") + "\n");
        dir.file("during-I", "mv \"$D/dns-redirect\" \"$D/spare\"; mv \"$D/again\" \"$D/during-F\"");
        dir.file("again", "mv \"$D/spare\" \"$D/dns-redirect\"; cp \"$D/ours\" \"$T\"");
        reset(&dir, &shell);
        assert_eq!(dir.table(), whole(9), "{shell:?}");
    }
}

// B96. Mutation: the lines run once: red.
#[test]
fn b96_the_hook_runs_refused_lines_once_more() {
    for shell in shells() {
        let dir = redirected(9);
        dir.file("during-A", "exit 4");
        reset(&dir, &shell);
        assert_eq!(dir.table(), whole(9));
        // What is refused for good does not keep it busy.
        dir.leave(&[]);
        dir.refuse("-A");
        reset(&dir, &shell);
        assert_eq!(dir.table(), [format!("-N {CHAIN}")]);
    }
}

/// A redirect whose runs that are late nobody hears of.
fn redirect(dir: &TmpDir) -> Redirect {
    iptables(dir);
    Redirect::new(Handle::current(), dir.to_path_buf(), netfilter(dir), |_| {})
}

/// One address, in a set.
fn only(address: Ipv4Addr) -> BTreeSet<Ipv4Addr> {
    [address].into()
}

const ONE: Ipv4Addr = Ipv4Addr::LOCALHOST;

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
    let mut redirect = redirect(&dir);
    let (one, two) = (ONE, Ipv4Addr::new(127, 0, 0, 2));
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
    assert!(redirect.may_stand() && redirect.addresses().is_empty());
    let Some(Trouble::Failed(why)) = redirect.trouble() else { panic!("no trouble") };
    assert!(why.starts_with("iptables -A AWGM_SHOES_DNS -p udp -d 127.0.0.2 "), "{why}");
    assert!(why.contains("; the DNS rules stay on the router: iptables -X "), "{why}");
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
    // No directory can be made there.
    dir.file("netfilter.d", "");
    let mut redirect = redirect(&dir);
    let one = only(ONE);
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

// B94, B96: the hook reads the file whenever it likes, so the file is there before
// the first line of the chain and gone before the first of the removal. The hook
// itself is there before the rules: a reset right after them has nothing else to set
// them again. Mutations: either of the three after the table: red.
#[tokio::test]
async fn b96_the_file_goes_ahead_of_the_table() {
    let dir = TmpDir::new("redirect");
    let mut redirect = redirect(&dir);
    dir.file("during-N", "[ -f \"$D/dns-redirect\" ] && ls \"$D/netfilter.d\" >> \"$D/seen\"");
    redirect.set(&only(ONE)).await;
    dir.file("during-S", "[ -f \"$D/dns-redirect\" ] || echo gone >> \"$D/seen\"");
    redirect.clear().await.expect("removed");
    assert_eq!(std::fs::read_to_string(dir.join("seen")).expect("seen"), format!("{HOOK}\ngone\n"));
}

// B94, B96: what the hook or the firmware does in the middle of the lines, once, is
// no failure. Mutations: the set run once; the removal run once: red.
#[tokio::test]
async fn b96_lines_that_were_disturbed_run_once_more() {
    let dir = TmpDir::new("redirect");
    let mut redirect = redirect(&dir);
    // A reset; and a kernel that is busy.
    for during in [": > \"$T\"", "exit 4"] {
        dir.file("during-I", during);
        redirect.set(&only(ONE)).await;
        assert_eq!((redirect.trouble(), dir.table().len()), (None, 4), "{during}");
        dir.file("during-X", "echo \"-A AWGM_SHOES_DNS -j RETURN\" >> \"$T\"");
        redirect.clear().await.expect("removed");
        assert_eq!(dir.table(), Vec::<String>::new());
    }
}

// B94. Mutations: the run not compared; the same after it is ready: red.
#[tokio::test]
async fn b94_only_the_run_that_is_starting_can_be_late() {
    let dir = TmpDir::new("redirect");
    let mut redirect = redirect(&dir);
    redirect.tell(Shoes::Ready);
    redirect.set(&only(ONE)).await;
    redirect.unserved(Shoes::Starting(1)).await;
    redirect.tell(Shoes::Starting(2));
    redirect.unserved(Shoes::Starting(1)).await;
    assert_eq!((redirect.addresses(), redirect.trouble()), (vec![ONE], None));
    redirect.unserved(Shoes::Starting(2)).await;
    assert_eq!((dir.table(), redirect.trouble()), (vec![], Some(&Trouble::SlowStart)));
}

// B98: without `iptables` the rules this process has set are still there; of an
// earlier run nothing is known, which is said once and is no trouble; they are looked for
// when it comes. Mutations: taken for removed, either of the two; said every time: red.
#[tokio::test]
async fn b98_rules_do_not_go_with_iptables() {
    let dir = TmpDir::new("redirect");
    let mut redirect = redirect(&dir);
    let away = || std::fs::rename(dir.join("iptables"), dir.join("away")).expect("moved");
    dir.leave(&LEFT);
    away();
    log::take_lines();
    for _ in 0..2 {
        redirect.clear().await.expect("nothing known");
        redirect.retry().await;
    }
    redirect.set(&only(ONE)).await;
    assert_eq!((redirect.may_stand(), redirect.trouble()), (false, Some(&Trouble::NoIptables)));
    let said = log::take_lines();
    assert!(said.len() == 1 && said[0].starts_with("W there is no iptables: "), "{said:?}");
    iptables(&dir);
    redirect.retry().await;
    assert_eq!(dir.table(), ["-A PREROUTING -j _NDM_DNAT"]);
    dir.calls();
    redirect.retry().await;
    assert_eq!(dir.calls(), Vec::<String>::new());
    dir.leave(&[]);
    redirect.set(&only(ONE)).await;
    away();
    let why = redirect.clear().await.expect_err("they are there");
    assert!(why.starts_with("the DNS rules stay on the router: iptables -S: "), "{why}");
    redirect.set(&only(ONE)).await;
    assert_eq!(redirect.trouble(), Some(&Trouble::Failed(why)));
    assert!(redirect.may_stand());
    iptables(&dir);
    redirect.retry().await;
    assert_eq!((redirect.may_stand(), redirect.trouble(), dir.table()), (false, None, vec![]));
}

// B92: what `iptables` does not answer in time is a failure, and not the end of
// the module.
#[tokio::test(start_paused = true)]
async fn b98_a_silent_iptables_is_given_up() {
    let dir = TmpDir::new("redirect");
    dir.script("iptables", "exec sleep 600");
    let why = netfilter(&dir).clear().await.expect_err("no answer");
    assert_eq!(why, "iptables -S: no answer in 5 s");
    // Nobody comes after `release`, which has 60 s.
    let start = tokio::time::Instant::now();
    assert_eq!(crate::release(netfilter(&dir)).await, 1);
    assert_eq!(start.elapsed().as_secs(), 50);
}

// B95: neither is the whole set tried after a change that had no answer: the manager
// waits 5 s for the change and 5 for the removal. Mutation: tried: 15 s, red.
#[tokio::test]
async fn b95_a_silent_iptables_is_not_asked_for_the_whole_set() {
    let dir = TmpDir::new("redirect");
    let mut redirect = redirect(&dir);
    redirect.set(&only(ONE)).await;
    dir.script("iptables", "exec sleep 600");
    tokio::time::pause();
    let start = tokio::time::Instant::now();
    redirect.set(&only(Ipv4Addr::new(127, 0, 0, 2))).await;
    assert_eq!(start.elapsed().as_secs(), 10);
    assert!(redirect.may_stand());
}
