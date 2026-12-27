//! Уборка перед удалением модуля (B56, B57).

use super::*;

fn fill(dir: &std::path::Path, names: &[&str]) {
    std::fs::create_dir_all(dir).expect("made");
    for name in names {
        std::fs::write(dir.join(name), "x").expect("written");
    }
}

// B57: the routes, the interface and the lists go; the right and the events of
// the core are not touched; a second run has nothing to do.
#[tokio::test]
async fn b57_uninstall_removes_what_is_outside_the_module() {
    let h = H::holder().await;
    let used = installed(&h, json!("shoes-rules"));
    let dir = h.path("data/shoes-rules");
    fill(&dir, &[&used, "owner.lock"]);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert!(!dir.exists());
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
    let commands = h.commands();
    assert_eq!(commands.len(), 1, "{commands:?}");
    assert_eq!(commands[0]["ip"]["route"]["no"], true);
    assert_eq!(h.data()["owned"], json!({"tun": null, "routes": [], "ntp": []}));

    h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    assert_eq!(uninstall(&h).await, exit::OK);
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
    assert_eq!(h.commands().len(), 1);
    let requests = h.requests();
    assert!(
        requests.iter().all(|r| r.contains(" /ndms/")),
        "{requests:?}"
    );
}

// B57: each batch of removed routes leaves the record at once, so a cleanup
// that was cut short goes on where it stopped.
#[tokio::test]
async fn b57_a_cut_short_uninstall_goes_on_where_it_stopped() {
    let h = H::holder().await;
    installed(&h, Value::Null);
    let routes: Vec<String> = (0..250).map(|i| format!("192.0.2.{i}/32")).collect();
    let mut data = h.data();
    data["owned"]["routes"] = json!(routes);
    std::fs::write(h.path("data/shoes.json"), data.to_string()).expect("written");
    let writes = std::sync::atomic::AtomicUsize::new(0);
    let fake = h.fake.clone();
    // The second batch fails, and the interface stays.
    h.fake.on("POST", "/ndms/write", move |_| {
        if writes.fetch_add(1, std::sync::atomic::Ordering::SeqCst) == 1 {
            fake.rule(
                "POST",
                "/ndms/write",
                504,
                json!({"code": "x", "message": "x"}),
            );
        }
    });
    let busy = json!({"code": "x", "message": "x"});
    h.fake.rule("DELETE", "/ndms/interfaces", 504, busy);
    assert_eq!(uninstall(&h).await, 1);
    assert_eq!(h.data()["owned"]["routes"], json!(routes[100..]));

    h.fake
        .rule("POST", "/ndms/write", 200, json!({"replies": []}));
    h.fake.rule("DELETE", "/ndms/interfaces", 204, Value::Null);
    let before = h.commands().len();
    assert_eq!(uninstall(&h).await, exit::OK);
    let left = &h.commands()[before..];
    assert_eq!(left.len(), 150);
    assert_eq!(left[0]["ip"]["route"]["network"], "192.0.2.100");
    assert_eq!(h.data()["owned"], json!({"tun": null, "routes": [], "ntp": []}));
}

// B56: a directory the model names inside the module's own one is in use, and
// only what shoes left above it goes.
#[tokio::test]
async fn b56_a_directory_inside_the_modules_own_one_stays() {
    let mut h = H::holder().await;
    let mut with = one_rule();
    with["ruleCacheDir"] = json!("shoes-rules/mine");
    h.store(&with);
    let own = h.path("data/shoes-rules");
    let old = format!("{}.rules", "0".repeat(64));
    fill(&own, &[&old, "owner.lock"]);
    fill(&own.join("mine"), &["owner.lock", "notes.txt"]);
    let m = h.started().await;
    h.serving().await;
    assert!(!own.join(&old).exists());
    assert!(own.join("mine/owner.lock").exists() && own.join("mine/notes.txt").exists());
    h.settled(1).await;
    // Without a cache the named directory is left as it is.
    assert_eq!(h.put_model(&model(json!({}))).await.0, 204);
    h.settled(1).await;
    assert!(!own.join("owner.lock").exists());
    assert!(own.join("mine/owner.lock").exists() && own.join("mine/notes.txt").exists());
    assert_eq!(m.stop().await, exit::OK);
}

// B57: the same at uninstall: of the named directory only the model's lists go.
#[tokio::test]
async fn b57_a_named_directory_inside_the_default_one_keeps_the_rest() {
    let h = H::new().await;
    let own = h.path("data/shoes-rules");
    let used = installed(&h, json!("shoes-rules/mine"));
    let old = format!("{}.rules", "0".repeat(64));
    fill(&own, &[&old, "owner.lock"]);
    fill(&own.join("mine"), &[&used, "notes.txt"]);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert!(!own.join(&old).exists() && !own.join("mine").join(&used).exists());
    assert!(own.join("mine/notes.txt").exists());
}

// B57: of a directory the user named, only the files of the model's lists go.
#[tokio::test]
async fn b57_a_named_directory_keeps_what_is_not_the_models() {
    let h = H::new().await;
    let dir = h.path("lists");
    let used = installed(&h, json!(dir.to_str().expect("text")));
    let other = format!("{}.rules", "0".repeat(64));
    fill(&dir, &[&used, &other, "owner.lock", "notes.txt"]);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert!(!dir.join(&used).exists());
    for kept in [other.as_str(), "owner.lock", "notes.txt"] {
        assert!(dir.join(kept).exists(), "{kept}");
    }
}

// B57: what cannot be removed is a failure, and the rest still goes. The next
// run finishes.
#[tokio::test]
async fn b57_what_is_left_is_a_failure() {
    let h = H::new().await;
    let used = installed(&h, json!("shoes-rules"));
    let dir = h.path("data/shoes-rules");
    fill(&dir, &[&used]);
    let no = json!({"code": "ndms_rejected", "message": "no"});
    h.fake.rule("DELETE", "/ndms/interfaces", 502, no.clone());
    assert_eq!(uninstall(&h).await, 1);
    assert!(!dir.exists());
    assert_eq!(h.data()["owned"]["tun"], "OpkgTun0");
    h.fake.rule("DELETE", "/ndms/interfaces", 204, Value::Null);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert_eq!(h.data()["owned"]["tun"], Value::Null);

    // The list of interfaces cannot be read.
    h.fake.rule("GET", "/ndms/interfaces", 502, no.clone());
    assert_eq!(uninstall(&h).await, 1);

    // Routes of an interface that is not the module's any more.
    installed(&h, json!(null));
    h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    h.fake.rule("POST", "/ndms/write", 502, no);
    assert_eq!(uninstall(&h).await, 1);
}

// B57: a data file that cannot be read does not keep the module installed: the
// interface has the label and the default directory its name.
#[tokio::test]
async fn b57_a_broken_data_file_still_cleans() {
    let h = H::new().await;
    installed(&h, json!("shoes-rules"));
    std::fs::write(h.path("data/shoes.json"), "{").expect("written");
    let dir = h.path("data/shoes-rules");
    fill(&dir, &["owner.lock"]);
    assert_eq!(uninstall(&h).await, exit::OK);
    assert!(!dir.exists());
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun0"), 1);
    assert_eq!(
        std::fs::read(h.path("data/shoes.json")).expect("a file"),
        b"{"
    );
}
