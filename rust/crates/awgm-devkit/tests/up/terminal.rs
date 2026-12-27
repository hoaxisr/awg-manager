use super::*;

/// WebSocket терминала через порт ядра — по билету, как у страницы, — и `sid` из `hello`.
fn terminal(p: &Panel) -> (WebSocket<TcpStream>, String) {
    let (st, b) = call(p, "POST", "/api/auth/ticket", None);
    assert_eq!(st, 200, "{b}");
    let ticket = serde_json::from_str::<Value>(&b).unwrap()["ticket"].as_str().unwrap().to_owned();
    let s = TcpStream::connect(&p.addr).unwrap();
    s.set_read_timeout(Some(WAIT)).unwrap();
    let (mut ws, _) = client(format!("ws://{}/api/m/terminal/ws?client=e2e-client&ticket={ticket}", p.addr), s).unwrap();
    let hello: Value = serde_json::from_str(ws.read().unwrap().to_text().unwrap()).unwrap();
    assert_eq!(hello["t"], "hello", "{hello}");
    let sid = hello["sid"].as_str().unwrap().to_owned();
    assert!(sid.len() == 32 && sid.bytes().all(|b| b.is_ascii_hexdigit()), "{sid}");
    (ws, sid)
}

/// Код, с которым модуль закрыл соединение: 1000 — `login` вышел раньше.
fn close_code(ws: &mut WebSocket<TcpStream>) -> u16 {
    loop {
        if let Message::Close(c) = ws.read().unwrap() {
            return c.unwrap().code.into();
        }
    }
}

// Настоящие ядро и модуль: WebSocket, `close` и остановка — через порт ядра. `login` без root
// выходит сразу, ввода и вывода здесь нет. Окно после `hello` не читает и на Close не отвечает, поэтому
// к остановке его соединение ещё открыто. Мутации: `close` — по другому пути; модуль на SIGTERM ждёт
// окно без срока → красный.
#[test]
fn up_terminal_ws_through_core() {
    use std::os::unix::fs::MetadataExt;
    assert_ne!(std::fs::metadata("/proc/self").unwrap().uid(), 0, "под root не запускать: login начнёт вход в систему");
    check_bins();
    let d = TmpDir::new("up-term");
    let Dev { mut up, mut seen, addr, ev, rx } = start_up(&["--module", "terminal"], &d);
    until_running(&addr, &ev, "terminal");
    let (mut ws, first) = terminal(&addr);
    let (st, b) = call(&addr, "POST", "/api/m/terminal/close", Some(json!({"sid": first, "client": "e2e-client"})));
    assert_eq!(st, 204, "{b}");
    let code = close_code(&mut ws);
    assert!(matches!(code, 4002 | 1000), "{code}");

    let (mut ws, second) = terminal(&addr);
    assert_ne!(second, first);
    for op in ["stop", "reset", "start"] {
        let (st, b) = call(&addr, "POST", &format!("/api/modules/terminal/{op}"), None);
        assert_eq!(st, 204, "{op}: {b}");
    }
    let code = close_code(&mut ws);
    assert!(matches!(code, 1001 | 1000), "{code}");
    until_event(&ev, invalidated("modules", "stopped"));
    until_running(&addr, &ev, "terminal");

    let (mut ws, _) = terminal(&addr);
    let t = Instant::now();
    kill("-INT", up.pid);
    let st = up.wait();
    // Модуль вышел сам, в срок B18: ядро убило бы его через 5 с.
    assert!(t.elapsed() < Duration::from_millis(4500), "{:?}", t.elapsed());
    seen.extend(rx.try_iter());
    assert_eq!(st.code(), Some(0), "{seen:#?}");
    assert_eq!(alive(&d), [] as [&str; 0]);
    stopped_clean(&d, "terminal");
    let code = close_code(&mut ws);
    assert!(matches!(code, 1001 | 1000), "{code}");
    assert!(!d.join("data/modules/terminal.json").exists());
}
