use std::time::Duration;

use super::*;
use crate::testkit::{Act, Pki, Tmp, Validity, fast, ok, pki, redirect, serve_once, serve_seq};

/// Загрузка с пределом `max`, без хода; итог — сколько байт.
async fn fetch_max(url: &str, out: &Path, opts: &Opts, max: u64) -> Result<u64, FetchError> {
    Ok(download_from(url, out, opts, max, &mut |_, _| Ok(()), &mut String::new()).await?.bytes)
}

async fn fetch_with(url: &str, out: &Path, opts: &Opts) -> Result<u64, FetchError> {
    fetch_max(url, out, opts, 1 << 20).await
}

/// Перенаправление на http — отказ `Scheme`.
async fn assert_refuses_http(p: Pki, out: &Tmp) {
    let (a, _) = serve_once(p.server, redirect("http://localhost:1/g")).await;
    let r = fetch_with(&format!("https://localhost:{a}/f"), &out.0, &Opts::new(p.roots)).await;
    assert!(matches!(r, Err(FetchError::Scheme)), "{r:?}");
}

#[tokio::test]
async fn fetch_user_agent_has_no_version() {
    let p = pki(Validity::Ok);
    let (port, rx) = serve_once(p.server, ok("x")).await;
    let out = Tmp::new("ua");
    fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await.unwrap();
    let req = rx.await.unwrap().to_ascii_lowercase();
    assert!(req.contains("user-agent: awgm-fetch\r\n"), "{req}");
}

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
async fn fetch_follows_relative_redirects() {
    let p = pki(Validity::Ok);
    // `/путь` — на тот же узел: второе соединение к тому же серверу.
    let (a, rx) = serve_seq(p.server.clone(), vec![redirect("/g/h"), ok("same")]).await;
    let out = Tmp::new("rel-path");
    let n = fetch_with(&format!("https://localhost:{a}/f"), &out.0, &Opts::new(p.roots.clone())).await.unwrap();
    assert_eq!((n, std::fs::read(&out.0).unwrap()), (4, b"same".to_vec()));
    let second = rx.into_iter().nth(1).unwrap().await.unwrap();
    assert!(second.starts_with("GET /g/h HTTP/1.1"), "{second}");
    // `//узел` — на другой узел, схема https.
    let (b, _) = serve_once(p.server.clone(), ok("other")).await;
    let (a, _) = serve_once(p.server.clone(), redirect(&format!("//localhost:{b}/g"))).await;
    let out = Tmp::new("rel-host");
    fetch_with(&format!("https://localhost:{a}/f"), &out.0, &Opts::new(p.roots.clone())).await.unwrap();
    assert_eq!(std::fs::read(&out.0).unwrap(), b"other");
    // http по-прежнему запрещён, и в абсолютной, и в относительной форме не обойти.
    assert_refuses_http(p, &out).await;
}

#[tokio::test]
async fn fetch_rejects_declared_size_before_creating_file() {
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok("hello")).await;
    // Каталога нет: создание файла дало бы Fs, а не TooLarge.
    let out = std::env::temp_dir().join(format!("awgm-fetch-nodir-{}/a", std::process::id()));
    let r = fetch_max(&format!("https://localhost:{port}/f"), &out, &Opts::new(p.roots), 3).await;
    assert!(matches!(r, Err(FetchError::TooLarge)), "{r:?}");
}

#[tokio::test]
async fn write_body_reports_enospc_of_last_write() {
    // /dev/full: каждая запись — ENOSPC, но write_all у tokio этого не видит, пока не flush.
    let mut f = tokio::fs::OpenOptions::new().write(true).open("/dev/full").await.unwrap();
    let body = http_body_util::Full::new(hyper::body::Bytes::from(vec![7u8; 5000]));
    let r = write_body(body, &mut f, Duration::from_secs(5), 1 << 20, 5000, Sum::default(), &mut |_, _| Ok(())).await;
    assert!(matches!(&r, Err(FetchError::Fs(e)) if e.raw_os_error() == Some(libc::ENOSPC)), "{:?}", r.err());
}

#[test]
fn part_name_appends_suffix() {
    assert_eq!(part_path(Path::new("/a/m.tar.zst")), Path::new("/a/m.tar.zst.part"));
    assert_eq!(part_path(Path::new("/a/m.tar.gz")), Path::new("/a/m.tar.gz.part"));
    assert_eq!(part_path(Path::new("/a/x.part")), Path::new("/a/x.part.part"));
}

#[tokio::test]
async fn fetch_ok_with_trusted_root() {
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok("hello")).await;
    let out = Tmp::new("ok.tar.zst");
    let n = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await.unwrap();
    assert_eq!(n, 5);
    assert_eq!(std::fs::read(&out.0).unwrap(), b"hello");
    assert!(!part_path(&out.0).exists());
}

#[tokio::test]
async fn fetch_sends_host_with_port() {
    let p = pki(Validity::Ok);
    let (port, rx) = serve_once(p.server, ok("x")).await;
    let out = Tmp::new("host");
    fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await.unwrap();
    let req = rx.await.unwrap().to_ascii_lowercase();
    assert!(req.contains(&format!("host: localhost:{port}\r\n")), "{req}");
}

#[tokio::test]
async fn fetch_rejects_self_signed() {
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok("hello")).await;
    let out = Tmp::new("selfsigned");
    let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::web()).await;
    assert!(matches!(r, Err(FetchError::Cert(_))), "{r:?}");
    assert!(!out.0.exists());
}

#[tokio::test]
async fn fetch_failure_keeps_existing_files() {
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok("hello")).await;
    let out = Tmp::new("keep");
    std::fs::write(&out.0, "old").unwrap();
    std::fs::write(part_path(&out.0), "foreign").unwrap();
    let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::web()).await;
    assert!(matches!(r, Err(FetchError::Cert(_))), "{r:?}");
    assert_eq!(std::fs::read_to_string(&out.0).unwrap(), "old");
    assert_eq!(std::fs::read_to_string(part_path(&out.0)).unwrap(), "foreign");
}

#[tokio::test]
async fn fetch_rejects_expired() {
    let p = pki(Validity::Expired);
    let (port, _) = serve_once(p.server, ok("hello")).await;
    let out = Tmp::new("expired");
    let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await;
    assert!(matches!(&r, Err(FetchError::Cert(m)) if m.contains("expired")), "{r:?}");
    assert!(!out.0.exists());
}

#[tokio::test]
async fn fetch_rejects_not_yet_valid() {
    let p = pki(Validity::NotYet);
    let (port, _) = serve_once(p.server, ok("hello")).await;
    let out = Tmp::new("notyet");
    let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await;
    assert!(matches!(&r, Err(FetchError::Cert(m)) if m.contains("not valid yet")), "{r:?}");
    assert!(!out.0.exists());
}

#[tokio::test]
async fn fetch_no_partial_file() {
    let p = pki(Validity::Ok);
    let act = Act::Respond("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![b'x'; 500]);
    let (port, _) = serve_once(p.server, act).await;
    let out = Tmp::new("partial");
    let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await;
    assert!(r.is_err());
    assert!(!out.0.exists());
    assert!(!part_path(&out.0).exists());
}

#[tokio::test]
async fn fetch_times_out_on_silent_server() {
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, Act::Silent).await;
    let out = Tmp::new("silent");
    let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &fast(p.roots)).await;
    assert!(matches!(r, Err(FetchError::Timeout)), "{r:?}");
    assert!(!out.0.exists());
}

#[tokio::test]
async fn fetch_times_out_mid_body() {
    let p = pki(Validity::Ok);
    let act = Act::Stall("HTTP/1.1 200 OK\r\nContent-Length: 1000\r\n\r\n".into(), vec![b'x'; 10]);
    let (port, _) = serve_once(p.server, act).await;
    let out = Tmp::new("stall");
    let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &fast(p.roots)).await;
    assert!(matches!(r, Err(FetchError::Timeout)), "{r:?}");
    assert!(!out.0.exists());
    assert!(!part_path(&out.0).exists());
}

#[tokio::test]
async fn fetch_rejects_too_large() {
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok("hello")).await;
    let out = Tmp::new("large");
    let r = fetch_max(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots), 3).await;
    assert!(matches!(r, Err(FetchError::TooLarge)), "{r:?}");
    assert!(!out.0.exists());
}

#[tokio::test]
async fn fetch_rejects_too_large_without_length() {
    let p = pki(Validity::Ok);
    // Без Content-Length: предел держит проверка на потоке.
    let act = Act::Respond("HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n".into(), b"hello".to_vec());
    let (port, _) = serve_once(p.server, act).await;
    let out = Tmp::new("large-nolen");
    let r = fetch_max(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots), 3).await;
    assert!(matches!(r, Err(FetchError::TooLarge)), "{r:?}");
    assert!(!out.0.exists() && !part_path(&out.0).exists());
}

#[tokio::test]
async fn fetch_follows_https_redirect() {
    let p = pki(Validity::Ok);
    let (b, _) = serve_once(p.server.clone(), ok("final")).await;
    let (a, _) = serve_once(p.server, redirect(&format!("https://localhost:{b}/g"))).await;
    let out = Tmp::new("redirect");
    let n = fetch_with(&format!("https://localhost:{a}/f"), &out.0, &Opts::new(p.roots)).await.unwrap();
    assert_eq!(n, 5);
    assert_eq!(std::fs::read(&out.0).unwrap(), b"final");
}

#[tokio::test]
async fn fetch_refuses_redirect_to_http() {
    let p = pki(Validity::Ok);
    assert_refuses_http(p, &Tmp::new("redir-http")).await;
}

#[tokio::test]
async fn fetch_limits_redirects() {
    let p = pki(Validity::Ok);
    let (a, _) = serve_once(p.server, redirect("https://localhost:1/g")).await;
    let out = Tmp::new("redir-limit");
    let opts = Opts { max_redirects: 0, ..Opts::new(p.roots) };
    let r = fetch_with(&format!("https://localhost:{a}/f"), &out.0, &opts).await;
    assert!(matches!(r, Err(FetchError::TooManyRedirects)), "{r:?}");
}

#[tokio::test]
async fn fetch_rejects_http_status() {
    let p = pki(Validity::Ok);
    let act = Act::Respond("HTTP/1.1 404 Not Found\r\nContent-Length: 0\r\n\r\n".into(), vec![]);
    let (port, _) = serve_once(p.server, act).await;
    let out = Tmp::new("404");
    let r = fetch_with(&format!("https://localhost:{port}/f"), &out.0, &Opts::new(p.roots)).await;
    assert!(matches!(r, Err(FetchError::Http(404))), "{r:?}");
    assert!(!out.0.exists());
}

#[tokio::test]
async fn fetch_rejects_http_scheme() {
    let r = fetch_with("http://example.com/", &Tmp::new("scheme").0, &Opts::web()).await;
    assert!(matches!(r, Err(FetchError::Scheme)), "{r:?}");
}

#[tokio::test]
async fn fetch_rejects_invalid_url() {
    for u in ["not a url", "https://", "https:///path", "https://localhost:99999/f", "https://u:p@localhost:1/f"] {
        let r = fetch_with(u, &Tmp::new("badurl").0, &Opts::web()).await;
        assert!(matches!(r, Err(FetchError::InvalidUrl)), "{u}: {r:?}");
    }
}
