use super::*;

/// Запрос по соединению `c` со страницы `origin` (`None` — сама панель): статус, заголовки и тело.
fn send(mut c: TcpStream, origin: Option<&str>, method: &str, path: &str, cookie: &str, body: &str) -> (u16, String, serde_json::Value) {
    let addr = c.peer_addr().unwrap();
    let origin = origin.map_or_else(|| format!("http://{addr}"), str::to_owned);
    c.set_read_timeout(Some(WAIT)).unwrap();
    let head = format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nCookie: {cookie}\r\nConnection: close\r\nContent-Length: {}\r\n\r\n", body.len());
    c.write_all((head + body).as_bytes()).unwrap();
    let mut out = String::new();
    c.read_to_string(&mut out).unwrap();
    let (head, body) = out.split_once("\r\n\r\n").unwrap();
    (head[9..12].parse().unwrap(), head.to_owned(), serde_json::from_str(body).unwrap_or_default())
}

pub(super) fn page(addr: &str, method: &str, path: &str, cookie: &str, body: &str) -> (u16, String, serde_json::Value) {
    send(TcpStream::connect(addr).unwrap(), None, method, path, cookie, body)
}

pub(super) fn page_from(addr: &str, origin: &str, method: &str, path: &str, cookie: &str) -> (u16, String, serde_json::Value) {
    send(TcpStream::connect(addr).unwrap(), Some(origin), method, path, cookie, "")
}

fn credentials(password: &str) -> String {
    serde_json::json!({"login": "root", "password": password, "method": "entware"}).to_string()
}

/// `Cookie` вошедшего.
pub(super) fn login(addr: &str) -> String {
    let (s, head, v) = page(addr, "POST", "/api/auth/login", "", &credentials("Hello world!"));
    assert_eq!(s, 200, "{v}");
    let set = head.lines().find_map(|l| l.strip_prefix("set-cookie: ")).unwrap();
    set.split(';').next().unwrap().to_owned()
}

// Мутация: `admit` не вызван в `pass` → 200 без входа, красный.
#[test]
fn serve_requires_login_end_to_end() {
    let (t, rci) = (tmp("login"), Rci::start(false));
    let (core, addr) = ready(&t, &rci);
    for (m, p) in [("GET", "/api/tunnels"), ("POST", "/api/tunnels"), ("GET", "/api/events"), ("GET", "/api/nope"), ("POST", "/api/health")] {
        let (s, _, v) = page(&addr, m, p, "", "");
        assert_eq!((s, v["code"].as_str()), (401, Some("auth_required")), "{m} {p}: {v}");
    }
    assert_eq!(page(&addr, "GET", "/api/health", "", "").0, 200);
    let cookie = login(&addr);
    let (s, _, v) = page(&addr, "GET", "/api/tunnels", &cookie, "");
    assert_eq!((s, v), (200, serde_json::json!([])));
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
}

// Мутация: вернуть отказ не-`127.0.0.1` → ядро не стартует, красный.
#[test]
fn serve_listens_on_other_address() {
    let (t, rci) = (tmp("any"), Rci::start(false));
    let key = seed_key(&t.join("data"));
    let mut core = Core::listen(&t, &rci, Some("127.0.0.2:0"));
    let addr = core.wait_line("I HTTP: ");
    assert!(addr.starts_with("127.0.0.2:"), "{addr}");
    core.wait_line("I ядро готово");
    assert_eq!(api(&addr, &key, "/api/tunnels").0, "200");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
}

// B1, B4. Без `--listen` — порт из `core.json`, и до первого списка. Мутация: привязка после `facade::start` → строки
// `HTTP:` нет, красный.
#[test]
fn serve_without_listen_takes_port_from_core_json() {
    let (t, rci, port) = (tmp("own"), Rci::start(true), free_port());
    let key = seed_key(&t.join("data"));
    let f = t.join("data/core.json");
    let mut v: serde_json::Value = serde_json::from_slice(&std::fs::read(&f).unwrap()).unwrap();
    v["listen"] = serde_json::json!({"port": port, "interfaces": ["Bridge0"]});
    std::fs::write(&f, v.to_string()).unwrap();
    let mut core = Core::listen(&t, &rci, None);
    let addr = core.wait_line("I HTTP: ");
    assert_eq!(addr, format!("127.0.0.1:{port}"));
    let (s, v) = api(&addr, &key, "/api/health");
    assert_eq!((s.as_str(), &v["ready"]), ("200", &serde_json::json!(false)), "{v}");
    rci.release();
    core.wait_line("I ядро готово");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    // Список фейка пуст: у `Bridge0` адреса нет, и карту после старта канала прочитали.
    assert!(lines.iter().any(|l| l.starts_with("W адрес панели: ") && l.contains("Bridge0")), "{lines:#?}");
}

// Соединение с самого роутера — его прокси: счёт отказов у них один, с какого бы адреса ни пришли.
// Мутации: `Peer` с чужим адресом; `Peer::proxied` всегда `false` → красный.
#[test]
fn serve_peer_address_reaches_limiter() {
    let (t, rci) = (tmp("peer"), Rci::start(false));
    let (core, addr) = ready(&t, &rci);
    for _ in 0..5 {
        assert_eq!(page(&addr, "POST", "/api/auth/login", "", &credentials("x")).0, 401);
    }
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let other = rt.block_on(async {
        let s = tokio::net::TcpSocket::new_v4().unwrap();
        s.bind("127.0.0.2:0".parse().unwrap()).unwrap();
        s.connect(addr.parse().unwrap()).await.unwrap().into_std().unwrap()
    });
    other.set_nonblocking(false).unwrap();
    let (s, _, v) = send(other, None, "POST", "/api/auth/login", "", &credentials("Hello world!"));
    assert_eq!((s, v["code"].as_str()), (429, Some("too_many_attempts")), "{v}");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    let refused = lines.iter().filter(|l| l.starts_with("W вход: способ entware, клиент 127.0.0.1: отказ: "));
    assert_eq!(refused.count(), 5, "{lines:#?}");
}

// Файл состояния — в каталоге сокетов под `--sys-root`. Мутация: старт без чтения файла → 401, красный.
#[test]
fn serve_sessions_survive_core_restart() {
    let (t, rci) = (tmp("again"), Rci::start(false));
    let (core, addr) = ready(&t, &rci);
    let cookie = login(&addr);
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    assert_eq!(mode(&t.join("root/var/run/awgm-core/auth.json")), 0o600);
    let (_core, addr) = ready(&t, &rci);
    assert_eq!(page(&addr, "GET", "/api/tunnels", &cookie, "").0, 200);
}
