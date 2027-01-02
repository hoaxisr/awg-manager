//! Что у работающего shoes не так с его слов: DNS и копии списков (B56, B102).

use super::card::{cards, quiet};
use super::*;

const SILENT: &str = r#"{"dns": [{"name": "awgm-dns", "error": "timed_out"}]}"#;

impl H {
    /// The state once `wanted` holds of it: shoes tells in its own time.
    async fn told(&mut self, wanted: impl Fn(&Value) -> bool) -> Value {
        loop {
            let state = self.get("state").await.1;
            if wanted(&state) {
                return state;
            }
            self.changed().await;
        }
    }

    async fn silent(&mut self) -> Value {
        self.told(|s| s["silentDns"] != json!([])).await["silentDns"].clone()
    }

    async fn answering(&mut self) {
        self.told(|s| s["silentDns"] == json!([])).await;
    }

    /// The streams of the health opened so far.
    fn asked_for_health(&self) -> usize {
        self.controller.try_iter().filter(|(r, _)| r == "GET /shoes/health").count()
    }

    /// Serves with silent DNS servers from the first notice on.
    async fn with_silent_dns() -> (H, Running) {
        let mut h = H::holder().await;
        h.store(&one_rule());
        h.healthy(&serde_json::from_str(SILENT).expect("json"));
        let m = h.started().await;
        h.serving().await;
        h.silent().await;
        (h, m)
    }

    /// Ends the open streams of the health from the side of shoes.
    fn deafen(&self) {
        for stream in self.health.lock().expect("no panic").drain(..) {
            stream.shutdown(std::net::Shutdown::Both).expect("closed");
        }
    }
}

// B102: the groups the module wrote are said with the word of shoes, in the state
// and on the card, without a rule list in the model; what is unknown in a notice
// breaks nothing. Over, nothing is said. Mutations: a foreign group shown; the
// health followed with the lists only; the card not published: red.
#[tokio::test]
async fn b102_silent_dns_is_said_until_it_answers() {
    let mut h = H::holder().await;
    h.store(&one_rule());
    let m = h.started().await;
    assert_eq!(h.serving().await["silentDns"], json!([]));
    let mut posted = h.rig.hits("POST", "/events");
    // The start still tells of itself.
    quiet(&mut posted).await;
    h.healthy(&json!({
        "dns": [{"name": "__inline_dns_0", "error": "other"}, {"name": "awgm-judge", "error": "a_new_word"},
                {"name": "awgm-dns", "error": "connection_refused", "since": 7}],
        "probes": [{"name": "x"}]
    }));
    assert_eq!(
        h.silent().await,
        json!([{"servers": "model", "cause": "connection_refused"}, {"servers": "router", "cause": "a_new_word"}])
    );
    assert_eq!(cards(&quiet(&mut posted).await), 1);
    let status = h.get("card").await.1["rows"][0].clone();
    assert_eq!((&status["value"]["ru"], &status["tone"]), (&json!("DNS не отвечает"), &json!("warn")));
    h.healthy(&json!({"dns": [], "ruleCache": []}));
    h.answering().await;
    assert_eq!(h.get("card").await.1["rows"][0]["tone"], "ok");
    assert_eq!(m.stop().await, exit::OK);
}

// B56, B102: a list shoes could not keep is in the state while that is so.
// Mutation: a notice without lists not taken: red.
#[tokio::test]
async fn b56_a_list_not_kept_is_said_until_it_is() {
    let mut h = H::holder().await;
    h.healthy(&json!({"ruleCache": [{"name": "ads", "error": "permission_denied"}]}));
    let m = h.started().await;
    let state = h.told(|s| !s["ruleCacheError"].is_null()).await;
    assert_eq!(
        state["ruleCacheError"],
        json!({"code": "notSaved", "list": "ads",
               "message": "the rule list ads was not kept on disk: permission_denied"})
    );
    h.healthy(&json!({"ruleCache": []}));
    h.told(|s| s["ruleCacheError"].is_null()).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B102: a lost stream is opened once more at once, and its first notice is the
// state; lost again, it waits for a reason to converge, and nothing is said
// meanwhile. Mutations: opened on and on; not opened at once; the old state kept:
// red.
#[tokio::test]
async fn b102_a_lost_stream_is_opened_once_more_and_then_on_a_reason() {
    let (mut h, m) = H::with_silent_dns().await;
    h.events(1).await;
    h.asked_for_health();
    // The stream is opened again before the module is told of its end.
    std::fs::write(h.path("health"), "{}").expect("written");
    h.deafen();
    h.answering().await;
    h.heard().await;
    assert_eq!(h.asked_for_health(), 1);

    h.healthy(&serde_json::from_str(SILENT).expect("json"));
    h.silent().await;
    std::fs::write(h.path("deaf"), "").expect("written");
    h.deafen();
    h.answering().await;
    // One try, which is refused, and no other without a reason.
    assert_eq!(h.get("state").await.0, 200);
    assert_eq!(h.asked_for_health(), 1);
    std::fs::remove_file(h.path("deaf")).expect("removed");
    h.events(1).await;
    h.silent().await;
    assert_eq!(h.asked_for_health(), 1);

    // One that ends each time after the same notice is opened once more only.
    h.deafen();
    within("a new stream", async {
        while h.health.lock().expect("no panic").is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    h.deafen();
    h.answering().await;
    assert_eq!(h.asked_for_health(), 1);
    assert_eq!(h.starts().len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B102: what the shoes before said is not said of the next one, which tells its
// own. Mutation: the state kept over a restart: red.
#[tokio::test]
async fn b102_a_restart_forgets_the_health() {
    let (mut h, m) = H::with_silent_dns().await;
    std::fs::write(h.path("slow"), "").expect("written");
    std::fs::write(h.path("health"), r#"{"dns": [{"name": "awgm-dns", "error": "host_unreachable"}]}"#).expect("written");
    h.signal(libc::SIGKILL);
    h.slowed().await;
    let state = h.told(|s| s["starting"] == true).await;
    assert_eq!(state["silentDns"], json!([]));
    std::fs::remove_file(h.path("slow")).expect("removed");
    assert_eq!(h.silent().await, json!([{"servers": "model", "cause": "host_unreachable"}]));
    assert_eq!(m.stop().await, exit::OK);
}
