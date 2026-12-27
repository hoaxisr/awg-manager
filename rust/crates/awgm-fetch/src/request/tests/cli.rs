use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use awgm_proto::fetch::exit;

use super::super::parse::bare_host;
use super::*;
use crate::testkit::{Validity, ok, pki, serve_once};

/// Приёмник, оставляющий в рантайме занятый поток, как зависший getaddrinfo.
struct Hang(Option<std::sync::mpsc::Receiver<()>>, Arc<std::sync::atomic::AtomicBool>);

impl Write for Hang {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        if let Some(rx) = self.0.take() {
            let ended = self.1.clone();
            tokio::task::spawn_blocking(move || {
                let _ = rx.recv_timeout(Duration::from_secs(10));
                ended.store(true, std::sync::atomic::Ordering::SeqCst);
            });
        }
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

#[tokio::test]
async fn run_cmd_does_not_wait_for_blocking_threads() {
    let p = pki(Validity::Ok);
    let (port, _) = serve_once(p.server, ok("hi")).await;
    let (done_tx, done) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let (_release, rx) = std::sync::mpsc::channel();
        let ended = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let mut out = Hang(Some(rx), ended.clone());
        let line = format!(r#"{{"method":"GET","url":"https://localhost:{port}/x"}}"#);
        let code = run_cmd(&[], line.as_bytes(), &RunConfig::new(p.roots), &mut out, &mut Vec::new());
        let _ = done_tx.send((code, out.0.is_none(), ended.load(std::sync::atomic::Ordering::SeqCst)));
    });
    assert_eq!(done.await.unwrap(), (exit::OK, true, false), "(код, поток занят, поток дождались)");
}

/// Отказ `run_cmd` до сети: код 2 и пустой stdout; возвращает stderr.
fn rejected(args: &[String], input: &[u8]) -> String {
    let mut out = Vec::new();
    let mut err = Vec::new();
    let code = run_cmd(args, input, &RunConfig::new(rustls::RootCertStore::empty()), &mut out, &mut err);
    assert_eq!(code, exit::USAGE);
    assert!(out.is_empty());
    String::from_utf8(err).unwrap()
}

#[test]
fn run_cmd_enforces_argv_stdin_limit_and_stderr_contract() {
    let e = rejected(&["https://example.test/SECRET".into()], b"");
    assert!(!e.contains("SECRET") && e.lines().count() == 1, "{e:?}");

    // Неверные поля (в т.ч. rejectPrivateIps) -> код 2, одна строка stderr без секретов.
    let e = rejected(
        &[],
        br#"{"method":"GET","url":"https://example.test/p?k=SECRET_URL","headers":{"Authorization":"Bearer SECRET_HDR"},"rejectPrivateIps":true}"#,
    );
    assert!(!e.contains("SECRET_URL") && !e.contains("SECRET_HDR") && e.lines().count() == 1, "{e:?}");

    // IPv6-литерал в URL принимается при разборе.
    let req = parse_request_line(br#"{"method":"GET","url":"https://[::1]:8443/v1"}"#).unwrap();
    assert_eq!(req.uri.host(), Some("[::1]"));
    assert_eq!(bare_host("[::1]"), "::1");
}
