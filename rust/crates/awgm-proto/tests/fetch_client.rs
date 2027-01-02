//! Клиент `awgm-fetch request` против подставного процесса: нет поиска по PATH, причина отказа — из
//! stderr, остановка снимает процесс сразу.

use std::path::PathBuf;

use awgm_devkit::{TmpDir, executable, pipe_line, within};
use awgm_devkit::fetch::{FakeReply, FetchServer};
use awgm_proto::fetch::client::{FetchClient, FetchError, FetchRequest, Reach};
use serde_json::{Value, json};
use tokio::sync::watch;

fn write_script(dir: &TmpDir, name: &str, body: &str) -> PathBuf {
    let path = dir.join(name);
    executable(&path, body);
    path
}

#[tokio::test]
async fn request_reason_and_cancel() {
    let dir = TmpDir::new("fetch-client");

    let none_client = FetchClient::new(None, None);
    assert!(!none_client.is_available());
    assert!(matches!(
        none_client
            .request(FetchRequest {
                method: "GET",
                url: "https://example.invalid/reg",
                headers: &[],
                body: "",
                route: None,
                timeout_sec: None,
                max_bytes: None,
            })
            .await,
        Err(FetchError::Unavailable(_))
    ));

    let err10 = write_script(
        &dir,
        "fetch-err10.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'dial tcp: connection refused' >&2\nexit 10\n",
    );
    let c10 = FetchClient::new(Some(err10), None);
    assert!(c10.is_available());
    let e = c10
        .request(FetchRequest {
            method: "POST",
            url: "https://example.invalid/reg",
            headers: &[],
            body: "{}",
            route: None,
            timeout_sec: None,
            max_bytes: None,
        })
        .await
        .unwrap_err();
    assert_eq!(
        e,
        FetchError::Network("dial tcp: connection refused".to_owned())
    );
    assert!(e.is_retryable());
    assert!(e.is_ambiguous());

    let err14 = write_script(
        &dir,
        "fetch-err14.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'certificate is not yet valid' >&2\nexit 14\n",
    );
    let c14 = FetchClient::new(Some(err14), None);
    let e14 = c14
        .request(FetchRequest {
            method: "GET",
            url: "https://example.invalid/reg",
            headers: &[],
            body: "",
            route: None,
            timeout_sec: None,
            max_bytes: None,
        })
        .await
        .unwrap_err();
    assert!(matches!(e14, FetchError::Tls(ref m) if m.contains("certificate is not yet valid")));
    assert!(e14.is_retryable());
    assert!(!e14.is_ambiguous());

    let err2 = write_script(
        &dir,
        "fetch-err2.sh",
        "#!/bin/sh\ncat >/dev/null\necho 'bad url' >&2\nexit 2\n",
    );
    let c2 = FetchClient::new(Some(err2), None);
    let e2 = c2
        .request(FetchRequest {
            method: "GET",
            url: "https://example.invalid/reg",
            headers: &[],
            body: "",
            route: None,
            timeout_sec: None,
            max_bytes: None,
        })
        .await
        .unwrap_err();
    assert!(!e2.is_retryable());
    assert!(!e2.is_ambiguous());

    let ok_script = write_script(
        &dir,
        "fetch-ok.sh",
        "#!/bin/sh\nread -r line\nprintf '{\"status\":200,\"headers\":{\"x-test\":\"1\"}}\\n%s' \"$line\"\n",
    );
    let c_ok = FetchClient::new(Some(ok_script), None);
    let route = ("wg0".to_owned(), vec!["1.1.1.1".to_owned()]);
    let (status, hdrs, body) = c_ok
        .request(FetchRequest {
            method: "POST",
            url: "https://example.invalid/reg",
            headers: &[("Accept", "application/json")],
            body: r#"{"key":"abc"}"#,
            route: Some(&route),
            timeout_sec: Some(15),
            max_bytes: Some(65536),
        })
        .await
        .unwrap();
    assert_eq!(status, 200);
    assert_eq!(hdrs.get("x-test").map(String::as_str), Some("1"));
    let echoed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(echoed["method"], "POST");
    assert_eq!(echoed["interface"], "wg0");
    assert_eq!(echoed["dns"], json!(["1.1.1.1"]));
    assert_eq!(echoed.get("redirects"), None);
    let get = FetchRequest {
        method: "GET",
        url: "https://example.invalid/reg",
        headers: &[],
        body: "",
        route: None,
        timeout_sec: None,
        max_bytes: None,
    };
    let (_, _, body) = c_ok.request_following(get, 5).await.unwrap();
    let echoed: Value = serde_json::from_str(&body).unwrap();
    assert_eq!(echoed["redirects"], 5);

    // Привязанный клиент: интерфейс без dns; свой `route` запроса главнее. Мутация: `bound` не доходит до запроса → красный.
    let bound = c_ok.bound(Some("nwg1".to_owned()));
    for (route, interface, dns) in [(None, "nwg1", None), (Some(&route), "wg0", Some(&json!(["1.1.1.1"])))] {
        let (_, _, body) = bound.request(FetchRequest { route, ..get }).await.unwrap();
        let echoed: Value = serde_json::from_str(&body).unwrap();
        assert_eq!((&echoed["interface"], echoed.get("dns")), (&json!(interface), dns));
    }

    let (started_fifo, started_rw) = dir.pipe("slow-started.fifo");
    let slow_script = write_script(
        &dir,
        "fetch-slow.sh",
        &format!(
            "#!/bin/sh\nread -r _line\nprintf 'started\\n' > '{}'\nexec sleep 60\n",
            started_fifo.display()
        ),
    );
    let (stop_tx, stop_rx) = watch::channel(false);
    let c_slow = FetchClient::new(Some(slow_script), Some(stop_rx));
    let task = tokio::spawn(async move {
        c_slow
            .request(FetchRequest {
                method: "GET",
                url: "https://example.invalid/reg",
                headers: &[],
                body: "",
                route: None,
                timeout_sec: Some(60),
                max_bytes: None,
            })
            .await
    });
    assert_eq!(pipe_line(started_rw).await, "started");
    stop_tx.send(true).unwrap();
    let res = within("таймаут отмены awgm-fetch", task).await
        .unwrap();
    assert_eq!(res, Err(FetchError::Cancelled));
}

// Мутации: адрес или порт входа потеряны; код 18 — `Network` → красный.
#[tokio::test]
async fn request_goes_to_the_given_address_or_through_the_local_entry() {
    let dir = TmpDir::new("fetch-reach");
    let server = FetchServer::start(&dir, |req| match req.get("socksPort") {
        Some(_) => FakeReply::refused(18, "вход SOCKS не отвечает"),
        None => FakeReply::ok(200, ""),
    });
    let client = FetchClient::new(Some(server.script.clone()), None);
    let req = FetchRequest { method: "GET", url: "https://example.invalid/", headers: &[], body: "", route: None, timeout_sec: None, max_bytes: None };
    let direct = Reach { address: Some("2001:db8::1".parse().unwrap()), socks_port: None };
    assert_eq!(client.request_to(req, direct).await.unwrap().0, 200);
    let refused = client.request_to(req, Reach { address: None, socks_port: Some(41080) }).await.unwrap_err();
    assert_eq!(refused, FetchError::Socks("вход SOCKS не отвечает".to_owned()));
    assert!(!refused.is_retryable() && !refused.is_ambiguous());
    let said: Vec<_> = server.calls().iter().map(|c| (c["address"].clone(), c["socksPort"].clone())).collect();
    assert_eq!(said, [(json!("2001:db8::1"), Value::Null), (Value::Null, json!(41080))]);
}
