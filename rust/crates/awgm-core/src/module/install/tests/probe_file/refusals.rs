//! Отказы: формат запроса и архива, несовместимость, предел размера.

use super::*;

/// Поток заданной длины из одного буфера 64 КиБ — проверка лимита без выделения 64 МиБ в RAM.
struct RepeatBody {
    left: u64,
    chunk: Bytes,
}

impl futures_core::Stream for RepeatBody {
    type Item = Result<Bytes, Infallible>;

    fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
        if self.left == 0 {
            return Poll::Ready(None);
        }
        let n = self.left.min(self.chunk.len() as u64) as usize;
        self.left -= n as u64;
        Poll::Ready(Some(Ok(self.chunk.slice(..n))))
    }
}

// Ошибки формата, заголовков, имени (не `x-*`) и несовместимости (контракт, kmod).
#[tokio::test]
async fn probe_file_errors_and_incompatibility() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);

    // Неверный/отсутствующий Content-Type и пустое тело с Content-Length: 0 (отказ до `begin_upload`, без событий).
    for (ct, body) in [(None, &b"abc"[..]), (Some("application/json"), &b"{}"[..]), (Some("application/octet-stream"), &b""[..])] {
        let mut b = Request::builder().method("POST").uri("/api/modules/probe-file").header("content-length", body.len().to_string());
        if let Some(ct) = ct {
            b = b.header("content-type", ct);
        }
        let r = x.app.clone().oneshot(b.body(Body::from(body.to_vec())).unwrap()).await.unwrap();
        let s = r.status().as_u16();
        let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
        assert_eq!((s, &v["code"]), (400, &json!("invalid_body")), "{ct:?}: {v}");
    }
    assert!(x.tap.try_recv().is_err(), "отказ до begin_upload не должен публиковать события");
    // Пустой потоковый запрос без Content-Length (отказ в `stream_body` с очисткой `Upload` и `finished`).
    let (tx, rx) = mpsc::channel::<Bytes>(1);
    drop(tx);
    let r = x.app.clone().oneshot(
        Request::builder().method("POST").uri("/api/modules/probe-file").header("content-type", "application/octet-stream").body(Body::from_stream(ChannelBody(rx))).unwrap(),
    ).await.unwrap();
    let s = r.status().as_u16();
    let v: Value = serde_json::from_slice(&r.into_body().collect().await.unwrap().to_bytes()).unwrap();
    assert_eq!((s, &v["code"]), (400, &json!("invalid_body")), "{v}");
    x.finished().await;
    assert!(!has_uploads(&x) && x.inst.view().operation.is_none());

    // Битый архив (не `.tar.zst`), не-`x-*` имя, несовместимый контракт, `requires.kmod`.
    let (non_third, _) = build_pkg(&x.d, "aa", "1.0.0", |_, _| {});
    let (bad_contract, _) = build_pkg(&x.d, "x-future", "1.0.0", |m, _| m.contract = Some(awgm_proto::CONTRACT + 1));
    let (needs_kmod, _) = build_pkg(&x.d, "x-kmod", "1.0.0", |m, _| m.requires.kmod = true);

    for (label, bytes, want_code) in [
        ("corrupt", b"not a valid zstd tar".to_vec(), "bad_archive"),
        ("non-x", non_third, "bad_archive"),
        ("contract", bad_contract, "version_mismatch"),
        ("kmod", needs_kmod, "bad_archive"),
    ] {
        let req = Request::builder().method("POST").uri("/api/modules/probe-file").header("content-type", "application/octet-stream").body(Body::from(bytes)).unwrap();
        assert_eq!(x.app.clone().oneshot(req).await.unwrap().status(), StatusCode::ACCEPTED, "{label}");
        x.finished().await;
        assert!(x.inst.view().operation.is_none(), "{label}");
        let c = x.catalog().await;
        assert_eq!((&c["pending"], &c["probeError"]["code"], &c["probeError"]["kind"]), (&Value::Null, &json!(want_code), &json!("probe")), "{label}: {c}");
        assert!(!x.has("mods/.staging") && !has_uploads(&x), "{label}");
    }
    x.fin().await;
}

// Превышение лимита `THIRD_ARCHIVE_MAX` (64 МиБ): по заголовку `Content-Length` и при потоковом чтении.
#[tokio::test]
async fn probe_file_enforces_size_limit() {
    let x = ix(|_| Vec::new()).await;
    let over = THIRD_ARCHIVE_MAX + 1;

    // 1. По заголовку Content-Length: отказ сразу, без создания `.upload`.
    // 2. Потоковое тело без Content-Length > 64 МиБ: читается чанками по 64 КиБ, отказ 413, файл стёрт.
    let by_header = Request::builder()
        .method("POST")
        .uri("/api/modules/probe-file")
        .header("content-type", "application/octet-stream")
        .header("content-length", over.to_string())
        .body(Body::empty())
        .unwrap();
    let by_stream = probe_file_req(Body::from_stream(RepeatBody { left: over, chunk: Bytes::from(vec![0u8; 64 << 10]) }));
    for req in [by_header, by_stream] {
        let (s, v) = send_json(x.app.clone(), req).await;
        assert_eq!((s, &v["code"]), (413, &json!("body_too_large")), "{v}");
        assert!(!has_uploads(&x) && x.inst.view().operation.is_none());
    }
    x.fin().await;
}
