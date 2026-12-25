//! B57 through the real binary: the removal hook, `awgm-mod-shoes uninstall`.

use std::process::{Command, Stdio};
use std::time::Duration;

use awgm_devkit::{TmpDir, exit_within};
use awgm_proto::VERSION;
use awgm_proto::env as ev;
use awgm_proto::testkit::FakeCore;
use serde_json::{Value, json};

fn uninstall(d: &TmpDir) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_awgm-mod-shoes"));
    command
        .arg("uninstall")
        .env_clear()
        .env(ev::CORE_SOCK, d.join("c.sock"))
        .env(ev::MODULE_SOCK, d.join("m.sock"))
        .env(ev::MODULE_DIR, d.join("mod"))
        .env(ev::DATA_FILE, d.join("shoes.json"))
        .env(ev::RUN_DIR, d.join("run"))
        .env(ev::CORE_VERSION, VERSION)
        .stdin(Stdio::null());
    command
}

// Mutation: the argument is ignored: the module starts and does not leave, red.
#[tokio::test]
async fn shoes_uninstall_real_binary() {
    let d = TmpDir::new("shoes-uninst");
    let fake = FakeCore::start(&d.join("c.sock")).await;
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
    let file = d.join("shoes.json");
    std::fs::write(&file, data.to_string()).unwrap();
    let child = uninstall(&d).spawn().unwrap();
    // The bound is that of the hook in the core.
    let status = tokio::task::spawn_blocking(move || exit_within(child, Duration::from_secs(60)))
        .await
        .unwrap();
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(!d.join("m.sock").exists());
    let requests: Vec<String> = fake
        .requests()
        .iter()
        .map(|r| format!("{} {}", r.method, r.path))
        .collect();
    assert_eq!(
        requests,
        [
            "GET /ndms/interfaces",
            "GET /ndms/rci/ip/route",
            "GET /ndms/rci/ipv6/route",
            "POST /ndms/write",
            "DELETE /ndms/interfaces/OpkgTun0",
        ]
    );
    let kept: Value = serde_json::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
    assert_eq!(kept["owned"], json!({"tun": null, "routes": [], "ntp": []}));
}

// B57, B68: with a data file that cannot be read nothing says which time servers
// are the module's: the journal says that they may stay, and not that nothing
// does. Mutation: the usual last line: red.
#[tokio::test]
async fn b68_uninstall_without_the_record_says_what_may_stay() {
    let d = TmpDir::new("shoes-uninst-odd");
    let fake = FakeCore::start(&d.join("c.sock")).await;
    fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    std::fs::write(d.join("shoes.json"), "{").unwrap();
    let mut command = uninstall(&d);
    let out = tokio::task::spawn_blocking(move || command.output())
        .await
        .unwrap()
        .unwrap();
    let said = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(0), "{said}");
    assert!(said.contains("time servers"), "{said}");
    assert!(said.contains("89.109.251.21"), "{said}");
    assert!(!said.contains("nothing of the module is left"), "{said}");
}
