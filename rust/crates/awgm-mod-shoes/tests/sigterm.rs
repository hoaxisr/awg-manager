//! B11, B39 through the real binary: SIGTERM ends the module with code 0, and
//! a shoes that ignores it is killed.

use std::io::Read;
use std::process::Command;

use awgm_devkit::rig::{Rig, exited, orphan};
use serde_json::json;

/// Ignores SIGTERM, and says on the FIFO `up` that it does.
const SHOES: &str = r#"D=$(dirname "$0")/../..
case "$1" in
-V) echo 'shoes 0.3.8-awgm.4+gtest' ;;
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
    let h = Rig::new("shoes-term", "shoes").await;
    let (d, fake) = (&h.d, &h.fake);
    std::fs::create_dir(d.join("run")).unwrap();
    d.script("mod/bin/shoes", SHOES);
    let up = d.fifo("up");
    let held = json!({"group": "routing", "holder": "shoes"});
    fake.rule("GET", "/exclusive", 200, held);
    fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    let made = json!({"id": "OpkgTun0", "kernel": "opkgtun0"});
    fake.rule("POST", "/ndms/interfaces", 201, made);
    fake.rule("POST", "/ndms/write", 200, json!({"replies": []}));
    let mut command = h.command(env!("CARGO_BIN_EXE_awgm-mod-shoes"));
    let child = orphan(command.env("PATH", "/usr/bin:/bin"));
    let pid = child.id().to_string();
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
    let status = exited(child).await;
    assert_eq!(status.code(), Some(0), "{status:?}");
    assert!(!term(&["-0", &shoes]).success(), "shoes still runs");
}
