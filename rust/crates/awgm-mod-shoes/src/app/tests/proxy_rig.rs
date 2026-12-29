//! What the tests of the proxies share: requests, refusals, secrets.

use super::*;

pub(super) const UUID: &str = "11111111-2222-4333-8444-555555555555";

/// Nothing a source was given shows.
pub(super) fn hidden(shown: &str) {
    for secret in ["s3cret", UUID] {
        assert!(!shown.contains(secret), "{shown}");
    }
}

impl H {
    pub(super) async fn api(&self, method: &str, path: &str, body: Value) -> (u16, Value) {
        let body = if body.is_null() { String::new() } else { body.to_string() };
        let (status, answer) = self.call(method, &format!("/api/m/shoes/{path}"), &body).await;
        (status, answer)
    }

    /// The answer to a request that has to be taken.
    pub(super) async fn taken(&self, method: &str, path: &str, body: Value) -> Value {
        let (status, answer) = self.api(method, path, body).await;
        assert!((200..300).contains(&status), "{method} {path}: {status} {answer}");
        answer
    }

    /// A new proxy; its id.
    pub(super) async fn proxy(&self, title: &str) -> String {
        let made = self.taken("POST", "proxies", json!({"title": title})).await;
        made["id"].as_str().expect("an id").to_owned()
    }

    /// The path of a new source of `proxy`.
    pub(super) async fn source(&self, proxy: &str, body: Value) -> String {
        let made = self.taken("POST", &format!("proxies/{proxy}/sources"), body).await;
        let sid = made["sources"].as_array().expect("sources").last().expect("one")["id"].clone();
        format!("proxies/{proxy}/sources/{}", sid.as_str().expect("an id"))
    }

    /// The answer refuses with `status` and `code`, and quotes nothing.
    pub(super) async fn refused(&self, method: &str, path: &str, body: Value, status: u16, code: &str) -> Value {
        let before = self.data();
        let (got, answer) = self.api(method, path, body.clone()).await;
        assert_eq!((got, &answer["code"]), (status, &json!(code)), "{method} {path} {body} {answer}");
        hidden(&answer.to_string());
        assert_eq!(self.data(), before, "{method} {path} {body}");
        answer["details"].clone()
    }
}

/// The head and the body of the answer to a request that was only sent. Read
/// off the runtime: the module runs on it.
pub(super) async fn answer_of(mut client: UnixStream) -> String {
    tokio::task::spawn_blocking(move || {
        let mut answer = [0; 2048];
        let read = client.read(&mut answer).expect("an answer");
        String::from_utf8_lossy(&answer[..read]).into_owned()
    })
    .await
    .expect("read")
}

pub(super) async fn module() -> (H, Running) {
    let h = H::new().await;
    h.store(&model(json!({})));
    let m = h.started().await;
    (h, m)
}
