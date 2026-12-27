use super::*;

#[tokio::test]
async fn module_http_errors_code_10() {
    let p = pki(Validity::Ok);
    let nf = Act::Respond("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(), vec![]);
    let cut = Act::Respond("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![b'x'; 500]);
    for (name, act) in [("404", nf), ("cut", cut)] {
        let (port, _) = serve_once(p.server.clone(), act).await;
        let a = Tmp::new("m-10");
        let mut out = Vec::new();
        let e = run(req(url(port), &a, None, None), &Opts::new(p.roots.clone()), &mut out).await.unwrap_err();
        assert!(matches!(e, Fail::Download(_)), "{name}: {e:?}");
        assert_eq!(e.code(), 10, "{name}");
        assert!(!a.0.exists() && !part_path(&a.0).exists(), "{name}");
    }
}

#[tokio::test]
async fn module_reason_has_no_url() {
    let p = pki(Validity::Ok);
    let nf = || Act::Respond("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(), vec![]);
    let redir = |loc: &str| Act::Respond(format!("HTTP/1.1 302 Found\r\nLocation: {loc}\r\nContent-Length: 0\r\n\r\n"), vec![]);
    let cases = [
        ("404", nf(), false),
        ("tls", ok("x"), true),
        ("redir-http", redir("http://localhost:1/p/SECRET?key=SECRET"), false),
        ("redir-bad", redir("ht!tp://x/p/SECRET"), false),
        ("redir-refused", redir("https://localhost:1/p/SECRET?key=SECRET"), false),
    ];
    for (name, act, selfsigned) in cases {
        let (port, _) = serve_once(p.server.clone(), act).await;
        let a = Tmp::new("m-url");
        let roots = if selfsigned { rustls::RootCertStore::empty() } else { p.roots.clone() };
        let e = run(req(url(port), &a, None, None), &Opts::new(roots), &mut Vec::new()).await.unwrap_err();
        let t = e.to_string();
        assert!(!t.contains("SECRET") && !t.contains("/p/"), "{name}: {t}");
        assert!(t.contains("localhost"), "{name}: {t}");
    }
    // Недоступный узел и негодная ссылка.
    let a = Tmp::new("m-url2");
    let r = req(Source::Url("https://localhost:1/p/SECRET?key=SECRET".into()), &a, None, None);
    let t = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err().to_string();
    assert!(!t.contains("SECRET") && !t.contains("/p/"), "{t}");
    let r = req(Source::Url("not a url /p/SECRET".into()), &a, None, None);
    let t = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err().to_string();
    assert!(!t.contains("SECRET") && !t.contains("/p/"), "{t}");
}

// B6. Мутации: `Cert` — как отказ сети; любой сбой рукопожатия — как `Cert` → красный.
#[tokio::test]
async fn module_cert_failure_code_14() {
    let (ny, ex, un) = (pki(Validity::NotYet), pki(Validity::Expired), pki(Validity::Ok));
    for (server, roots, text) in [(ny.server, ny.roots, "not valid yet"), (ex.server, ex.roots, "expired"), (un.server, rustls::RootCertStore::empty(), "UnknownIssuer")] {
        let (port, _) = serve_once(server, ok(b"x")).await;
        let a = Tmp::new("m-cert");
        let e = run(req(url(port), &a, None, None), &Opts::new(roots), &mut Vec::new()).await.unwrap_err();
        let t = e.to_string();
        assert!(e.code() == 14 && t.starts_with("localhost: tls: ") && t.contains(text), "{} {t}", e.code());
        assert!(!a.0.exists() && !part_path(&a.0).exists());
    }
    // Узел говорит не TLS: сертификат ни при чём.
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        let mut hello = [0; 4096];
        let _ = s.read(&mut hello).await;
        let _ = tokio::io::AsyncWriteExt::write_all(&mut s, b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
    });
    let e = run(req(url(port), &Tmp::new("m-plain"), None, None), &Opts::new(pki(Validity::Ok).roots), &mut Vec::new()).await.unwrap_err();
    assert!(e.code() == 10 && e.to_string().starts_with("localhost: tls: "), "{e:?}");
}

#[test]
fn module_bad_request_is_usage_without_values() {
    let e = parse_request(br#"{"source":"https://h/p/SECRET"}"#).unwrap_err();
    assert!(matches!(e, Fail::Usage(_)), "{e:?}");
    assert_eq!(e.code(), 2);
    assert!(!e.to_string().contains("SECRET"), "{e}");
    let good = r#"{"source":{"file":"/x"},"archive":"/a","dir":"/d","maxArchive":1,"maxUnpacked":2}"#;
    assert!(parse_request(good.as_bytes()).is_ok());
    // Не UTF-8, даже внутри строки: молча подменять нельзя.
    let bad = b"{\"source\":{\"file\":\"/x\xff\"},\"archive\":\"/a\",\"dir\":\"/d\",\"maxArchive\":1,\"maxUnpacked\":2}";
    let e = parse_request(bad).unwrap_err();
    assert_eq!(e.code(), 2, "{e:?}");
    assert_eq!(parse_request(b"\xff\xfe").unwrap_err().code(), 2);
}

#[test]
fn exit_code_for_enospc() {
    let e = io_fail("x", std::io::Error::from_raw_os_error(libc::ENOSPC));
    assert!(matches!(e, Fail::NoSpace(_)), "{e:?}");
    assert_eq!((e.code(), e.to_string().as_str()), (13, "x: закончилось место"));
    let os = || std::io::Error::from_raw_os_error(libc::EACCES);
    let e = io_fail("x", os());
    assert_eq!((e.code(), e.to_string()), (1, format!("x: {}", os())));
    // Запись при скачивании — тот же путь. Мутация: `Fs` — как отказ сети → код 10, красный.
    let e = download_fail("https://h/a", "h", FetchError::Fs(std::io::Error::from_raw_os_error(libc::ENOSPC)), true);
    assert_eq!((e.code(), e.to_string().as_str()), (13, "файл архива: закончилось место"));
    assert_eq!(Fail::Archive(String::new()).code(), 12);
}

#[tokio::test]
async fn module_stream_limit_without_length() {
    let b = body(301);
    let p = pki(Validity::Ok);
    let no_len = || Act::Respond("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".into(), b.clone());
    // Заявленный размер 300: лишний байт на потоке — Hash, не доходя до сверки.
    let (port, _) = serve_once(p.server.clone(), no_len()).await;
    let a = Tmp::new("m-stream");
    let e = run(req(url(port), &a, Some(hex(&b)), Some(300)), &Opts::new(p.roots.clone()), &mut Vec::new()).await.unwrap_err();
    assert!(matches!(e, Fail::Hash(_)), "{e:?}");
    assert!(e.to_string().contains("больше заявленного"), "{e}");
    assert!(!a.0.exists() && !part_path(&a.0).exists());
    // Размера нет, предел 100: Archive (12), и с длиной, и без.
    for act in [no_len(), ok(&b)] {
        let (port, _) = serve_once(p.server.clone(), act).await;
        let mut r = req(url(port), &a, None, None);
        r.max_archive = 100;
        let e = run(r, &Opts::new(p.roots.clone()), &mut Vec::new()).await.unwrap_err();
        assert!(matches!(e, Fail::Archive(_)), "{e:?}");
        assert_eq!(e.code(), 12);
        assert!(!a.0.exists() && !part_path(&a.0).exists());
    }
}

#[tokio::test]
async fn module_declared_size_over_limit_is_code_12() {
    // Сервера нет: отказ до сети.
    let a = Tmp::new("m-limit");
    std::fs::write(&a.0, "old").unwrap();
    let mut r = req(Source::Url("https://localhost:1/x".into()), &a, None, Some(101));
    r.max_archive = 100;
    let e = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err();
    assert!(matches!(e, Fail::Archive(_)), "{e:?}");
    assert_eq!(e.code(), 12);
    assert!(e.to_string().contains("101") && e.to_string().contains("100"), "{e}");
    assert!(!a.0.exists(), "старый архив убран");
}

#[tokio::test]
async fn module_reason_names_redirect_target() {
    let p = pki(Validity::Ok);
    let to = "HTTP/1.1 302 Found\r\nLocation: https://127.0.0.1:1/x\r\nContent-Length: 0\r\n\r\n".to_string();
    let (port, _) = serve_once(p.server, Act::Respond(to, vec![])).await;
    let a = Tmp::new("m-target");
    let e = run(req(url(port), &a, None, None), &Opts::new(p.roots), &mut Vec::new()).await.unwrap_err();
    let t = e.to_string();
    assert!(t.contains("127.0.0.1") && !t.contains("localhost"), "{t}");
}

#[tokio::test]
async fn module_failed_download_removes_stale_archive() {
    let p = pki(Validity::Ok);
    let nf = Act::Respond("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(), vec![]);
    let (port, _) = serve_once(p.server, nf).await;
    let a = Tmp::new("m-stale");
    std::fs::write(&a.0, "old").unwrap();
    run(req(url(port), &a, None, None), &Opts::new(p.roots), &mut Vec::new()).await.unwrap_err();
    assert!(!a.0.exists());
}
