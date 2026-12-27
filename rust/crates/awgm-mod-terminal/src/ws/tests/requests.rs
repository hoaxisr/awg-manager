//! Запросы HTTP: `close`, версия ядра, негодный `client`.

use super::*;

// Мутации: требовать `application/json`; `client` не сверять; текст отказа — от разбора → красный.
#[tokio::test]
async fn close_endpoint_b17() {
    let (hub, pids, _k) = sh(EVAL);
    let s = Srv::new(&hub);
    let sid = s.open(A).await.sid();
    let _b = s.open(&format!("{B}&takeover=1")).await;
    assert_eq!(s.close(&"0".repeat(32), "client-B", "x: y").await.0, 204);
    // Окно, у которого сеанс забрали.
    assert_eq!(s.close(&sid, "client-A", "x: y").await.0, 204);
    for body in ["SECRET", "", r#"{"sid":["SECRET"],"client":"client-B"}"#, r#"{"sid":"SECRET"}"#] {
        let (status, text) = s.http(&format!("POST {CLOSE_PATH} HTTP/1.1\r\n{}x: y", ours()), body).await;
        assert_eq!((status, serde_json::from_str::<Value>(&text).unwrap()["code"].as_str()), (400, Some("invalid_body")), "{body}");
        assert!(!text.contains("SECRET"), "{text}");
    }
    assert_eq!(s.http(&format!("GET {CLOSE_PATH} HTTP/1.1\r\n{}x: y", ours()), "").await.0, 405);
    assert!(!dead(pids.only()));
    assert_eq!(s.close(&sid, "client-B", "content-type: text/plain;charset=UTF-8").await, (204, String::new()));
    assert!(dead(pids.only()));
}

// B31. Мутации: сверка только у `ws`; отсутствие заголовка — годно → красный.
#[tokio::test]
async fn routes_check_core_version() {
    let (hub, pids, _k) = sh(EVAL);
    let s = Srv::new(&hub);
    for version in ["x: y\r\n".to_owned(), format!("{HEADER_CORE_VERSION}: 0.0.0\r\n")] {
        for head in [format!("GET {WS_PATH}?{A} HTTP/1.1\r\n{version}{UPGRADE}"), format!("POST {CLOSE_PATH} HTTP/1.1\r\n{version}x: y"), format!("GET /x HTTP/1.1\r\n{version}x: y")] {
            let (status, body) = s.http(&head, "").await;
            assert_eq!((status, serde_json::from_str::<Value>(&body).unwrap()["code"].as_str()), (409, Some("version_mismatch")), "{head}");
        }
    }
    assert_eq!(pids.all(), [0i32; 0]);
}

// Мутации: границы длины; знаки не сверяются; ответ — после рукопожатия → красный.
#[tokio::test]
async fn ws_bad_client_param_400() {
    let (hub, pids, _k) = sh(EVAL);
    let s = Srv::new(&hub);
    let (long, eight) = ("a".repeat(65), "client=abc%2Ddef");
    for query in ["", "client", "client=", "client=1234567", "sid=client-A", eight, "client=client.A", &format!("client={long}")] {
        let (status, body) = s.http(&format!("GET {WS_PATH}?{query} HTTP/1.1\r\n{}{UPGRADE}", ours()), "").await;
        assert_eq!((status, serde_json::from_str::<Value>(&body).unwrap()["code"].as_str()), (400, Some("invalid_body")), "{query}");
    }
    // Без рукопожатия — отказ в той же форме.
    let (status, body) = s.http(&format!("GET {WS_PATH}?{A} HTTP/1.1\r\n{}x: y", ours()), "").await;
    assert_eq!((status, serde_json::from_str::<Value>(&body).unwrap()["code"].as_str()), (400, Some("invalid_body")));
    assert_eq!(pids.all(), [0i32; 0]);
    for client in ["aZ09_-bb", &long[1..]] {
        s.open(&format!("client={client}&takeover=1")).await;
    }
}
