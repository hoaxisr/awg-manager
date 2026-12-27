use super::*;

#[tokio::test]
async fn module_progress_is_sparse() {
    let b = pack("sparse", 2 << 20);
    let len = b.len() as u64;
    let p = pki(Validity::Ok);
    // Кусками по 1 КиБ: на проводе это сотни кусков.
    let (port, _) = serve_once(p.server, ok(&b)).await;
    let a = Tmp::new("m-sparse");
    let dir = Tmp::new("m-sparse-dir");
    let mut out = Vec::new();
    run(with_dir(req(url(port), &a, Some(hex(&b)), Some(len)), &dir), &Opts::new(p.roots), &mut out).await.unwrap();
    let d: Vec<_> = lines(&out).into_iter().filter(|l| matches!(l, Progress::Download { .. })).collect();
    assert!(d.len() <= 21 && d.len() >= 2, "{}", d.len());
    assert_eq!(d.last(), Some(&Progress::Download { done: len, total: len }));
    // Распаковка по кускам в 64 КиБ — тоже не строка на кусок; последняя — итог.
    let u: Vec<_> = lines(&out).into_iter().filter(|l| matches!(l, Progress::Unpack { .. })).collect();
    assert!(!u.is_empty() && u.len() <= 21, "{}", u.len());
    assert_eq!(u.last(), Some(&Progress::Unpack { done: 2 << 20, total: 2 << 20 }));
    // Тот же ход при кусках по 1 КиБ напрямую.
    let mut pace = Pace::new();
    let n = (0..1024u64).filter_map(|i| pace.step((i + 1) * 1024, 1 << 20)).count();
    assert!(n <= 20, "{n}");
}

#[tokio::test]
async fn module_file_source() {
    let b = pack("file", 300);
    let len = b.len() as u64;
    let src = Tmp::new("m-file-src");
    std::fs::write(&src.0, &b).unwrap();
    let a = Tmp::new("m-file-arc");
    let d = Tmp::new("m-file-dir");
    let mut out = Vec::new();
    let r = with_dir(req(Source::File(src.0.clone()), &a, Some(hex(&b)), Some(len)), &d);
    run(r, &Opts::new(rustls::RootCertStore::empty()), &mut out).await.unwrap();
    let l = lines(&out);
    assert_eq!(
        l,
        vec![
            Progress::Download { done: len, total: len },
            Progress::Verify,
            Progress::Unpack { done: 300, total: 300 },
            Progress::Done { sha256: hex(&b), archive: len, unpacked: 300 }
        ]
    );
    assert_eq!(std::fs::read(d.0.join("manifest.json")).unwrap(), rnd(300, 5));
    assert_eq!(std::fs::read(&src.0).unwrap(), b);
    assert!(!a.0.exists());
    // Несовпадение: исходный файл остаётся.
    let r = req(Source::File(src.0.clone()), &a, Some(HELLO_SHA.into()), None);
    let e = run(r, &Opts::new(rustls::RootCertStore::empty()), &mut Vec::new()).await.unwrap_err();
    assert_eq!(e.code(), 11);
    assert_eq!(std::fs::read(&src.0).unwrap(), b);
}

#[tokio::test]
async fn module_missing_archive_dir_is_code_1() {
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok("hello")).await;
    let mut a = Tmp::new("m-nodir");
    a.0 = std::env::temp_dir().join(format!("awgm-fetch-nodir-{}/a", std::process::id()));
    let e = run(req(url(port), &a, None, None), &Opts::new(p.roots), &mut Vec::new()).await.unwrap_err();
    assert!(matches!(e, Fail::Other(_)), "{e:?}");
    assert_eq!(e.code(), 1);
}

#[tokio::test]
async fn module_total_falls_back_to_declared_size() {
    let b = pack("nolen", 1 << 20);
    let p = pki(Validity::Ok);
    // Без Content-Length: тело до закрытия соединения.
    let (port, _) = serve_once(p.server, Act::Respond("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".into(), b.clone())).await;
    let a = Tmp::new("m-nolen");
    let dir = Tmp::new("m-nolen-dir");
    let mut out = Vec::new();
    run(with_dir(req(url(port), &a, Some(hex(&b)), Some(b.len() as u64)), &dir), &Opts::new(p.roots), &mut out).await.unwrap();
    let d: Vec<_> = lines(&out).into_iter().filter(|l| matches!(l, Progress::Download { .. })).collect();
    assert!(d.len() > 2 && d.len() <= 21, "{}", d.len());
}

#[tokio::test]
async fn module_unpack_lines_need_declared_size() {
    // `total` у `unpack` — предел, а не размер: без `size` строка одна, итоговая.
    let n = 2 << 20;
    let b = pack("tot", n);
    let src = Tmp::new("m-tot-src");
    std::fs::write(&src.0, &b).unwrap();
    for (size, want_many) in [(None, false), (Some(b.len() as u64), true)] {
        let a = Tmp::new("m-tot-arc");
        let d = Tmp::new("m-tot-dir");
        let mut r = with_dir(req(Source::File(src.0.clone()), &a, None, size), &d);
        r.max_unpacked = n as u64;
        let mut out = Vec::new();
        run(r, &Opts::new(rustls::RootCertStore::empty()), &mut out).await.unwrap();
        let u: Vec<_> = lines(&out).into_iter().filter(|l| matches!(l, Progress::Unpack { .. })).collect();
        assert_eq!(u.last(), Some(&Progress::Unpack { done: n as u64, total: n as u64 }));
        assert_eq!(u.len() > 1, want_many, "{size:?}: {}", u.len());
    }
}
