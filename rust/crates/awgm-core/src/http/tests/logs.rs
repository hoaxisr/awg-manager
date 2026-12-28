//! Журнал приложения: чтение и очистка.

use super::*;
use crate::journal::{Journal, Level};

// Мутации: старое сверху; пустая `area` у модуля; очистка с номера заново.
#[tokio::test]
async fn logs_are_read_whole_and_cleared() {
    let x = hx().await;
    let journal: &'static Journal = Box::leak(Box::default());
    let app = router(App { journal, ..test_app(&x.w, &x.d, x.t.clone(), Modules::fixed(Vec::new()), x.access.clone()) });
    let call = async |method: &str| {
        let r = app.clone().oneshot(Request::builder().method(method).uri("/api/logs").extension(Entry::Public).body(Body::empty()).unwrap()).await.unwrap();
        status_text(r).await
    };
    journal.push(Level::Warn, "core", "tunnel", "a".into());
    journal.push(Level::Info, "hello", "", "b".into());
    let (s, body) = call("GET").await;
    assert_eq!(s, StatusCode::OK);
    let v: Value = serde_json::from_str(&body).unwrap();
    let at = v["entries"][0]["at"].clone();
    assert!(at.as_u64().unwrap() > 1_700_000_000);
    assert_eq!(
        v,
        json!({ "rev": 2, "entries": [
            { "id": 2, "rev": 2, "at": at, "lastAt": at, "count": 1, "level": "I", "source": "hello", "text": "b" },
            { "id": 1, "rev": 1, "at": v["entries"][1]["at"], "lastAt": v["entries"][1]["lastAt"], "count": 1, "level": "W", "source": "core", "area": "tunnel", "text": "a" },
        ]})
    );
    assert_eq!(call("DELETE").await, (StatusCode::NO_CONTENT, String::new()));
    assert_eq!(call("GET").await.1, r#"{"rev":3,"entries":[]}"#);
}
