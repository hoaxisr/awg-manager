//! Интеграционные тесты реального собранного бинаря `awgm-firefox` с OS `--ready-fd 3`.

use std::io::{self, Read, Write};
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};

const BIN: &str = env!("CARGO_BIN_EXE_awgm-firefox");

fn create_ready_pipe() -> (OwnedFd, OwnedFd) {
    let (r, w) = io::pipe().expect("os pipe");
    let read: OwnedFd = r.into();
    let mut write: OwnedFd = w.into();
    let mut held = Vec::new();
    while write.as_raw_fd() < 3 {
        let next = write.try_clone().expect("clone fd");
        held.push(write);
        write = next;
    }
    drop(held);
    (read, write)
}

fn run_with_ready_fd(stdin_payload: &[u8]) -> (i32, String, String, Vec<u8>) {
    let (ready_read, ready_write) = create_ready_pipe();
    let raw_write = ready_write.as_raw_fd();

    let mut cmd = Command::new(BIN);
    cmd.arg("--ready-fd")
        .arg("3")
        .env_clear()
        .env("TMPDIR", std::env::temp_dir())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    // SAFETY: async-signal-safe dup/dup2/close между fork и exec, переносим write-end на fd 3.
    unsafe {
        cmd.pre_exec(move || {
            if raw_write == 3 {
                let tmp = libc::dup(3);
                if tmp < 0 {
                    return Err(io::Error::last_os_error());
                }
                let rc = libc::dup2(tmp, 3);
                let err = io::Error::last_os_error();
                let _ = libc::close(tmp);
                if rc < 0 {
                    return Err(err);
                }
            } else {
                if libc::dup2(raw_write, 3) < 0 {
                    return Err(io::Error::last_os_error());
                }
                let _ = libc::close(raw_write);
            }
            Ok(())
        });
    }

    let mut child = cmd.spawn().expect("spawn awgm-firefox");
    drop(ready_write);

    if let Some(mut stdin) = child.stdin.take() {
        let _ = stdin.write_all(stdin_payload);
        let _ = stdin.flush();
    }

    let mut ready_bytes = Vec::new();
    let mut ready_file = std::fs::File::from(ready_read);
    ready_file.read_to_end(&mut ready_bytes).expect("read ready-fd");

    let output = child.wait_with_output().expect("wait awgm-firefox");
    (
        output.status.code().unwrap_or(-1),
        String::from_utf8_lossy(&output.stdout).to_string(),
        String::from_utf8_lossy(&output.stderr).to_string(),
        ready_bytes,
    )
}

#[test]
fn version_flag_succeeds_without_network_or_secrets() {
    let out = Command::new(BIN)
        .arg("--version")
        .env_clear()
        .output()
        .expect("run --version");
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("awgm-firefox"), "stdout={stdout}");
    assert!(stdout.contains("pure-rust"), "stdout={stdout}");
}

#[test]
fn rejects_missing_or_invalid_ready_fd_without_secrets() {
    for args in [
        vec![],
        vec!["--unknown"],
        vec!["--ready-fd", "0"],
        vec!["--ready-fd", "2"],
        vec!["--ready-fd", "99"],
    ] {
        let out = Command::new(BIN)
            .args(&args)
            .env_clear()
            .output()
            .expect("spawn awgm-firefox");
        assert_eq!(out.status.code(), Some(1), "args={args:?}");
        let v: serde_json::Value = serde_json::from_slice(&out.stdout).expect("json error");
        assert!(v["error"].is_string(), "stdout={}", String::from_utf8_lossy(&out.stdout));
    }
}

#[test]
fn rejects_non_loopback_and_production_endpoint_override_without_leaking_secrets() {
    let secret_tok = "super-secret-oauth-token-never-log-987654";
    let secret_pw = "super-secret-proxy-pass-never-log-123456";

    let cases = [
        (
            serde_json::json!({
                "listen": "0.0.0.0:10810",
                "username": "u",
                "password": secret_pw,
                "oauth": {"access_token": secret_tok}
            }),
            "listen_not_loopback",
        ),
        (
            serde_json::json!({
                "listen": "[::]:10810",
                "oauth": {"access_token": secret_tok}
            }),
            "listen_not_loopback",
        ),
        (
            // В production переопределение любых API endpoints запрещено (защита от SSRF/утечки токенов).
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "guardianEndpoint": "http://127.0.0.1:9999",
                "oauth": {"access_token": secret_tok}
            }),
            "invalid_config",
        ),
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "fxaEndpoint": "https://evil.example/v1",
                "oauth": {"access_token": secret_tok}
            }),
            "invalid_config",
        ),
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "serverlistUrl": "https://evil.example/servers",
                "oauth": {"access_token": secret_tok}
            }),
            "invalid_config",
        ),
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "username": "onlyuser",
                "oauth": {"access_token": secret_tok}
            }),
            "invalid_auth",
        ),
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "username": "bad:user",
                "password": secret_pw,
                "oauth": {"access_token": secret_tok}
            }),
            "invalid_auth",
        ),
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "oauth": {"session_token": "not-hex-session"}
            }),
            "invalid_oauth",
        ),
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "oauth": {}
            }),
            "invalid_oauth",
        ),
    ];

    for (cfg, expected_code) in cases {
        let mut payload = cfg.to_string().into_bytes();
        payload.push(b'\n');
        let (code, stdout, stderr, ready_bytes) = run_with_ready_fd(&payload);
        assert_eq!(code, 1, "expected exit 1 for {expected_code}, stdout={stdout}");
        assert!(ready_bytes.is_empty(), "ready-fd must receive 0 bytes on error");
        let v: serde_json::Value = serde_json::from_str(stdout.trim()).expect("json error line");
        assert_eq!(v["error"].as_str(), Some(expected_code));
        for secret in [secret_tok, secret_pw] {
            assert!(!stdout.contains(secret), "secret leaked to stdout");
            assert!(!stderr.contains(secret), "secret leaked to stderr");
        }
    }
}

#[test]
fn rejects_invalid_json_and_missing_newline_on_stdin() {
    let (code, stdout, _, ready_bytes) = run_with_ready_fd(b"{not-json}\n");
    assert_eq!(code, 1);
    assert!(ready_bytes.is_empty());
    let v: serde_json::Value = serde_json::from_str(stdout.trim()).unwrap();
    assert_eq!(v["error"].as_str(), Some("invalid_json"));

    let (code2, stdout2, _, ready_bytes2) = run_with_ready_fd(b"{}");
    assert_eq!(code2, 1);
    assert!(ready_bytes2.is_empty());
    let v2: serde_json::Value = serde_json::from_str(stdout2.trim()).unwrap();
    assert_eq!(v2["error"].as_str(), Some("invalid_size"));
}

#[test]
fn no_activation_config_rejections_happen_before_network_and_redact_secrets() {
    let secret_tok = "noact-secret-access-token-never-log-111222";
    let secret_ref = "noact-secret-refresh-token-never-log-333444";
    let secret_sess = "ab".repeat(32);

    let cases = [
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "no_activation": true,
                "oauth": {"access_token": secret_tok, "refresh_token": secret_ref}
            }),
            "invalid_oauth",
        ),
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "no_activation": true,
                "oauth": {"refresh_token": secret_ref}
            }),
            "invalid_oauth",
        ),
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "no_activation": true,
                "oauth": {"session_token": secret_sess}
            }),
            "invalid_oauth",
        ),
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "no_activation": "true",
                "oauth": {"access_token": secret_tok}
            }),
            "invalid_config",
        ),
        (
            serde_json::json!({
                "listen": "127.0.0.1:0",
                "no_activation": true,
                "noActivation": false,
                "oauth": {"access_token": secret_tok}
            }),
            "invalid_config",
        ),
    ];

    for (cfg, expected_code) in cases {
        let mut payload = cfg.to_string().into_bytes();
        payload.push(b'\n');
        let (code, stdout, stderr, ready_bytes) = run_with_ready_fd(&payload);
        assert_eq!(code, 1, "expected exit 1 for {expected_code}, stdout={stdout}");
        assert!(ready_bytes.is_empty(), "ready-fd must receive 0 bytes on error");
        let v: serde_json::Value = serde_json::from_str(stdout.trim()).expect("json error line");
        assert_eq!(v["error"].as_str(), Some(expected_code));
        for secret in [secret_tok, secret_ref, secret_sess.as_str()] {
            assert!(!stdout.contains(secret), "secret leaked to stdout");
            assert!(!stderr.contains(secret), "secret leaked to stderr");
        }
    }
}

#[test]
fn rejects_activation_or_secret_arguments_without_echoing_argv() {
    let secret_tok = "argv-secret-token-never-log-555666";
    for args in [
        vec!["--ready-fd", "3", "--no-activation"],
        vec!["--ready-fd", "3", secret_tok],
        vec!["--access-token", secret_tok],
        vec!["--no_activation=true"],
    ] {
        let out = Command::new(BIN)
            .args(&args)
            .env_clear()
            .output()
            .expect("spawn awgm-firefox");
        assert_eq!(out.status.code(), Some(1), "args={args:?}");
        let stdout = String::from_utf8_lossy(&out.stdout);
        let stderr = String::from_utf8_lossy(&out.stderr);
        let v: serde_json::Value = serde_json::from_str(stdout.trim()).expect("json error");
        assert_eq!(v["error"].as_str(), Some("invalid_args"));
        assert!(!stdout.contains(secret_tok), "argv secret leaked to stdout");
        assert!(!stderr.contains(secret_tok), "argv secret leaked to stderr");
    }
}
