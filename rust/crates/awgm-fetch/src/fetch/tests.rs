use std::time::Duration;

use super::*;

#[test]
fn resolve_location_forms() {
    let base: hyper::Uri = "https://h:8443/a/b/c?q=1".parse().unwrap();
    let r = |l: &str| resolve(&base, l).map(|u| u.to_string());
    for (loc, want) in [
        ("https://x/y", "https://x/y"),
        ("https://x/y#f", "https://x/y"),
        ("//x:1/y", "https://x:1/y"),
        ("//x:1/y#f", "https://x:1/y"),
        ("/y?k=1", "https://h:8443/y?k=1"),
        ("y", "https://h:8443/a/b/y"),
        ("y/z", "https://h:8443/a/b/y/z"),
        ("y#f", "https://h:8443/a/b/y"),
        ("?k=2", "https://h:8443/a/b/c?k=2"),
        ("#f", "https://h:8443/a/b/c?q=1"),
        ("../x", "https://h:8443/a/x"),
        ("./x", "https://h:8443/a/b/x"),
        ("../../../x", "https://h:8443/x"),
        ("/a/./b/../c", "https://h:8443/a/c"),
        ("..", "https://h:8443/a/"),
        ("y?u=https://z/", "https://h:8443/a/b/y?u=https://z/"),
        ("?u=https://z/", "https://h:8443/a/b/c?u=https://z/"),
    ] {
        assert_eq!(r(loc).unwrap(), want, "{loc}");
    }
    let root: hyper::Uri = "https://h".parse().unwrap();
    assert_eq!(resolve(&root, "y").unwrap().to_string(), "https://h/y");
    assert_eq!(resolve(&root, "?k").unwrap().to_string(), "https://h/?k");
    assert!(matches!(r(""), Err(FetchError::InvalidUrl)));
    for loc in ["http://x/y", "ftp://x/y", "mailto:x", "javascript:alert(1)"] {
        assert!(matches!(r(loc), Err(FetchError::Scheme)), "{loc}: {:?}", r(loc));
    }
}

#[tokio::test]
async fn write_body_reports_enospc_of_last_write() {
    // /dev/full: каждая запись — ENOSPC, но write_all у tokio этого не видит, пока не flush.
    let mut f = tokio::fs::OpenOptions::new().write(true).open("/dev/full").await.unwrap();
    let body = http_body_util::Full::new(hyper::body::Bytes::from(vec![7u8; 5000]));
    let r = write_body(body, &mut f, Duration::from_secs(5), 1 << 20, 5000, Sum::default(), &mut |_, _| Ok(())).await;
    assert!(matches!(&r, Err(FetchError::Fs(e)) if e.raw_os_error() == Some(libc::ENOSPC)), "{:?}", r.err());
}
