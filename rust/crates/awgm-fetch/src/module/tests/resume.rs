//! `module` на пути `file`: докачка, подмена продолжения, интерфейс.

use super::*;
use crate::testkit::serve_seq;

/// Архив качается в свой каталог: всё, что в нём остаётся, видно.
struct Home(Tmp, Tmp);

impl Home {
    fn new(name: &str) -> Home {
        let h = Home(Tmp::new(&format!("{name}-home")), Tmp::new(&format!("{name}-dir")));
        std::fs::create_dir(&h.0.0).unwrap();
        h
    }

    fn req(&self, port: u16, sha: Option<&[u8]>, size: Option<u64>) -> Request {
        let mut r = req(url(port), &self.0, sha.map(hex), size);
        r.archive = self.0.0.join(".archive");
        r.dir = self.1.0.clone();
        r
    }

    fn ls(&self) -> Vec<String> {
        std::fs::read_dir(&self.0.0).unwrap().map(|e| e.unwrap().file_name().into_string().unwrap()).collect()
    }
}

/// Ответ, оборванный на `n` байт.
fn torn(b: &[u8], n: usize) -> Act {
    Act::Respond(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", b.len()), b[..n].to_vec())
}

/// Продолжение с байта `from` файла из `total` байт.
fn rest(from: usize, total: usize, tail: &[u8]) -> Act {
    let head = format!("HTTP/1.1 206 Partial Content\r\nContent-Range: bytes {from}-{}/{total}\r\nContent-Length: {}\r\n\r\n", total - 1, tail.len());
    Act::Respond(head, tail.to_vec())
}

#[tokio::test]
async fn module_resumes_after_cut() {
    let (b, p, h) = (pack(3000), pki(Validity::Ok), Home::new("m-resume"));
    let (len, n) = (b.len(), 1000);
    let (port, rx) = serve_seq(p.server, vec![torn(&b, n), rest(n, len, &b[n..])]).await;
    let cfg = RunConfig::new(p.roots);
    let r = h.req(port, Some(&b), Some(len as u64));
    let e = run(r.clone(), &cfg, &mut Vec::new()).await.unwrap_err();
    assert_eq!(e.code(), 10, "{e}");
    let part = format!(".archive.{}.part", &hex(&b)[..16]);
    assert_eq!(h.ls(), [part.as_str()]);
    assert_eq!(std::fs::read(h.0.0.join(&part)).unwrap(), b[..n]);
    let mut out = Vec::new();
    run(r, &cfg, &mut out).await.unwrap();
    assert_eq!(lines(&out).last(), Some(&Progress::Done { sha256: hex(&b), archive: len as u64, unpacked: 3000 }));
    assert_eq!(std::fs::read(h.1.0.join("manifest.json")).unwrap(), rnd(3000, 5));
    assert!(h.ls().is_empty(), "{:?}", h.ls());
    let second = rx.into_iter().nth(1).unwrap().await.unwrap().to_ascii_lowercase();
    assert!(second.contains("range: bytes=1000-\r\n"), "{second}");
}

#[tokio::test]
async fn module_swapped_continuation_is_not_an_archive() {
    let b = pack(3000);
    let (len, n) = (b.len(), 1000);
    let mut other = b.clone();
    other[len - 1] ^= 1;
    let longer = [&b[..], b"x"].concat();
    // Чужой хвост; другой размер в `Content-Range`; вместо продолжения — другой файл целиком.
    for (name, act) in [("tail", rest(n, len, &other[n..])), ("size", rest(n, len + 1, &longer[n..])), ("200", ok(&other)), ("200-size", ok(&longer))] {
        let (p, h) = (pki(Validity::Ok), Home::new(&format!("m-swap-{name}")));
        let (port, _) = serve_seq(p.server, vec![torn(&b, n), act]).await;
        let cfg = RunConfig::new(p.roots);
        let r = h.req(port, Some(&b), Some(len as u64));
        run(r.clone(), &cfg, &mut Vec::new()).await.unwrap_err();
        let e = run(r, &cfg, &mut Vec::new()).await.unwrap_err();
        assert_eq!(e.code(), 11, "{name}: {e}");
        assert!(h.ls().is_empty() && !h.1.0.exists(), "{name}: {:?}", h.ls());
    }
}

#[tokio::test]
async fn module_without_sum_leaves_nothing_after_cut() {
    let (b, p, h) = (pack(3000), pki(Validity::Ok), Home::new("m-nosum"));
    let (port, _) = serve_once(p.server, torn(&b, 1000)).await;
    assert_eq!(run(h.req(port, None, None), &RunConfig::new(p.roots), &mut Vec::new()).await.unwrap_err().code(), 10);
    assert!(h.ls().is_empty(), "{:?}", h.ls());
}

#[tokio::test]
async fn module_interface_reaches_the_socket() {
    let (b, p, h) = (pack(10), pki(Validity::Ok), Home::new("m-iface"));
    let (port, mut rx) = serve_once(p.server, ok(&b)).await;
    let cfg = RunConfig::new(p.roots);
    for dns in [None, Some(vec!["10.2.0.1".to_owned()])] {
        let mut r = h.req(port, Some(&b), None);
        (r.interface, r.dns) = (Some("awgmnone0".into()), dns);
        let e = run(r, &cfg, &mut Vec::new()).await.unwrap_err();
        assert!(e.code() == 10 && e.to_string().contains("интерфейс"), "{e}");
        assert!(rx.try_recv().is_err() && !h.1.0.exists());
    }
}

#[tokio::test]
async fn module_url_fragment_is_not_sent_and_bad_url_is_download() {
    let (b, p, h) = (pack(10), pki(Validity::Ok), Home::new("m-frag"));
    let (port, rx) = serve_once(p.server, ok(&b)).await;
    let cfg = RunConfig::new(p.roots);
    let mut r = h.req(port, None, None);
    r.source = Source::Url(format!("https://localhost:{port}/a#v1"));
    run(r.clone(), &cfg, &mut Vec::new()).await.unwrap();
    assert!(rx.await.unwrap().starts_with("GET /a HTTP/1.1\r\n"));
    r.source = Source::Url("https://localhost:99999/a".into());
    assert_eq!(run(r, &cfg, &mut Vec::new()).await.unwrap_err().code(), 10);
}
