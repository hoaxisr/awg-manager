//! Офлайн-тесты публичного CLI-контракта `awgm-fetch request` и `file` (MODULES.md §8).

use std::io::{BufRead, Write};
use std::process::{Command, Output, Stdio};
use std::sync::Arc;

use awgm_proto::fetch::exit;
use rcgen::{CertificateParams, KeyPair};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_awgm-fetch")
}

fn run_cli(args: &[&str], stdin_bytes: &[u8]) -> Output {
    let mut child = Command::new(bin())
        .args(args)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn awgm-fetch");
    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(stdin_bytes);
    }
    child.wait_with_output().expect("wait awgm-fetch")
}

async fn run_cli_async(args: Vec<String>, stdin_bytes: Vec<u8>) -> Output {
    let (tx, rx) = tokio::sync::oneshot::channel();
    std::thread::spawn(move || {
        let arg_refs: Vec<&str> = args.iter().map(String::as_str).collect();
        let out = run_cli(&arg_refs, &stdin_bytes);
        let _ = tx.send(out);
    });
    rx.await.expect("cli thread finished")
}

fn assert_single_line_stderr_without_secrets(out: &Output, secrets: &[&str]) {
    let stderr = String::from_utf8_lossy(&out.stderr);
    let trimmed = stderr.trim_end_matches(['\r', '\n']);
    assert!(!trimmed.is_empty(), "ожидалась причина отказа в stderr");
    assert!(!trimmed.contains('\n'), "stderr должен быть одной строкой: {stderr:?}");
    for secret in secrets {
        assert!(!stderr.contains(secret), "утечка секрета {secret:?} в stderr: {stderr:?}");
    }
}

fn self_signed_server() -> rustls::ServerConfig {
    let key = KeyPair::generate().unwrap();
    let params = CertificateParams::new(vec!["localhost".into()]).unwrap();
    let cert = params.self_signed(&key).unwrap();
    rustls::ServerConfig::builder_with_provider(Arc::new(rustls_rustcrypto::provider()))
        .with_safe_default_protocol_versions()
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(
            vec![cert.der().clone()],
            rustls::pki_types::PrivateKeyDer::Pkcs8(key.serialize_der().into()),
        )
        .unwrap()
}

#[test]
fn cli_rejects_legacy_json_flag_and_extra_request_args() {
    // `--json` не поддерживается (MODULES.md §8).
    let out = run_cli(&["--json"], br#"{"method":"GET","url":"https://example.test/"}"#);
    assert_eq!(out.status.code(), Some(i32::from(exit::USAGE)));
    assert!(out.stdout.is_empty());

    // В argv только имя подкоманды `request`, без лишних аргументов.
    let out = run_cli(&["request", "https://example.test/SECRET"], b"");
    assert_eq!(out.status.code(), Some(i32::from(exit::USAGE)));
    assert!(out.stdout.is_empty());
    assert_single_line_stderr_without_secrets(&out, &["SECRET"]);

    let out = run_cli(&["module", "extra"], b"");
    assert_eq!(out.status.code(), Some(i32::from(exit::USAGE)));
    let out = run_cli(&[], b"");
    assert_eq!(out.status.code(), Some(i32::from(exit::USAGE)));

    // Ссылка и файл в argv: отказ, ссылка не повторяется, файла нет.
    let f = std::env::temp_dir().join(format!("awgm-fetch-argv-{}", std::process::id()));
    let out = run_cli(&["https://127.0.0.1:1/p?k=SECRET", f.to_str().unwrap()], b"");
    assert_eq!(out.status.code(), Some(i32::from(exit::USAGE)));
    assert!(out.stdout.is_empty() && !f.exists());
    assert_single_line_stderr_without_secrets(&out, &["SECRET", "127.0.0.1"]);
}

#[test]
fn cli_request_negative_validation_cases_exit_2_without_secret_leaks() {
    let secrets = ["SECRET_URL_TOKEN", "SECRET_HDR_VAL", "SECRET_REQ_BODY"];
    let cases = [
        // Неизвестное поле, включая запрещённый rejectPrivateIps.
        r#"{"method":"GET","url":"https://example.test/p?k=SECRET_URL_TOKEN","headers":{"Authorization":"Bearer SECRET_HDR_VAL"},"body":"SECRET_REQ_BODY","rejectPrivateIps":true}"#,
        // Многострочный JSON.
        "{\n\"method\":\"GET\",\n\"url\":\"https://example.test/p?k=SECRET_URL_TOKEN\"\n}",
        // Две строки на stdin.
        "{\"method\":\"GET\",\"url\":\"https://example.test/p?k=SECRET_URL_TOKEN\"}\n{\"method\":\"GET\",\"url\":\"https://example.test/\"}",
        // HTTP вместо HTTPS.
        r#"{"method":"GET","url":"http://example.test/p?k=SECRET_URL_TOKEN","headers":{"Authorization":"Bearer SECRET_HDR_VAL"}}"#,
        // interface без dns.
        r#"{"method":"GET","url":"https://example.test/p?k=SECRET_URL_TOKEN","interface":"wg0"}"#,
        // dns без interface.
        r#"{"method":"GET","url":"https://example.test/p?k=SECRET_URL_TOKEN","dns":["10.2.0.1"]}"#,
        // Пустой dns.
        r#"{"method":"GET","url":"https://example.test/p?k=SECRET_URL_TOKEN","interface":"wg0","dns":[]}"#,
        // Превышение пределов max / timeoutSec / redirects.
        r#"{"method":"GET","url":"https://example.test/p?k=SECRET_URL_TOKEN","max":16777217}"#,
        r#"{"method":"GET","url":"https://example.test/p?k=SECRET_URL_TOKEN","timeoutSec":301}"#,
        r#"{"method":"GET","url":"https://example.test/p?k=SECRET_URL_TOKEN","redirects":6}"#,
        // redirects запрещены для POST.
        r#"{"method":"POST","url":"https://example.test/p?k=SECRET_URL_TOKEN","body":"SECRET_REQ_BODY","redirects":1}"#,
        // Запрещённый заголовок Host.
        r#"{"method":"GET","url":"https://example.test/p?k=SECRET_URL_TOKEN","headers":{"Host":"evil.test","Authorization":"Bearer SECRET_HDR_VAL"}}"#,
    ];
    for case in cases {
        let out = run_cli(&["request"], case.as_bytes());
        assert_eq!(out.status.code(), Some(i32::from(exit::USAGE)), "case: {case}");
        assert!(out.stdout.is_empty(), "case: {case}");
        assert_single_line_stderr_without_secrets(&out, &secrets);
    }
}

#[tokio::test]
async fn cli_request_untrusted_cert_exits_14_without_secret_leaks() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let acceptor = tokio_rustls::TlsAcceptor::from(Arc::new(self_signed_server()));
    let server = tokio::spawn(async move {
        let (stream, _) = listener.accept().await.unwrap();
        let _ = acceptor.accept(stream).await;
    });

    let payload = format!(
        "{{\"method\":\"POST\",\"url\":\"https://localhost:{port}/v1/api?tok=SECRET_URL_TOKEN\",\"headers\":{{\"Authorization\":\"Bearer SECRET_HDR_VAL\"}},\"body\":\"SECRET_REQ_BODY\"}}\n"
    );
    let out = run_cli_async(vec!["request".into()], payload.into_bytes()).await;
    let _ = server.await;

    assert_eq!(out.status.code(), Some(i32::from(exit::TLS)), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty());
    assert_single_line_stderr_without_secrets(&out, &["localhost", "SECRET_URL_TOKEN", "SECRET_HDR_VAL", "SECRET_REQ_BODY"]);
}

#[tokio::test]
async fn cli_request_network_error_exits_10_without_secret_leaks() {
    // Привязываемся и сразу закрываем, чтобы получить свободный неслушающий порт на loopback.
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    drop(listener);

    let payload = format!(
        "{{\"method\":\"GET\",\"url\":\"https://127.0.0.1:{port}/p?tok=SECRET_URL_TOKEN\",\"headers\":{{\"Authorization\":\"Bearer SECRET_HDR_VAL\"}},\"timeoutSec\":5}}\n"
    );
    let out = run_cli_async(vec!["request".into()], payload.into_bytes()).await;
    assert_eq!(out.status.code(), Some(i32::from(exit::DOWNLOAD)), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty());
    assert_single_line_stderr_without_secrets(&out, &["127.0.0.1", "SECRET_URL_TOKEN", "SECRET_HDR_VAL"]);
}

#[tokio::test]
async fn cli_request_plain_tcp_close_during_tls_exits_10_not_14() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let server = tokio::spawn(async move {
        let (mut stream, _) = listener.accept().await.unwrap();
        let mut buf = [0u8; 64];
        let _ = stream.read(&mut buf).await;
        let _ = stream.shutdown().await;
    });

    let payload = format!(
        "{{\"method\":\"GET\",\"url\":\"https://localhost:{port}/p?tok=SECRET_URL_TOKEN\",\"timeoutSec\":5}}\n"
    );
    let out = run_cli_async(vec!["request".into()], payload.into_bytes()).await;
    let _ = server.await;
    assert_eq!(out.status.code(), Some(i32::from(exit::DOWNLOAD)), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty());
    assert_single_line_stderr_without_secrets(&out, &["localhost", "SECRET_URL_TOKEN"]);
}

#[tokio::test]
async fn cli_request_missing_interface_fails_closed_exits_10() {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    let (hit_tx, mut hit_rx) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(async move {
        if listener.accept().await.is_ok() {
            let _ = hit_tx.send(());
        }
    });

    let payload = format!(
        "{{\"method\":\"GET\",\"url\":\"https://127.0.0.1:{port}/p?tok=SECRET_URL_TOKEN\",\"interface\":\"awgm_missing0\",\"dns\":[\"10.2.0.1\"],\"timeoutSec\":5}}\n"
    );
    let out = run_cli_async(vec!["request".into()], payload.into_bytes()).await;
    server.abort();
    assert_eq!(out.status.code(), Some(i32::from(exit::DOWNLOAD)), "stderr: {}", String::from_utf8_lossy(&out.stderr));
    assert!(out.stdout.is_empty());
    assert!(hit_rx.try_recv().is_err(), "при недоступном интерфейсе прямого подключения быть не должно");
    assert_single_line_stderr_without_secrets(&out, &["127.0.0.1", "SECRET_URL_TOKEN"]);
}

#[test]
fn cli_file_bad_requests_exit_2_without_secret_leaks() {
    let bad = br#"{"url":"https://example.test/p?k=SECRET","out":"/tmp/x","max":1,"headers":{"X-T":"SECRET"},"x":1}"#;
    for (args, stdin) in [(&["file", "https://example.test/SECRET"][..], &b""[..]), (&["file"], bad), (&["file"], b"")] {
        let out = run_cli(args, stdin);
        assert_eq!(out.status.code(), Some(i32::from(exit::USAGE)), "{args:?}");
        assert!(out.stdout.is_empty());
        assert_single_line_stderr_without_secrets(&out, &["SECRET", "example.test"]);
    }
}

/// Слушатель и запрос `sub` к нему; TLS узел не начинает, и процесс ждёт его.
async fn hanging(sub: &str) -> (TcpListener, String) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("https://{}/p?k=SECRET", listener.local_addr().unwrap());
    let out = std::env::temp_dir().join(format!("awgm-fetch-hang-{}", std::process::id()));
    let req = match sub {
        "file" => serde_json::json!({"url": url, "out": out, "max": 1}),
        _ => serde_json::json!({"method": "GET", "url": url}),
    };
    (listener, req.to_string())
}

// B21. Мутация: не слушать SIGTERM → процесс убит сигналом, кода нет, красный.
#[tokio::test]
async fn cli_file_sigterm_exits_10() {
    let (listener, req) = hanging("file").await;
    let mut child = Command::new(bin()).arg("file").stdin(Stdio::piped()).stdout(Stdio::piped()).stderr(Stdio::piped()).spawn().unwrap();
    child.stdin.take().unwrap().write_all(req.as_bytes()).unwrap();
    let _conn = listener.accept().await.unwrap();
    // SAFETY: системный вызов без указателей; процесс ещё не подобран.
    assert_eq!(unsafe { libc::kill(child.id() as i32, libc::SIGTERM) }, 0);
    let out = tokio::task::spawn_blocking(move || child.wait_with_output().unwrap()).await.unwrap();
    assert_eq!((out.status.code(), String::from_utf8_lossy(&out.stderr).as_ref()), (Some(i32::from(exit::DOWNLOAD)), "прервано\n"));
}

// B21: запустивший убит. Мутация: не просить сигнал → процесс доживает до своего срока и выходит
// кодом 10, красный.
#[tokio::test]
async fn cli_dies_with_parent() {
    // Осиротевший процесс достаётся тесту, а не init: виден его конец.
    // SAFETY: системный вызов без указателей.
    assert_eq!(unsafe { libc::prctl(libc::PR_SET_CHILD_SUBREAPER, 1 as libc::c_ulong) }, 0);
    for sub in ["file", "request"] {
        let (listener, req) = hanging(sub).await;
        let input = std::env::temp_dir().join(format!("awgm-fetch-orphan-{}-{sub}", std::process::id()));
        std::fs::write(&input, req).unwrap();
        let mut sh = Command::new("sh").args(["-c", "\"$0\" \"$1\" <\"$2\" & echo $!; wait", bin(), sub]).arg(&input).stdout(Stdio::piped()).spawn().unwrap();
        let mut pid = String::new();
        std::io::BufReader::new(sh.stdout.take().unwrap()).read_line(&mut pid).unwrap();
        let pid: i32 = pid.trim().parse().unwrap();
        let _conn = listener.accept().await.unwrap();
        sh.kill().unwrap();
        sh.wait().unwrap();
        let status = tokio::task::spawn_blocking(move || {
            let mut st = 0;
            // SAFETY: st живёт до конца вызова.
            assert_eq!(unsafe { libc::waitpid(pid, &raw mut st, 0) }, pid);
            st
        });
        let status = status.await.unwrap();
        std::fs::remove_file(&input).unwrap();
        assert!(libc::WIFSIGNALED(status) && libc::WTERMSIG(status) == libc::SIGKILL, "{sub}: {status:#x}");
    }
}
