use super::*;
use awgm_proto::log::take_lines;

// B50. Ключ не в том поле, не в том типе или вместо всего тела: ни в ответе, ни в журнале его нет.
// Мутация: любая из ручек — через `body::json` → красный.
#[tokio::test]
async fn refused_body_does_not_repeat_its_secret() {
    const SECRET: u64 = 7_133_713_371;
    let h = H::new("fv-secret-body").await;
    let m = h.started().await;
    for (path, field) in [
        ("account/register", "relayUrl"),
        ("account/import", "raw"),
        ("account/license", "license"),
        ("proton/import", "confs"),
        ("get-warp/start", "relayUrl"),
    ] {
        let text = SECRET.to_string();
        for body in [json!({field: SECRET}), json!({&text: "x"}), json!(text)] {
            take_lines();
            let (status, v) = h.post(&format!("/api/m/freevpn/{path}"), &body).await;
            assert_eq!((status, v["code"].as_str()), (400, Some("invalid_body")), "{path} {body}: {v}");
            assert!(!v.to_string().contains(&text), "{path} {body}: {v}");
            let lines = take_lines();
            assert!(!lines.iter().any(|l| l.contains(&text)), "{path} {body}: {lines:?}");
        }
    }
    assert_eq!(m.stop().await, exit::OK);
}
