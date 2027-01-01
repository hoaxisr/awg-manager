//! B57 through the real binary: the removal hook, `awgm-mod-shoes uninstall`.

use awgm_devkit::rig::{Rig, exited};
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-mod-shoes");

// Mutation: the argument is ignored: the module starts and does not leave, red.
#[tokio::test]
async fn shoes_uninstall_real_binary() {
    let h = Rig::new("shoes-uninst", "shoes").await;
    let fake = &h.fake;
    let label = "AWG Manager shoes [awgm:shoes/tun]";
    let iface = json!({"id": "OpkgTun0", "type": "OpkgTun", "description": label, "state": "up",
                       "linkUp": true, "conf": "running", "address": "172.18.0.1", "kernel": "opkgtun0"});
    fake.rule("GET", "/ndms/interfaces", 200, json!([iface]));
    fake.rule("GET", "/ndms/rci/ip/route", 200, json!([]));
    fake.rule("GET", "/ndms/rci/ipv6/route", 200, json!([]));
    fake.rule("POST", "/ndms/write", 200, json!({"replies": []}));
    fake.rule("DELETE", "/ndms/interfaces", 204, Value::Null);
    let model = json!({"rules": [], "groups": [], "ruleSets": [], "rewrites": [],
        "dnsServers": [], "fallback": "direct",
        "fakeIp": {"enabled": false, "ipv4Range": "198.18.0.0/15", "ipv6Range": null}});
    let data = json!({"schema": 1, "model": model,
                      "owned": {"tun": "OpkgTun0", "routes": ["203.0.113.0/24"]}});
    std::fs::write(h.data(), data.to_string()).unwrap();
    let status = exited(h.command(BIN).arg("uninstall").spawn().unwrap()).await;
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(!h.sock().exists());
    assert_eq!(
        h.requests(),
        [
            "GET /ndms/interfaces",
            "GET /ndms/rci/ip/route",
            "GET /ndms/rci/ipv6/route",
            "POST /ndms/write",
            "GET /ndms/rci/ip/route",
            "DELETE /ndms/interfaces/OpkgTun0",
        ]
    );
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(h.data()).unwrap()).unwrap();
    assert_eq!(kept["owned"], json!({"tun": null, "routes": [], "ntp": []}));
}

// B57, B68: with a data file that cannot be read nothing says which time servers
// are the module's: the journal says that they may stay, and not that nothing
// does. Mutation: the usual last line: red.
#[tokio::test]
async fn b68_uninstall_without_the_record_says_what_may_stay() {
    let h = Rig::new("shoes-uninst-odd", "shoes").await;
    h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    std::fs::write(h.data(), "{").unwrap();
    let mut command = h.command(BIN);
    let out = tokio::task::spawn_blocking(move || command.arg("uninstall").output())
        .await
        .unwrap()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(said.contains("time servers"), "{said}");
    assert!(said.contains("89.109.251.21"), "{said}");
    assert!(!said.contains("nothing of the module is left"), "{said}");
}

// B96: `awgm-mod-shoes release`: nothing to take off, nothing asked of the core, 0.
// Mutation: the word is not known: the module starts and does not leave, red.
#[tokio::test]
async fn b96_release_real_binary() {
    let h = Rig::new("shoes-release", "shoes").await;
    let status = exited(h.command(BIN).arg("release").spawn().unwrap()).await;
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert_eq!(h.requests(), Vec::<String>::new());
    assert!(!h.sock().exists());
}
