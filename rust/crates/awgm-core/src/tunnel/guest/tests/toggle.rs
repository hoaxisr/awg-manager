//! Переключатель: запрос модулю и его ответ.

use super::*;
use crate::testutil::status_text;

// Мутации: память меняется по 2xx; ответ модуля — своим кодом; путь или тело не те; запрос мимо проверки id.
#[tokio::test]
async fn guest_toggle_is_passed_to_module() {
    let mut x = gx().await;
    x.ready().await;
    x.lists(json!([one("de-1", "Германия", "running", Value::Null)]));
    x.read().await;
    x.request().await;
    let was = x.views().await;
    let id = |s: &str| s.parse::<GuestTunnelId>().unwrap();
    let refusal = json!({"code": "conflict", "message": "занято"}).to_string();
    for (said, got) in [((202, "{}"), (204, "")), ((409, refusal.as_str()), (409, refusal.as_str()))] {
        x.answers(said.0, said.1);
        let (s, text) = status_text(x.g.set_enabled(&id("x-foo:de-1"), false).await).await;
        assert_eq!((s.as_u16(), text.as_str()), got);
        let (path, _, body) = x.asked.recv().await.unwrap();
        assert_eq!((path.as_str(), body.as_str()), ("POST /tunnels/de-1/enabled", r#"{"enabled":false}"#));
        assert_eq!(x.views().await, was);
    }
    for unknown in ["x-foo:nl", "x-bar:de-1"] {
        assert_eq!(x.g.set_enabled(&id(unknown), true).await.status(), 404);
    }
    x.gate(false);
    tokio::time::pause();
    let t = tokio::time::Instant::now();
    let (s, text) = status_text(x.g.set_enabled(&id("x-foo:de-1"), true).await).await;
    tokio::time::resume();
    assert_eq!((s.as_u16(), t.elapsed().as_secs()), (503, 5));
    assert!(text.contains("module_unavailable"), "{text}");
    while x.asked.try_recv().is_ok() {}
    x.m.stop(FOO).await.unwrap();
    assert_eq!(x.g.set_enabled(&id("x-foo:de-1"), true).await.status(), 503);
    assert!(x.asked.try_recv().is_err());
}
