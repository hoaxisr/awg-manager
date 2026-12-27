//! Файлы списков на диске (B56).

use super::*;

// B56: shoes is told to keep the lists beside the data file, and the files of
// a list that left the model are removed once shoes runs without it.
#[tokio::test]
async fn b56_files_of_a_removed_list_are_removed() {
    let mut h = H::holder().await;
    let list = json!({"tag": "ads", "url": "https://lists.example/a.srs", "format": "srs",
                      "updateInterval": null, "via": null});
    let with = model(json!({"ruleSets": [list], "ruleCacheDir": "shoes-rules",
                            "rules": [{"ruleSets": ["ads"], "target": "block"}]}));
    h.store(&with);
    let dir = h.path("data/shoes-rules");
    std::fs::create_dir(&dir).expect("made");
    let set = serde_json::from_value(list).expect("a list");
    let used = format!("{}.rules", crate::rulelist::identity(&set));
    let old = format!("{}.rules", "0".repeat(64));
    let sidecar = format!("{old}.shoes-update.lock");
    for name in [&used, &old, &sidecar, &"owner.lock".to_owned()] {
        std::fs::write(dir.join(name), "x").expect("written");
    }
    let m = h.started().await;
    h.serving().await;
    let line = format!("rule_cache_dir: \"{}\"", dir.display());
    assert!(h.yaml().contains(&line), "{}", h.yaml());
    assert!(dir.join(&used).exists() && dir.join("owner.lock").exists());
    assert!(!dir.join(&old).exists() && !dir.join(&sidecar).exists());
    h.settled(1).await;
    let none = model(json!({"ruleCacheDir": "shoes-rules"}));
    assert_eq!(h.put_model(&none).await.0, 204);
    h.settled(2).await;
    assert!(!dir.join(&used).exists());
    assert!(dir.join("owner.lock").exists());
    // Without a cache, which takes a restart, the module's directory goes whole.
    assert_eq!(h.put_model(&model(json!({}))).await.0, 204);
    h.settled(1).await;
    assert!(!dir.exists());
    assert_eq!(m.stop().await, exit::OK);
}

// B56: a disk without room for another copy runs shoes without the cache and
// says so. The copy that makes it so is a sparse file of 8 TiB.
#[tokio::test]
async fn b56_a_full_disk_runs_without_the_cache() {
    let mut h = H::holder().await;
    let mut with = one_rule();
    with["ruleCacheDir"] = json!("lists");
    h.store(&with);
    std::fs::create_dir(h.path("data/lists")).expect("made");
    let huge = std::fs::File::create(h.path("data/lists/huge")).expect("made");
    huge.set_len(1 << 43).expect("a sparse file");
    let m = h.started().await;
    let state = h.serving().await;
    assert_eq!(state["ruleCacheError"]["code"], "noSpace");
    assert_eq!(state["ruleCacheError"]["list"], Value::Null);
    let why = state["ruleCacheError"]["message"].as_str().expect("said");
    assert!(why.contains("not enough free space"), "{why}");
    assert!(!h.yaml().contains("rule_cache_dir"), "{}", h.yaml());
    // An event does not look again: the file is gone and nothing restarts.
    std::fs::remove_file(h.path("data/lists/huge")).expect("removed");
    h.events(1).await;
    assert_eq!(h.starts().len(), 1);
    // Another configuration does.
    with["rules"] = json!([]);
    assert_eq!(h.put_model(&with).await.0, 204);
    h.settled(2).await;
    assert_eq!(h.serving().await["ruleCacheError"], Value::Null);
    assert!(h.yaml().contains("rule_cache_dir"), "{}", h.yaml());
    assert_eq!(m.stop().await, exit::OK);
}

// B56: what shoes says it could not keep is in the state. Said on a reload: the
// lines of one are read in order, and the readiness of a start comes by another
// way than its lines (B58).
#[tokio::test]
async fn b56_a_list_not_kept_is_said() {
    let mut h = H::holder().await;
    std::fs::write(
        h.path("unsaved"),
        "Remote rule cache not saved for ads: No space left on device (os error 28); \
         validated rules remain available in memory\n",
    )
    .expect("written");
    let m = h.started().await;
    h.serving().await;
    assert_eq!(h.put_model(&one_rule()).await.0, 204);
    // One read of the start, two of the reload.
    h.settled(3).await;
    let state = h.get("state").await.1;
    assert_eq!(
        state["ruleCacheError"],
        json!({"code": "notSaved", "list": "ads",
               "message": "the rule list ads was not kept on disk: No space left on device (os error 28)"})
    );
    assert_eq!(m.stop().await, exit::OK);
}
