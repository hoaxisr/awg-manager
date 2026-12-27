//! Процесс `awgm-fetch`.

use super::*;

// B60: `FetchClient` через `tokio::process` + `select!`,
// нет поиска по PATH, причина сетевого отказа берётся из stderr, отмена снимает процесс сразу.
#[tokio::test]
async fn fetch_items_18_19_21_tokio_process_stderr_reason_and_cancel() {
    let dir = TmpDir::new("freevpn-fetch");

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
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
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
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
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
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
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
            url: "https://api.devices.cloudflare.com/v0a4005/reg",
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
                url: "https://api.devices.cloudflare.com/v0a4005/reg",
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
    let res = tokio::time::timeout(std::time::Duration::from_secs(10), task)
        .await
        .expect("таймаут отмены awgm-fetch")
        .unwrap();
    assert_eq!(res, Err(FetchError::Cancelled));
}
