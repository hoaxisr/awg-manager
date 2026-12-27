use super::*;

#[test]
fn cli_api_exit_code_follows_status() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    thread::spawn(move || {
        let mut c = l.accept().unwrap().0;
        read_req(&mut c);
        let body = r#"{"code":"not_found","message":"нет"}"#;
        let r = format!("HTTP/1.1 404 Not Found\r\nContent-Length: {}\r\n\r\n{body}", body.len());
        c.write_all(r.as_bytes()).unwrap();
    });
    let o = bin().args(["api", "--listen", &addr, "GET", "/api/nope"]).output().unwrap();
    assert!(!o.status.success());
    let out = String::from_utf8_lossy(&o.stdout);
    assert!(out.starts_with("404\n") && out.contains("not_found"), "{out}");
    // Порт занят, но не слушает: отказ соединения.
    let sock = tokio::net::TcpSocket::new_v4().unwrap();
    sock.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let refused = sock.local_addr().unwrap().to_string();
    let o = bin().args(["api", "--listen", &refused, "GET", "/api/health"]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains(&refused), "{o:?}");
    // Не loopback — отказ до соединения (Р2).
    let o = bin().args(["api", "--listen", "192.0.2.1:80", "GET", "/api/health"]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).contains("loopback"), "{o:?}");
}

#[test]
fn cli_usage_lists_api_command() {
    let o = bin().output().unwrap();
    assert!(!o.status.success());
    let t = String::from_utf8_lossy(&o.stderr);
    for want in ["api --listen <addr> [--key-file <file>] <METHOD> <path> [json]", "--sys-root <dir>"] {
        assert!(t.contains(want), "нет {want:?} в {t:?}");
    }
}
