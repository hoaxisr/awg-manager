//! Интерфейс модуля и состояние без права (B49, B50).

use super::*;

// B49: a FIRC that runs is said before an enable: from its lock, without
// taking the right or running `fircd`. Whoever holds the right, the core has
// the lock then, and it is not a FIRC.
#[tokio::test]
async fn b49_a_running_firc_is_said_without_the_right() {
    let h = H::new().await;
    fircd(&h, "exit 0");
    let m = h.started().await;
    let right = async || h.get("state").await.1["right"].clone();
    let free = json!({"held": false, "holder": null, "lock": null, "error": null});
    assert_eq!(right().await, free);
    let lock = std::fs::File::create(h.lock()).expect("made");
    assert_eq!(right().await, free);
    lock.lock().expect("a free lock");
    assert_eq!(
        right().await,
        json!({"held": false, "holder": null, "lock": "FIRC", "error": null})
    );
    for holder in ["shoes", "firc"] {
        let held = json!({"group": "routing", "holder": holder});
        h.fake.rule("GET", "/exclusive", 200, held);
        assert_eq!(
            right().await,
            json!({"held": holder == "shoes", "holder": holder, "lock": null, "error": null})
        );
    }
    let nobody = json!({"group": "routing"});
    h.fake.rule("GET", "/exclusive", 200, nobody);
    lock.unlock().expect("unlocked");
    assert_eq!(right().await, free);
    // What cannot be read is not a FIRC that does not run: a link to itself.
    std::fs::remove_file(h.lock()).expect("removed");
    std::os::unix::fs::symlink("fircd.lock", h.lock()).expect("made");
    let unread = right().await;
    assert_eq!((&unread["held"], &unread["lock"]), (&json!(false), &Value::Null));
    let why = unread["error"].as_str().expect("said");
    assert!(why.starts_with("the lock of FIRC was not read: "), "{why}");
    assert_eq!(h.count("POST /exclusive"), 0);
    assert_eq!(fircd_runs(&h), Vec::<String>::new());
    assert_eq!(m.stop().await, exit::OK);
}

// B50: an interface removed from outside is made again, with its routes, and
// shoes started on it.
#[tokio::test]
async fn b50_a_destroyed_interface_is_made_again() {
    let mut h = H::holder().await;
    let m = h.started().await;
    h.serving().await;
    h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "OpkgTun5".into(),
        hook: HookName::IfDestroyed,
    });
    h.fake.emit(CoreEvent::IfaceChanged {
        id: "OpkgTun0".into(),
        hook: HookName::IfDestroyed,
    });
    // Until the manager is done with it, the state is still that of before.
    h.events(1).await;
    h.serving().await;
    assert_eq!(h.starts().len(), 2);
    assert_eq!(h.count("POST /ndms/interfaces"), 2);
    assert_eq!(
        h.commands()
            .iter()
            .filter(|c| c["ip"]["route"]["auto"] == true)
            .count(),
        2
    );
    assert_eq!(m.stop().await, exit::OK);
}

// B50: the interface is the one the core's creation names, whatever its list
// says; what is recorded is removed even when the list does not have it, and an
// interface that is no longer the module's does not stop a disable.
#[tokio::test]
async fn b50_the_core_names_the_interface() {
    let mut h = H::holder().await;
    h.fake.rule(
        "POST",
        "/ndms/interfaces",
        409,
        json!({"code": "conflict", "message": "exists", "details": {"id": "OpkgTun4"}}),
    );
    let m = h.started().await;
    let state = h.serving().await;
    assert_eq!(
        state["interface"],
        json!({"id": "OpkgTun4", "kernel": "opkgtun4"})
    );
    assert_eq!(h.data()["owned"]["tun"], "OpkgTun4");
    h.fake.rule("GET", "/ndms/interfaces", 200, json!([]));
    h.fake.rule(
        "DELETE",
        "/ndms/interfaces",
        403,
        json!({"code": "not_owned", "message": "foreign"}),
    );
    assert_eq!(h.post("disable", json!({})).await, (204, Value::Null));
    assert_eq!(h.count("DELETE /ndms/interfaces/OpkgTun4"), 1);
    assert_eq!(h.count("DELETE /exclusive"), 1);
    assert_eq!(m.stop().await, exit::OK);
}
