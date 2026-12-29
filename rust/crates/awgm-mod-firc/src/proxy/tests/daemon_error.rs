//! Отказ демона в форме панели.

use super::*;

const UNREADABLE: &str = "демон FIRC отказал, причина не разобрана";

/// Ответ прокси на `PUT` группы, когда демон отвечает `status` и `body`.
async fn answer(status: u16, body: &str) -> (StatusCode, HeaderMap, Value) {
    let body = body.to_owned();
    let x = fx("refusal", move |_| {
        Response::builder()
            .status(status)
            .header(header::CONTENT_TYPE, "text/plain")
            .header(header::CONTENT_LENGTH, body.len())
            .body(Body::from(body.clone()))
            .unwrap()
    })
    .await;
    let resp = Proxy::new(x.sock.clone()).handle(request("PUT", "/api/m/firc/v1/groups/g1", &[], "{}"), &x.core).await;
    assert_eq!(invalidations(&x.fake).len(), 1);
    read_json(resp).await
}

// B15, Q2. Мутации: тело как есть; в `details` всё подряд или не строки; пустые `details`; статус свой;
// длина или тип тела — от демона → красный.
#[tokio::test]
async fn b15_daemon_refusal_in_contract_form() {
    let table = [
        (
            400,
            json!({"error": "bad", "field": "rules[0].rule", "group": "g", "url": "https://x"}),
            json!({"code": "firc.daemon", "message": "bad", "details": {"field": "rules[0].rule", "group": "g"}}),
        ),
        (
            422,
            json!({"error": "bad", "field": null, "tunnel": "t"}),
            json!({"code": "firc.daemon", "message": "bad", "details": {"tunnel": "t"}}),
        ),
        (
            400,
            json!({"error": "needs a file", "code": "file", "arg": "x.bin", "name": "mine", "usedBy": ["a"]}),
            json!({"code": "firc.daemon", "message": "needs a file", "details": {"code": "file", "arg": "x.bin", "name": "mine"}}),
        ),
        (500, json!({"error": "oom", "field": 1, "tunnel": null, "code": 2, "arg": []}), json!({"code": "firc.daemon", "message": "oom"})),
        (404, json!({"error": {"token": "s"}}), json!({"code": "firc.daemon", "message": UNREADABLE})),
    ];
    for (status, said, want) in table {
        let (got, headers, body) = answer(status, &said.to_string()).await;
        assert_eq!((got.as_u16(), body), (status, want));
        assert_eq!(headers[header::CONTENT_TYPE], "application/json");
        assert!(headers.get(header::CONTENT_LENGTH).is_none(), "длина прежнего тела");
    }
}

// B17. Мутации: предел снят или меньше; тело иной формы — в текст → красный.
#[tokio::test]
async fn b17_unreadable_refusal_is_not_repeated() {
    let sized = |len: usize| json!({"error": "s".repeat(len - r#"{"error":""}"#.len())}).to_string();
    let limit = 64 << 10;
    assert_eq!(answer(400, &sized(limit)).await.2["message"].as_str().unwrap().len(), limit - 12);
    for said in [sized(limit + 1), "<html>https://x/?token=s</html>".to_owned(), r#"["error"]"#.to_owned(), String::new()] {
        assert_eq!(answer(502, &said).await.2, json!({"code": "firc.daemon", "message": UNREADABLE}));
    }
}

// B17: в тексте отказа — данные пользователя. Мутация: `log::warn` с телом → красный.
#[tokio::test]
async fn b17_refusal_text_is_not_logged() {
    awgm_proto::log::take_lines();
    let (_, _, body) = answer(400, r#"{"error":"fetch https://sub.example/?token=SECRET: 403"}"#).await;
    assert!(body["message"].as_str().unwrap().contains("SECRET"));
    assert_eq!(awgm_proto::log::take_lines(), Vec::<String>::new());
}

// B20: ответ на запрос потока — всегда как есть. Мутация: без условия на поток → красный.
#[tokio::test]
async fn b20_stream_refusal_is_passed_as_is() {
    let x = fx("refused-sse", |_| Response::builder().status(404).body(Body::from("нет группы")).unwrap()).await;
    let proxy = Proxy::new(x.sock.clone());
    proxy.set_viewers(true);
    let resp = proxy.handle(request("GET", "/api/m/firc/v1/groups/g1/sync/events", &[], ""), &x.core).await;
    let (status, _, body) = read_all(resp).await;
    assert_eq!((status, &body[..]), (StatusCode::NOT_FOUND, "нет группы".as_bytes()));
}
