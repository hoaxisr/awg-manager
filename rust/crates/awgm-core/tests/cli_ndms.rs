//! CLI стенда `awgm-core ndms …` против фейка RCI в потоке теста (Р7: ни одного сохранения).

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::process::{Command, Output};
use std::sync::{Arc, Mutex};
use std::thread;

/// Принятый запрос: голова (нижний регистр) и тело.
type Seen = Arc<Mutex<Vec<(String, String)>>>;

/// Фейк RCI: на каждый запрос — 200 с `body`; запросы копятся в `Seen`. Потоки живут до
/// конца процесса теста, сервер не закрывается — остановка не нужна.
fn fake_rci(body: &'static str) -> (SocketAddr, Seen) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let seen: Seen = Arc::default();
    let s = seen.clone();
    thread::spawn(move || {
        for conn in l.incoming() {
            let (mut c, s) = (conn.unwrap(), s.clone());
            thread::spawn(move || {
                while let Some((head, req_body)) = read_req(&mut c) {
                    s.lock().unwrap().push((head, req_body));
                    let r = format!(
                        "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}",
                        body.len()
                    );
                    if c.write_all(r.as_bytes()).is_err() {
                        return;
                    }
                }
            });
        }
    });
    (addr, seen)
}

fn read_req(c: &mut TcpStream) -> Option<(String, String)> {
    let mut buf = Vec::new();
    let mut b = [0u8; 1];
    while !buf.ends_with(b"\r\n\r\n") {
        if c.read(&mut b).ok()? == 0 {
            return None;
        }
        buf.push(b[0]);
    }
    let head = String::from_utf8_lossy(&buf).to_lowercase();
    let len = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .map_or(0, |v| v.trim().parse().unwrap());
    let mut body = vec![0u8; len];
    c.read_exact(&mut body).ok()?;
    Some((head, String::from_utf8(body).unwrap()))
}

fn run(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(args).output().unwrap()
}

fn all_text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

#[test]
fn cli_usage_lists_ndms_commands() {
    let o = run(&[]);
    assert!(!o.status.success());
    let t = all_text(&o);
    for want in ["ndms get", "ndms post", "ndms save", "ndms watch", "--rci", "--token"] {
        assert!(t.contains(want), "нет {want:?} в {t:?}");
    }
}

#[test]
fn cli_ndms_get_prints_json_from_rci_addr() {
    let (addr, seen) = fake_rci(r#"{"show":{"version":{"release":"5.02"}}}"#);
    let o = run(&["ndms", "get", "show/version/", "--rci", &addr.to_string()]);
    assert!(o.status.success(), "{}", all_text(&o));
    let out: serde_json::Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(out["show"]["version"]["release"], "5.02");
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1);
    assert!(seen[0].0.starts_with("get /rci/show/version/ http/1.1"), "{}", seen[0].0);
    assert!(!seen[0].0.contains("x-ndma-tkn"), "токен без --token: {}", seen[0].0);
}

// [мутация] проверка вложенных status:error в post отключена -> код 0.
#[test]
fn cli_ndms_post_status_error_exits_nonzero() {
    let (addr, _) = fake_rci(
        r#"{"interface":{"status":[{"status":"error","code":"1","message":"flash busy"}]}}"#,
    );
    let o = run(&["ndms", "post", r#"{"interface":{}}"#, "--rci", &addr.to_string()]);
    assert!(!o.status.success(), "{}", all_text(&o));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("flash busy"), "{err}");
}

#[test]
fn cli_ndms_post_ok_exits_zero_and_sends_no_save() {
    let (addr, seen) = fake_rci(r#"{"interface":{"status":[{"status":"message","message":"ok"}]}}"#);
    let o = run(&["ndms", "post", r#"{"interface":{}}"#, "--rci", &addr.to_string()]);
    assert!(o.status.success(), "{}", all_text(&o));
    assert!(String::from_utf8_lossy(&o.stdout).contains("\"ok\""));
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 1, "{seen:?}");
    assert!(seen[0].0.starts_with("post /rci/ http/1.1"));
    assert_eq!(seen[0].1, r#"{"interface":{}}"#);
}

#[test]
fn cli_ndms_post_bad_json_arg_exits_nonzero_without_request() {
    let (addr, seen) = fake_rci("{}");
    let o = run(&["ndms", "post", "{oops", "--rci", &addr.to_string()]);
    assert!(!o.status.success());
    assert!(seen.lock().unwrap().is_empty());
}

#[test]
fn cli_ndms_get_connect_refused_exits_nonzero() {
    // Порт держит привязанный, но не слушающий сокет: connect получает отказ, а порт
    // не может занять посторонний (bind-then-drop дал бы гонку).
    let sock = tokio::net::TcpSocket::new_v4().unwrap();
    sock.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = sock.local_addr().unwrap();
    let o = run(&["ndms", "get", "show/version/", "--rci", &addr.to_string()]);
    assert!(!o.status.success());
    assert!(all_text(&o).contains(&addr.to_string()), "{}", all_text(&o));
}

// Путь набирает человек: негодный — ошибка с кодом ≠ 0 и без запроса, а не паника
// (в отладочной сборке `debug_assert!` ронял процесс).
#[test]
fn cli_ndms_get_bad_path_exits_nonzero_without_request() {
    let (addr, seen) = fake_rci("{}");
    let o = run(&["ndms", "get", "show version", "--rci", &addr.to_string()]);
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(!err.contains("panicked"), "{err}");
    assert!(err.contains("негодный путь"), "{err}");
    assert!(seen.lock().unwrap().is_empty());
}
