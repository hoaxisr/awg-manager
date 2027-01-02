//! Why shoes ended, in its words (B104).

use super::*;

const WORDS: &str = "shoes: Could not validate config files [\"/r/shoes.yaml\"]: rule_cache_dir /r/open: \
                     destination directory must not be world-writable\n";

/// Starts a module whose shoes prints `said` and exits with 1, twice (B12), and
/// gives the message of the state it stays in.
async fn stays_stopped(h: &mut H, said: &str) -> (Running, String) {
    std::fs::write(h.path("fail"), said).expect("written");
    let m = h.started().await;
    let message = stopped(h).await;
    (m, message)
}

async fn stopped(h: &mut H) -> String {
    let state = h.state_where(|s| s["running"] == false && !s["lastError"].is_null()).await;
    assert_eq!(state["lastError"]["code"], "shoes.exited");
    state["lastError"]["message"].as_str().expect("a message").to_owned()
}

// B104. Mutations: the words not added to the message; those of an earlier run
// said again; the prefix of shoes kept: red.
#[tokio::test]
async fn b104_the_state_tells_why_shoes_ended() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let (m, message) = stays_stopped(&mut h, WORDS).await;
    assert_eq!(
        message,
        "shoes exited again (exit status: 1) and stays stopped: Could not validate config files \
         [\"/r/shoes.yaml\"]: rule_cache_dir /r/open: destination directory must not be world-writable"
    );
    // The next one says nothing of its end.
    std::fs::write(h.path("fail"), "Servers ready\n").expect("written");
    assert_eq!(h.post("enable", json!({})).await.0, 204);
    h.started_in_all(4).await;
    assert_eq!(stopped(&mut h).await, "shoes exited again (exit status: 1) and stays stopped");
    assert_eq!(m.stop().await, exit::OK);
}

// B104, B12. Mutation: the words left out while the new run is on its way: red.
#[tokio::test]
async fn b104_a_restarted_shoes_has_the_reason_too() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    std::fs::write(h.path("fail"), WORDS).expect("written");
    std::fs::write(h.path("slow"), "").expect("written");
    // The stand-in fails up to the ninth start.
    std::fs::write(h.path("starts"), "0\n".repeat(8)).expect("written");
    let m = h.started().await;
    let state = h.state_where(|s| !s["lastError"].is_null()).await;
    let message = state["lastError"]["message"].as_str().expect("a message");
    assert!(message.starts_with("shoes exited (exit status: 1) and was started again: Could not"), "{message}");
    std::fs::remove_file(h.path("slow")).expect("removed");
    assert_eq!(h.serving().await["lastError"], Value::Null);
    assert_eq!(m.stop().await, exit::OK);
}

// B104, B87. Mutation: the DNS servers not given to what hides: red.
#[tokio::test]
async fn b104_the_words_name_no_secret() {
    let mut h = H::holder().await;
    let node = json!({"name": "n", "item": {"link": "trojan://s3cretpass@node.example:443"}});
    let proxy = json!({"id": "p1", "title": "t", "enabled": true, "pick": "manual", "uplink": null,
        "disabled": [], "sources": [{"id": "s1", "subscription": null, "nodes": [node]}], "chosen": null});
    h.store_proxies(&model(json!({"dnsServers": ["https://dns.example/personal-id"]})), &[proxy], json!({}));
    let said = "shoes: node.example s3cretpass invalid DNS URL 'https://dns.example/personal-id': no\n";
    let (m, message) = stays_stopped(&mut h, said).await;
    assert!(message.contains("*** invalid DNS URL 'https://dns.example': no"), "{message}");
    for private in ["node.example", "s3cretpass", "personal-id"] {
        assert!(!message.contains(private), "{message}");
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B104. Mutation: a level printed as another: red.
#[test]
fn b104_the_journal_keeps_the_level() {
    let (tx, rx) = std::sync::mpsc::channel();
    let host = manager::test_host(tx, &[]);
    awgm_proto::log::take_lines();
    let lines = ["E shoes: shoes: no", "W shoes: [t WARN a] slow", "I shoes: Servers ready", "E shoes: [t ERROR a] refused"];
    lines.iter().for_each(|line| host.log(line));
    assert_eq!(awgm_proto::log::take_lines(), lines);
    let said: Vec<_> = rx.try_iter().collect();
    assert!(matches!(&said[..], [manager::Msg::LastWords(words)] if words == "no"));
}
