//! Отмена, обрыв, простой тела и уборка за незавершённой загрузкой.

use super::*;

// Отмена показанного `pending`, сериализация с другими операциями во время потоковой загрузки и
// отмена идущей загрузки через `DELETE /api/modules/pending`.
#[tokio::test]
async fn probe_file_cancel_and_serialization() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, sum) = build_pkg(&x.d, "x-cancel", "1.0.0", |_, _| {});

    // 1. Отмена готового preview убирает `.staging` и не позволяет `confirm`.
    assert_eq!(x.app.clone().oneshot(probe_file_req(Body::from(archive.clone()))).await.unwrap().status(), StatusCode::ACCEPTED);
    x.finished().await;
    assert!(x.pending().is_some() && x.has("mods/.staging/tree/manifest.json"));
    assert_eq!(x.call("DELETE", "/api/modules/pending", "").await, (204, Value::Null));
    assert_eq!((x.pending(), x.inst.confirm(&sum, None).await), (None, Err(Refused::NotFound)));
    assert!(!has_uploads(&x));

    // 2. Во время потоковой загрузки слот операции занят: соседние операции получают 409 Busy,
    // а `DELETE /api/modules/pending` отменяет загрузку и стирает `.upload`.
    let (tx, upload) = start_stream_upload(&mut x, b"part1").await;
    assert_eq!(x.inst.view().operation, Some((None, "probe")));
    assert_eq!(x.call("POST", "/api/modules/probe", &json!({"url": URL}).to_string()).await.0, 409);
    assert_eq!(x.app.clone().oneshot(probe_file_req(Body::from("abc"))).await.unwrap().status(), StatusCode::CONFLICT);

    assert_eq!(x.call("DELETE", "/api/modules/pending", "").await, (204, Value::Null));
    drop(tx);
    let (status, v) = upload.await.unwrap();
    assert_eq!((status, &v["code"]), (409, &json!("conflict")), "{v}");
    x.finished().await;
    assert_eq!((x.inst.view().operation, x.has("mods/.staging"), has_uploads(&x)), (None, false, false));

    // Сразу после отмены следующая загрузка проходит.
    upload_and_expect_pending(&mut x, archive, "x-cancel", "1.0.0").await;
    x.fin().await;
}

// Обрыв TCP-соединения клиента посреди передачи файла корректно снимает операцию и удаляет `.upload`.
#[tokio::test]
async fn probe_file_client_disconnect_cleans_up() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, _) = build_pkg(&x.d, "x-after", "1.0.0", |_, _| {});
    let (addr, cookie, conns, accept) = start_http(&x);
    let origin = format!("http://{addr}");

    {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let partial = format!(
            "POST /api/modules/probe-file HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nCookie: {cookie}\r\nContent-Type: application/octet-stream\r\nContent-Length: 4096\r\n\r\npartial"
        );
        s.write_all(partial.as_bytes()).await.unwrap();
        while *x.tap.recv().await.unwrap() != changed("probe") {}
        // Обрыв соединения без досылки оставшихся байт.
    }
    x.finished().await;
    assert_eq!((x.inst.view().operation, x.has("mods/.staging"), has_uploads(&x)), (None, false, false));

    // После обрыва новая загрузка работает штатно.
    let hdrs = [("Origin", origin.as_str()), ("Cookie", cookie.as_str()), ("Content-Type", "application/octet-stream")];
    assert_eq!(http_req(addr, "POST", "/api/modules/probe-file", &hdrs, &archive).await, (202, Value::Null));
    x.finished().await;
    assert_eq!(x.pending(), Some(("x-after".into(), "1.0.0".into())));

    accept.abort();
    conns.drain().await;
    x.fin().await;
}

// Зависание чтения тела без FIN/RST завершается по idle-таймауту
// (`400 invalid_body`), удаляет временный файл и освобождает слот установщика.
#[tokio::test(start_paused = true)]
async fn probe_file_idle_timeout_releases_slot_and_file() {
    let h = hold();
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, _) = build_pkg(&x.d, "x-timeout", "1.0.0", |_, _| {});

    let (tx, stalled) = start_stream_upload(&mut x, b"a").await;
    // Место в канале — фрагмент взят, а очередь писателя (2) не полна: обработчик уже ждёт следующего.
    // С `reading` он мог ещё стоять на писателе, и срок отсчитывался после перевода часов.
    drop(tx.reserve().await.unwrap());
    assert_eq!(x.inst.view().operation, Some((None, "probe")));

    let began = tokio::time::Instant::now();
    tokio::time::advance(crate::http::UPLOAD_IDLE_BOUND + Duration::from_secs(1)).await;
    let (status, v) = stalled.await.unwrap();
    assert!(began.elapsed() < crate::http::UPLOAD_IDLE_BOUND * 2, "сработал общий срок, а не срок простоя");
    drop(tx);
    assert_eq!((status, &v["code"]), (400, &json!("invalid_body")), "{v}");
    x.finished().await;
    assert_eq!((x.inst.view().operation, has_uploads(&x)), (None, false));

    // После таймаута слот свободен и следующая загрузка проходит.
    upload_and_expect_pending(&mut x, archive, "x-timeout", "1.0.0").await;
    drop(h);
    x.fin().await;
}

// Принимаемый архив не делит носитель с прежним неподтверждённым: и показ, и его `.staging` забыты
// до приёма тела, как у загрузки по ссылке, а не после.
#[tokio::test]
async fn probe_file_drops_previous_pending_before_receiving() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(REAL_FILE_FETCH);
    let (archive, _) = build_pkg(&x.d, "x-old", "1.0.0", |_, _| {});
    upload_and_expect_pending(&mut x, archive, "x-old", "1.0.0").await;
    assert!(x.has("mods/.staging/tree"));

    let (tx, upload) = start_stream_upload(&mut x, b"a").await;
    reading(&tx).await;
    assert_eq!((x.pending(), x.has("mods/.staging"), has_uploads(&x)), (None, false, true));
    assert_eq!(x.call("DELETE", "/api/modules/pending", "").await, (204, Value::Null));
    drop(tx);
    upload.await.unwrap();
    x.fin().await;
}

// Путь `.upload.<id>` свой у каждой попытки, а `finish` отклоняет отмену, поданную и не сбросом отправителя.
#[tokio::test]
async fn probe_file_unique_upload_path_and_explicit_cancel_in_finish() {
    let x = ix(|_| Vec::new()).await;
    let first = x.inst.begin_upload().unwrap();
    let p1 = first.path().to_path_buf();
    assert!(p1.file_name().unwrap().to_str().unwrap().starts_with(".upload."));
    drop(first);

    let second = x.inst.begin_upload().unwrap();
    assert_ne!(p1, second.path(), "повторная попытка должна получать уникальный путь");
    lock(&x.inst.0.hand).as_ref().unwrap().probe.as_ref().unwrap().send_replace(());
    assert_eq!(second.finish(), Err(Refused::Conflict("загрузка отменена")));
    assert_eq!((x.inst.view().operation, has_uploads(&x)), (None, false));
    x.fin().await;
}
