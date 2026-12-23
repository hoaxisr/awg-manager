//! B11, B39 through the real binary: SIGTERM ends the module with code 0, and
//! a shoes that ignores it is killed.

use std::io::Read;
use std::os::unix::fs::PermissionsExt;
use std::process::{Command, Stdio};
use std::time::Duration;

use awgm_devkit::{TmpDir, exit_within};
use awgm_proto::VERSION;
use awgm_proto::env as ev;
use awgm_proto::testkit::FakeCore;
use serde_json::json;

/// Ignores SIGTERM, and says on the FIFO `up` that it does.
const SHOES: &str = r#"#!/bin/sh
D=$(dirname "$0")/../..
case "$1" in
-V) echo 'shoes 0.3.8-awgm.3+gtest' ;;
check) ;;
*) trap '' TERM
   echo 'Servers ready'; printf 1 >"/dev/fd/$3"
   echo $$ > "$D/up"
   exec sleep 600 ;;
esac"#;

// Mutations: no SIGKILL: the module does not leave. No stop of shoes: it is
// still there afterwards.
#[tokio::test]
async fn shoes_sigterm_real_binary() {
    let d = TmpDir::new("shoes-term");
    std::fs::create_dir_all(d.join("mod/bin")).unwrap();
    std::fs::create_dir_all(d.join("run")).unwrap();
    std::fs::write(d.join("mod/bin/shoes"), SHOES).unwrap();
    std::fs::set_permissions(d.join("mod/bin/shoes"), PermissionsExt::from_mode(0o755)).unwrap();
    assert!(
        Command::new("mkfifo")
            .arg(d.join("up"))
            .status()
            .unwrap()
            .success()
    );
    let fake = FakeCore::start(&d.join("c.sock")).await;
    let held = json!({"group": "routing", "holder": "shoes"});
    fake.rule("GET", "/exclusive", 200, held);
    fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    let made = json!({"id": "OpkgTun0", "kernel": "opkgtun0"});
    fake.rule("POST", "/ndms/interfaces", 201, made);
    fake.rule("POST", "/ndms/write", 200, json!({"replies": []}));
    // No reader of stderr, as after the core has died.
    let (r, stderr) = std::io::pipe().unwrap();
    drop(r);
    let child = Command::new(env!("CARGO_BIN_EXE_awgm-mod-shoes"))
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .env(ev::CORE_SOCK, d.join("c.sock"))
        .env(ev::MODULE_SOCK, d.join("m.sock"))
        .env(ev::MODULE_DIR, d.join("mod"))
        .env(ev::DATA_FILE, d.join("shoes.json"))
        .env(ev::RUN_DIR, d.join("run"))
        .env(ev::CORE_VERSION, VERSION)
        .stdout(Stdio::null())
        .stderr(stderr)
        .spawn()
        .unwrap();
    let pid = child.id().to_string();
    let up = d.join("up");
    let shoes = tokio::task::spawn_blocking(move || {
        let mut text = String::new();
        std::fs::File::open(up)
            .unwrap()
            .read_to_string(&mut text)
            .unwrap();
        text.trim().to_owned()
    })
    .await
    .unwrap();
    let term = |args: &[&str]| Command::new("kill").args(args).status().unwrap();
    assert!(term(&["-TERM", &pid]).success());
    // The bound of the whole run: the core gives a module 5 s.
    let status = tokio::task::spawn_blocking(move || exit_within(child, Duration::from_secs(60)))
        .await
        .unwrap();
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(!term(&["-0", &shoes]).success(), "shoes still runs");
}
