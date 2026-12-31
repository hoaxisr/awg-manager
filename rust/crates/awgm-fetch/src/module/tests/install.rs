use super::*;

#[tokio::test]
async fn module_end_to_end_unpacks_and_removes_archive() {
    let b = pack(300);
    let len = b.len() as u64;
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok(&b)).await;
    let a = Tmp::new("m-ok");
    let d = Tmp::new("m-ok-dir");
    let mut out = Vec::new();
    let r = with_dir(req(url(port), &a, Some(hex(&b)), Some(len)), &d);
    run(r, &RunConfig::new(p.roots), &mut out).await.unwrap();
    assert!(!a.0.exists() && a.parts().next().is_none(), "архив остался");
    assert_eq!(std::fs::read(d.0.join("manifest.json")).unwrap(), rnd(300, 5));
    let l = lines(&out);
    let n = l.len();
    assert_eq!(l[n - 4], Progress::Download { done: len, total: len });
    assert_eq!(l[n - 3], Progress::Verify);
    assert_eq!(l[n - 2], Progress::Unpack { done: 300, total: 300 });
    assert_eq!(l[n - 1], Progress::Done { sha256: hex(&b), archive: len, unpacked: 300 });
}

#[tokio::test]
async fn module_unpack_failure_removes_archive_and_dir() {
    // Хэш верен, но это не архив: отказ распаковки, как и сверки, убирает скачанное.
    let b = body(300);
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok(&b)).await;
    let a = Tmp::new("m-badtar");
    let d = Tmp::new("m-badtar-dir");
    let e = run(with_dir(req(url(port), &a, Some(hex(&b)), None), &d), &RunConfig::new(p.roots), &mut Vec::new()).await.unwrap_err();
    assert_eq!(e.code(), 12, "{e:?}");
    assert!(!a.0.exists() && !d.0.exists());
}

#[tokio::test]
async fn module_hash_mismatch_code_11() {
    let b = body(300);
    let good = hex(&b);
    let mut bad = good.clone();
    bad.replace_range(0..1, if good.starts_with('0') { "1" } else { "0" });
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok(&b)).await;
    let a = Tmp::new("m-hash");
    let mut out = Vec::new();
    let e = run(req(url(port), &a, Some(bad.clone()), None), &RunConfig::new(p.roots), &mut out).await.unwrap_err();
    assert!(matches!(e, Fail::Hash(_)), "{e:?}");
    assert_eq!(e.code(), 11);
    let t = e.to_string();
    assert!(t.contains(&good) && t.contains(&bad), "{t}");
    assert!(!a.0.exists() && a.parts().next().is_none());
}

#[tokio::test]
async fn module_size_mismatch_code_11() {
    // (тело, заявленный размер): меньше, больше, и лишний байт сверх заявленного.
    for (n, size) in [(300usize, 299u64), (300, 301), (301, 300)] {
        let b = body(n);
        let p = pki(Validity::Ok);
        let (port, _) = serve_once(p.server, ok(&b)).await;
        let a = Tmp::new("m-size");
        let mut out = Vec::new();
        let e = run(req(url(port), &a, Some(hex(&b)), Some(size)), &RunConfig::new(p.roots), &mut out).await.unwrap_err();
        assert!(matches!(e, Fail::Hash(_)), "{n}/{size}: {e:?}");
        assert_eq!(e.code(), 11);
        assert!(!a.0.exists() && a.parts().next().is_none(), "{n}/{size}");
        // Здесь длина известна: отказ по Content-Length до файла; поток без длины — в `module_stream_limit_without_length`.
        assert!(e.to_string().contains(&format!("размер {n} вместо {size}")), "{n}/{size}: {e}");
    }
}

#[tokio::test]
async fn module_unknown_hash_is_reported() {
    let b = pack(10);
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok(&b)).await;
    let a = Tmp::new("m-unk");
    let d = Tmp::new("m-unk-dir");
    let mut out = Vec::new();
    run(with_dir(req(url(port), &a, None, None), &d), &RunConfig::new(p.roots), &mut out).await.unwrap();
    let l = lines(&out);
    assert_eq!(l.last(), Some(&Progress::Done { sha256: hex(&b), archive: b.len() as u64, unpacked: 10 }));
}
