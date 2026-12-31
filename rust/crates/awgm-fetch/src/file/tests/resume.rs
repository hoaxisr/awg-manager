use super::*;

#[tokio::test]
async fn file_saved_with_steps_and_headers() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("ok"), body(3000));
    let (port, rx) = serve_once(p.server.clone(), ok(&b)).await;
    let job = d.job(port, json!({"sha256": sha(&b), "size": 3000, "headers": {"X-Token": "t1"}}));
    let (r, steps) = go(&job, &p).await;
    r.unwrap();
    assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b.clone()));
    let tail = [Progress::Download { done: 3000, total: 3000 }, Progress::Verify, Progress::Saved { sha256: sha(&b), size: 3000 }];
    assert!(steps.ends_with(&tail), "{steps:?}");
    let req = rx.await.unwrap();
    let low = req.to_ascii_lowercase();
    assert!(req.starts_with("GET /p/f?key=SECRET HTTP/1.1\r\n") && low.contains("x-token: t1\r\n") && low.contains(&format!("host: localhost:{port}\r\n")) && low.contains("user-agent: awgm-fetch\r\n"), "{req}");
    assert_eq!(range_of(&req), None);
    // Без суммы, размера и длины: до закрытия соединения; сумма — в `done`.
    let (port, _) = serve_once(p.server.clone(), reply("200 OK", "Connection: close\r\n", &b[..7])).await;
    let (r, steps) = go(&d.job(port, json!({})), &p).await;
    r.unwrap();
    assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b[..7].to_vec()));
    assert_eq!(steps.last(), Some(&Progress::Saved { sha256: sha(&b[..7]), size: 7 }));
}

// B19. Мутации: `.part` стирать при обрыве; `Range` не слать; сумму считать без лежащего; 206 писать
// с нуля → красный.
#[tokio::test]
async fn file_resumes_after_cut() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("resume"), body(1000));
    let rest = |v: &str| reply("206 Partial Content", &format!("Content-Range: {v}\r\nContent-Length: 500\r\n"), &b[500..]);
    for (cr, size) in [("bytes 500-999/1000", Some(1000)), ("Bytes 500-999/*", None)] {
        std::fs::write(d.at("a.bin"), "old").unwrap();
        let (port, rx) = serve_seq(p.server.clone(), vec![torn(&b, 500), rest(cr)]).await;
        let job = d.job(port, json!({"sha256": sha(&b), "size": size}));
        let (code, why) = refused(&job, &p).await;
        assert_eq!((code, why.as_str()), (10, "localhost: обрыв тела ответа"));
        assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned(), part(&b)], b"old".to_vec()));
        assert_eq!(d.read(&part(&b)), b[..500]);
        let (r, steps) = go(&job, &p).await;
        r.unwrap();
        assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b.clone()));
        // Ход — от всего файла.
        assert!(matches!(steps[0], Progress::Download { done, total: 1000 } if done > 500), "{steps:?}");
        assert!(steps.contains(&Progress::Download { done: 1000, total: 1000 }), "{steps:?}");
        let mut ranges = Vec::new();
        for r in rx {
            ranges.push(range_of(&r.await.unwrap()));
        }
        assert_eq!(ranges, [None, Some("bytes=500-".to_owned())]);
    }
    // Без суммы докачки нет: `.part` не остаётся.
    std::fs::write(d.at("a.bin"), "old").unwrap();
    let (port, _) = serve_once(p.server.clone(), torn(&b, 500)).await;
    assert_eq!(refused(&d.job(port, json!({"size": 1000})), &p).await.0, 10);
    assert!(d.untouched(), "{:?}", d.ls());
}

// B19: 200 на `Range`. Мутация: не обрезать файл → красный.
#[tokio::test]
async fn file_restarts_when_range_ignored() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("200"), body(300));
    std::fs::write(d.at(&part(&b)), vec![b'z'; 700]).unwrap();
    let (port, rx) = serve_once(p.server.clone(), ok(&b)).await;
    go(&d.job(port, json!({"sha256": sha(&b)})), &p).await.0.unwrap();
    assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b));
    assert_eq!(range_of(&rx.await.unwrap()).as_deref(), Some("bytes=700-"));
}

// B19. Мутация: не сверять начало, конец или размер в `Content-Range` → красный.
#[tokio::test]
async fn file_refuses_wrong_content_range() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("206"), body(1000));
    for cr in [
        "",
        "Content-Range: bytes 0-999/1000\r\n",
        "Content-Range: bytes 501-999/1000\r\n",
        "Content-Range: bytes 500-998/1000\r\n",
        "Content-Range: bytes 500-499/500\r\n",
        "Content-Range: bytes */1000\r\n",
        "Content-Range: rows 500-999/1000\r\n",
        "Content-Range: bytes 500-18446744073709551615/*\r\n",
    ] {
        std::fs::write(d.at(&part(&b)), &b[..500]).unwrap();
        let (port, _) = serve_once(p.server.clone(), reply("206 Partial Content", &format!("{cr}Content-Length: 500\r\n"), &b[500..])).await;
        let (code, why) = refused(&d.job(port, json!({"sha256": sha(&b)})), &p).await;
        assert!(code == 10 && why.contains("Content-Range"), "{cr}: {code} {why}");
        assert!(d.untouched(), "{cr}: {:?}", d.ls());
    }
    // Размер в `Content-Range` — не заявленный.
    std::fs::write(d.at(&part(&b)), &b[..500]).unwrap();
    let (port, _) = serve_once(p.server.clone(), reply("206 Partial Content", "Content-Range: bytes 500-999/1000\r\nContent-Length: 500\r\n", &b[500..])).await;
    assert_eq!(refused(&d.job(port, json!({"sha256": sha(&b), "size": 1001})), &p).await.0, 11);
    assert!(d.untouched(), "{:?}", d.ls());
    // 206, которого не просили, — кусок, а не файл.
    let (port, _) = serve_once(p.server.clone(), reply("206 Partial Content", "Content-Range: bytes 0-4/1000\r\nContent-Length: 5\r\n", &b[..5])).await;
    assert_eq!(refused(&d.job(port, json!({})), &p).await.0, 10);
    assert!(d.untouched(), "{:?}", d.ls());
}

// B19: `.part` уже целый — прошлая попытка не дошла до переименования. Мутации: ровно `size` —
// отказ или запрос к серверу; не сверять сумму → красный.
#[tokio::test]
async fn file_whole_part_needs_no_request() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("whole"), body(500));
    for b in [&b[..], b""] {
        std::fs::write(d.at("a.bin"), "old").unwrap();
        std::fs::write(d.at(&part(b)), b).unwrap();
        // Узел не отвечает: до сети не доходит.
        let (r, steps) = go(&d.job(1, json!({"sha256": sha(b), "size": b.len()})), &p).await;
        r.unwrap();
        assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b.to_vec()));
        let n = b.len() as u64;
        assert_eq!(steps, [Progress::Download { done: n, total: n }, Progress::Verify, Progress::Saved { sha256: sha(b), size: n }]);
    }
    std::fs::write(d.at("a.bin"), "old").unwrap();
    std::fs::write(d.at(&part(&b)), &body(501)[1..]).unwrap();
    let (code, why) = refused(&d.job(1, json!({"sha256": sha(&b), "size": 500})), &p).await;
    assert!(code == 11 && why.contains(&sha(&body(501)[1..])), "{code} {why}");
    assert!(d.untouched(), "{:?}", d.ls());
}

// B19. Мутации: 416 — как прочие статусы (файл остался); не сверять сумму имеющегося; всегда отказ;
// не смотреть на превышение → красный.
#[tokio::test]
async fn file_416_or_oversized_part() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("416"), body(500));
    let act = || reply("416 Range Not Satisfiable", "Content-Range: bytes */500\r\nContent-Length: 0\r\n", b"");
    // Не тот файл той же длины.
    std::fs::write(d.at(&part(&b)), &body(501)[1..]).unwrap();
    let (port, _) = serve_once(p.server.clone(), act()).await;
    let (code, why) = refused(&d.job(port, json!({"sha256": sha(&b)})), &p).await;
    assert!(code == 10 && why.contains("416"), "{code} {why}");
    assert!(d.untouched(), "{:?}", d.ls());
    // Больше заявленного или предела: до сети.
    for more in [json!({"size": 499}), json!({"max": 499})] {
        std::fs::write(d.at(&part(&b)), &b).unwrap();
        let mut more = more;
        more["sha256"] = json!(sha(&b));
        let (code, why) = refused(&d.job(1, more), &p).await;
        assert!(code == 10 && why.contains("удалён"), "{code} {why}");
        assert!(d.untouched(), "{:?}", d.ls());
    }
    // Весь файл уже здесь; ровно предел — не превышение.
    std::fs::write(d.at(&part(&b)), &b).unwrap();
    let (port, rx) = serve_once(p.server.clone(), act()).await;
    go(&d.job(port, json!({"sha256": sha(&b), "max": 500})), &p).await.0.unwrap();
    assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b));
    assert_eq!(range_of(&rx.await.unwrap()).as_deref(), Some("bytes=500-"));
}

// B18, B19. Мутации: не сверять сумму; ставить `out` до сверки; оставить `.part` → красный.
#[tokio::test]
async fn file_mismatch_is_11_and_removes_part() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("hash"), body(1000));
    let mut bad = b.clone();
    bad[999] ^= 1;
    let (port, _) = serve_once(p.server.clone(), ok(&bad)).await;
    let (code, why) = refused(&d.job(port, json!({"sha256": sha(&b)})), &p).await;
    assert!(code == 11 && why.contains(&sha(&bad)), "{code} {why}");
    assert!(d.untouched(), "{:?}", d.ls());
    // Продолжение верное, а начало чужое.
    std::fs::write(d.at(&part(&b)), &body(501)[1..]).unwrap();
    let act = reply("206 Partial Content", "Content-Range: bytes 500-999/1000\r\nContent-Length: 500\r\n", &b[500..]);
    let (port, _) = serve_once(p.server.clone(), act).await;
    assert_eq!(refused(&d.job(port, json!({"sha256": sha(&b)})), &p).await.0, 11);
    assert!(d.untouched(), "{:?}", d.ls());
    // Размер: по длине — до тела (сервер его не шлёт), по потоку — лишнее и недостача.
    let declared = || Act::Stall("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![]);
    let open = || reply("200 OK", "Connection: close\r\n", &b);
    for (act, size) in [(declared(), 999), (declared(), 1001), (open(), 999), (open(), 1001)] {
        let (port, _) = serve_once(p.server.clone(), act).await;
        assert_eq!(refused(&d.job(port, json!({"sha256": sha(&b), "size": size})), &p).await.0, 11, "{size}");
        assert!(d.untouched(), "{size}: {:?}", d.ls());
    }
}

// B16. Мутации: не смотреть `Content-Length`; не держать предел на потоке → красный.
