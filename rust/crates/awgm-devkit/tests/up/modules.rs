use super::*;

/// Туннель-образец hello в списке ядра, когда дойдёт до `state`: о каждом прочитанном списке ядро говорит событием.
fn demo_until(addr: &Panel, ev: &Receiver<(String, Value)>, state: &str) -> Value {
    loop {
        let (st, b) = call(addr, "GET", "/api/module-tunnels", None);
        assert_eq!(st, 200, "{b}");
        let list: Vec<Value> = serde_json::from_str(&b).unwrap();
        if let Some(t) = list.into_iter().find(|t| t["id"] == "hello:demo" && t["state"] == state) {
            return t;
        }
        until_event(ev, invalidated("module-tunnels", "listed"));
    }
}

// `AWGM_FETCH` — и у модуля из `--module`. Мутации: не ставить её; прокси к модулю мимо допуска → красный.
#[test]
fn up_hello_end_to_end() {
    check_bins();
    let d = TmpDir::new("up");
    // 1–2.
    let Dev { mut up, seen, addr, ev, rx: _rx } = start_up(&["--module", "hello"], &d);
    until_running(&addr, &ev, "hello");
    let stranger = Panel { addr: addr.addr.clone(), cookie: String::new() };
    let (st, b) = call(&stranger, "GET", "/api/m/hello/state", None);
    assert!(st == 401 && b.contains("auth_required"), "{st} {b}");
    // 3–4.
    let (st, b) = call(&addr, "PUT", "/api/m/hello/note", Some(json!({"note": "e2e"})));
    assert_eq!(st, 204, "{b}");
    assert_eq!(note(&addr), json!({"note": "e2e", "tunnelsRunning": 0}));
    let file = std::fs::read_to_string(d.join("data/modules/hello.json")).unwrap();
    assert!(file.contains("e2e"), "{file}");
    until_event(&ev, invalidated("hello.note", "saved"));
    // Туннель модуля: переключатель доходит до модуля, перемена — до списка, интерфейс — настоящий.
    let toggle = |on: bool| {
        let (st, b) = call(&addr, "POST", "/api/module-tunnels/hello:demo/enabled", Some(json!({"enabled": on})));
        assert_eq!(st, 204, "{b}");
    };
    let t = demo_until(&addr, &ev, "stopped");
    assert_eq!((&t["enabled"], &t["interface"]), (&json!(false), &Value::Null));
    toggle(true);
    let t = demo_until(&addr, &ev, "running");
    let demo_iface = t["interface"].clone();
    assert!(t["enabled"] == true && demo_iface.as_str().is_some_and(|i| i.starts_with("Wireguard")), "{t}");
    // Второй `up` с тем же каталогом — отказ, работающий не задет.
    let up_file = std::fs::read(d.join(".up.json")).unwrap();
    let second = devkit(&["up", "--module", "hello", "--listen", "127.0.0.1:0", "--dir", d.to_str().unwrap()]);
    assert!(!second.status.success());
    let text = String::from_utf8(second.stderr).unwrap();
    assert!(text.contains(d.to_str().unwrap()) && text.contains("занят"), "{text}");
    assert_eq!(std::fs::read(d.join(".up.json")).unwrap(), up_file);
    // `ndms`: запись, принятая фейком, — отдельной строкой.
    let rci: Value = serde_json::from_slice(&up_file).unwrap();
    let post = json!({"interface": {"E2e0": {"description": "ndms"}}});
    let want = post.to_string();
    let mut s = TcpStream::connect(rci["rci"].as_str().unwrap()).unwrap();
    s.write_all(format!("POST /rci/ HTTP/1.1\r\ncontent-length: {}\r\n\r\n{want}", want.len()).as_bytes()).unwrap();
    // Фейк закрывает соединение по концу запросов клиента.
    s.shutdown(Shutdown::Write).unwrap();
    let mut reply = String::new();
    s.read_to_string(&mut reply).unwrap();
    assert!(reply.starts_with("HTTP/1.1 200 "), "{reply}");
    let out = devkit(&["ndms", "--dir", d.to_str().unwrap()]);
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(out.status.success() && text.lines().any(|l| l == want), "{text}");
    // Хук часов: скрипт поставило ядро, `hook time` пишет ту же строку.
    let root = d.join("root");
    let script = root.join("opt/etc/ndm/time.d/50-awgm-core.sh");
    assert!(Command::new("sh").arg(script).arg("start").status().unwrap().success());
    assert!(devkit(&["hook", "--dir", d.to_str().unwrap(), "time"]).status.success());
    let spool = root.join(awgm_proto::SPOOL_DIR.trim_start_matches('/')).join(awgm_devkit::SPOOL_FILE);
    let spool = std::fs::read_to_string(spool).unwrap();
    let times: Vec<_> = spool.lines().filter(|l| l.starts_with("type=time&id=&system_name=&layer=&level=&address=&t=")).collect();
    assert_eq!(times.len(), 2, "{spool}");
    // 5. Падение модуля после готовности — один перезапуск.
    let core = child_named(up.pid, "awgm-core");
    let module = child_named(core, "awgm-mod-hello");
    check_fetch(module);
    kill("-KILL", module);
    until_event(&ev, invalidated("modules", "starting"));
    until_event(&ev, invalidated("modules", "running"));
    assert_eq!(note(&addr)["note"], "e2e");
    // Перезапущенный модуль взял свой же интерфейс.
    assert_eq!(demo_until(&addr, &ev, "running")["interface"], demo_iface);
    toggle(false);
    assert_eq!(demo_until(&addr, &ev, "stopped")["interface"], Value::Null);
    let module = child_named(core, "awgm-mod-hello");
    // 6. SIGTERM `up`: ядро и модуль вышли, следов в каталоге нет.
    kill("-TERM", up.pid);
    let st = up.wait();
    assert!(st.success(), "{st}; вывод up: {seen:#?}");
    for p in [core, module] {
        assert!(!Path::new(&format!("/proc/{p}")).exists(), "процесс {p} жив");
    }
    assert!(!d.join(".up.json").exists());
    stopped_clean(&d, "hello");
}

// B39 firc: настоящие ядро и модуль — готовность и ручка статуса через прокси ядра. Состояние
// пакета зависит от машины. Мутация: другой путь ручки статуса → 404, красный.
#[test]
fn up_firc_status_end_to_end() {
    check_bins();
    let d = TmpDir::new("up-firc");
    let Dev { mut up, seen, addr, ev, rx: _rx } = start_up(&["--module", "firc"], &d);
    until_running(&addr, &ev, "firc");
    let (st, b) = call(&addr, "GET", "/api/m/firc/status", None);
    assert_eq!(st, 200, "{b}");
    let v: Value = serde_json::from_str(&b).unwrap();
    assert!(v["minVersion"].is_string() && matches!(v["state"].as_str(), Some("absent" | "ready" | "unsupported")), "{v}");
    assert!(!d.join("data/modules/firc.json").exists());
    kill("-TERM", up.pid);
    let st = up.wait();
    assert!(st.success(), "{st}; вывод up: {seen:#?}");
    assert_eq!(alive(&d), [] as [&str; 0]);
    stopped_clean(&d, "firc");
}

// B12–B19, B42, B44, B46, B47 mcp: модуль из архива `pack-modules.sh` — настоящие ядро и модуль.
// Мутации: ключи не в файле → после перезапуска список пуст; битый файл стартует со значениями по
// умолчанию; хук `uninstall` не знаком → удаление не проходит; адрес MCP обслуживается → красный.
#[test]
fn up_mcp_keys_end_to_end() {
    check_bins();
    let d = TmpDir::new("up-mcp");
    let pack = pack(&d, "mcp");

    let Dev { mut up, seen, addr, ev, rx: _rx } = start_up(&["--release", pack.to_str().unwrap()], &d);
    let ok = |method: &str, path: &str, body: Option<Value>, want: u16| {
        let (st, b) = call(&addr, method, path, body);
        assert_eq!(st, want, "{method} {path}: {b}");
        if b.is_empty() { Value::Null } else { serde_json::from_str::<Value>(&b).unwrap() }
    };
    let op = |name: &str, body: Option<Value>| {
        ok("POST", &format!("/api/modules/mcp/{name}"), body, 202);
        until_event(&ev, invalidated("modules", "finished"));
        assert_eq!(ok("GET", "/api/modules/catalog", None, 200)["errors"], json!({}), "{name}");
    };
    until_listed(&addr, &ev);
    op("install", None);
    until_running(&addr, &ev, "mcp");

    let created = ok("POST", "/api/m/mcp/keys", Some(json!({"name": "laptop"})), 201);
    until_event(&ev, invalidated("mcp.keys", "created"));
    let second = ok("POST", "/api/m/mcp/keys", Some(json!({"name": "reader", "readOnly": true})), 201);
    ok("PUT", "/api/m/mcp/settings", Some(json!({"enabled": true})), 204);
    until_event(&ev, invalidated("mcp.settings", "saved"));
    let keys = ok("GET", "/api/m/mcp/keys", None, 200);
    assert_eq!((keys[0]["name"].as_str(), keys[1]["name"].as_str()), (Some("laptop"), Some("reader")), "{keys}");
    ok("POST", "/api/m/mcp/rpc", Some(json!({})), 404);
    let file = d.join("data/modules/mcp.json");
    for k in [&created, &second] {
        let secret = k["key"].as_str().unwrap().strip_prefix("awgm_").unwrap();
        assert!(!std::fs::read_to_string(&file).unwrap().contains(secret));
        assert!(!seen.iter().any(|l| l.contains(secret)));
    }

    // Перезапуск модуля: ключи и настройка на месте.
    ok("POST", "/api/modules/mcp/stop", None, 204);
    ok("POST", "/api/modules/mcp/start", None, 204);
    until_running(&addr, &ev, "mcp");
    assert_eq!(ok("GET", "/api/m/mcp/keys", None, 200), keys);
    assert_eq!(ok("GET", "/api/m/mcp/settings", None, 200), json!({"enabled": true}));
    ok("DELETE", &format!("/api/m/mcp/keys/{}", created["id"].as_str().unwrap()), None, 204);
    until_event(&ev, invalidated("mcp.keys", "revoked"));
    assert_eq!(ok("GET", "/api/m/mcp/keys", None, 200).as_array().unwrap().len(), 1);

    // Файл не читается: модуль выходит с 78, ядро называет причину и файл не трогает.
    ok("POST", "/api/modules/mcp/stop", None, 204);
    let saved = std::fs::read(&file).unwrap();
    std::fs::write(&file, b"{").unwrap();
    ok("POST", "/api/modules/mcp/start", None, 204);
    until_event(&ev, invalidated("modules", "failed"));
    let row = modules(&addr).remove(0);
    let reason = row["reason"]["message"].as_str().unwrap();
    assert!(row["state"] == "failed" && reason.contains("mcp.json") && reason.contains("строка 1"), "{row}");
    assert_eq!(std::fs::read(&file).unwrap(), b"{");
    std::fs::write(&file, &saved).unwrap();
    ok("POST", "/api/modules/mcp/start", None, 204);
    until_running(&addr, &ev, "mcp");

    // Удаление через ядро: хук прошёл, процесса и каталога нет, файл данных цел.
    let core = child_named(up.pid, "awgm-core");
    op("uninstall", Some(json!({"settings": "keep"})));
    assert_eq!(modules(&addr), [] as [Value; 0]);
    assert_eq!(children(core), []);
    assert!(!d.join("root/opt/lib/awgm/modules/mcp").exists());
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    kill("-TERM", up.pid);
    let st = up.wait();
    assert!(st.success(), "{st}; вывод up: {seen:#?}");
    assert_eq!(alive(&d), [] as [&str; 0]);
    stopped_clean(&d, "mcp");
}
