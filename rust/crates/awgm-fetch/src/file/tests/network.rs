use super::*;

#[tokio::test]
async fn file_redirect_drops_headers_keeps_range() {
    let (p, d, b) = (pki(Validity::Ok), Dir::new("redir"), body(1000));
    std::fs::write(d.at(&part(&b)), &b[..500]).unwrap();
    let act = reply("206 Partial Content", "Content-Range: bytes 500-999/1000\r\nContent-Length: 500\r\n", &b[500..]);
    let (other, rx_other) = serve_once(p.server.clone(), act).await;
    let redir = |to: &str| reply("302 Found", &format!("Location: {to}\r\nContent-Length: 0\r\n"), b"");
    let (port, rx) = serve_seq(p.server.clone(), vec![redir("../g"), redir(&format!("https://localhost:{other}/h"))]).await;
    go(&d.job(port, json!({"sha256": sha(&b), "headers": {"Authorization": "Bearer t1", "User-Agent": "mine"}})), &p).await.0.unwrap();
    assert_eq!((d.ls(), d.read("a.bin")), (vec!["a.bin".to_owned()], b.clone()));
    let mut same = Vec::new();
    for r in rx {
        same.push(r.await.unwrap().to_ascii_lowercase());
    }
    assert!(same[1].starts_with("get /g http/1.1") && same.iter().all(|r| r.contains("authorization: bearer t1\r\n") && r.contains("user-agent: mine\r\n")), "{same:?}");
    let there = rx_other.await.unwrap().to_ascii_lowercase();
    assert!(!there.contains("authorization") && !there.contains("mine") && !there.contains("t1"), "{there}");
    assert_eq!(range_of(&there).as_deref(), Some("bytes=500-"));
    // На http — отказ; больше пяти — тоже.
    std::fs::write(d.at("a.bin"), "old").unwrap();
    let (port, _) = serve_once(p.server.clone(), redir("http://localhost:1/SECRET")).await;
    let (code, why) = refused(&d.job(port, json!({})), &p).await;
    assert!(code == 10 && !why.contains("SECRET"), "{code} {why}");
    let (port, rx) = serve_seq(p.server.clone(), (0..7).map(|_| redir("/l")).collect()).await;
    assert_eq!(refused(&d.job(port, json!({})), &p).await.0, 10);
    let mut asked = 0;
    for mut r in rx {
        asked += usize::from(r.try_recv().is_ok());
    }
    assert_eq!(asked, 6);
    assert!(d.untouched(), "{:?}", d.ls());
}

// B6, B7, B22: узел и статус — в причине, остального нет; недокачанное при отказе узла цело.
// Мутации: статус не смотреть; `Cert` — как сеть; стирать `.part` на 503 → красный.
#[tokio::test]
async fn file_reasons_name_host_only() {
    let (d, b) = (Dir::new("why"), body(1000));
    let good = pki(Validity::Ok);
    std::fs::write(d.at(&part(&b)), &b[..500]).unwrap();
    for (p, act, code, text) in [
        (pki(Validity::Ok), reply("503 Unavailable", "Content-Length: 0\r\n", b""), 10, "localhost: http 503"),
        (pki(Validity::Ok), reply("302 Found", "Content-Length: 0\r\n", b""), 10, "localhost: http 302"),
        (pki(Validity::NotYet), ok(b"x"), 14, "localhost: сертификат ещё не действует"),
        (Pki { roots: rustls::RootCertStore::empty(), ..pki(Validity::Ok) }, ok(b"x"), 14, "localhost: неизвестный издатель сертификата"),
    ] {
        let (port, _) = serve_once(p.server.clone(), act).await;
        assert_eq!(refused(&d.job(port, json!({"sha256": sha(&b), "headers": {"X-T": "SECRET"}})), &p).await, (code, text.to_owned()));
        assert_eq!(d.read(&part(&b)), b[..500], "{text}");
    }
    // Узел не отвечает; негодный адрес — отказ разбора.
    let (code, why) = refused(&d.job(1, json!({"sha256": sha(&b)})), &good).await;
    assert!(code == 10 && why.starts_with("localhost: ") && !why.contains("SECRET"), "{code} {why}");
}

// B14: тишина. Мутация: ждать тело без срока → тест не кончается.

#[tokio::test]
async fn file_missing_interface_never_goes_direct() {
    let (p, d) = (pki(Validity::Ok), Dir::new("iface"));
    let (port, mut rx) = serve_once(p.server.clone(), ok(b"x")).await;
    for more in [json!({"interface": "awgm_missing0", "dns": ["10.2.0.1"]}), json!({"interface": "awgm_missing0"})] {
        let (code, why) = refused(&d.job(port, more), &p).await;
        assert!(code == 10 && why.contains("интерфейс"), "{code} {why}");
    }
    assert!(rx.try_recv().is_err() && d.untouched());
}
