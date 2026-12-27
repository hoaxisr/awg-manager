use super::*;

/// Код выхода и журнал `awgm-core cleanup`. Всё — под `d`: без `--sys-root` он снял бы файлы этой
/// машины, а RCI и шина ndm — фейки.
fn cleanup(d: &Path) -> (Option<i32>, String) {
    let log = d.join("cleanup.log");
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    let code = rt.block_on(async {
        let ndms = Arc::new(FakeNdms::start(KN1810).await);
        ndm_bus(&d.join("root/var/run/ndm.event.socket"), ndms.clone());
        let child = Command::new(bins().join("awgm-core"))
            .args(["cleanup", "--rci", &ndms.addr().to_string(), "--data-dir"])
            .arg(d.join("data"))
            .arg("--sys-root")
            .arg(d.join("root"))
            .stdin(Stdio::null())
            .stderr(std::fs::File::create(&log).unwrap())
            .spawn()
            .unwrap();
        tokio::task::spawn_blocking(move || exit_within(child, WAIT)).await.unwrap().code()
    });
    (code, std::fs::read_to_string(log).unwrap())
}

// B2, B5–B7, B12, B13, B17, B22, B26: `hello` из архива `pack-modules.sh` — настоящие ядро,
// `awgm-fetch` и модуль. Мутации: ядро ищет `awgm-fetch` не рядом с собой; hello не знает
// `uninstall`; удаление стирает файл данных; `up` по SIGINT выходит, убив ядро → красный.
#[test]
fn up_release_install_end_to_end() {
    check_bins();
    let d = TmpDir::new("rel");
    let pack = d.join("pack");
    let repo = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../..");
    let out = Command::new("bash")
        .arg(repo.join("scripts/pack-modules.sh"))
        .args(["--arch", std::env::consts::ARCH, "--no-ui", "--devkit", env!("CARGO_BIN_EXE_awgm-devkit"), "--bins"])
        .arg(bins())
        .arg("--out")
        .arg(&pack)
        .arg("hello")
        .stdin(Stdio::null())
        .output()
        .unwrap();
    assert!(out.status.success(), "{}", String::from_utf8_lossy(&out.stderr));

    let Dev { mut up, mut seen, addr, ev, rx } = start_up(&["--release", pack.to_str().unwrap()], &d);
    let catalog = || {
        let (st, b) = call(&addr, "GET", "/api/modules/catalog", None);
        assert_eq!(st, 200, "{b}");
        serde_json::from_str::<Value>(&b).unwrap()
    };
    // Операция целиком: принята, прошла без отказа. Возврат — события до её конца.
    let run = |op: &str, body: Option<Value>| {
        let (st, b) = call(&addr, "POST", &format!("/api/modules/hello/{op}"), body);
        assert_eq!(st, 202, "{b}");
        let seen = until_event(&ev, invalidated("modules", "finished"));
        assert_eq!(catalog()["errors"], json!({}), "{op}");
        seen
    };
    assert_eq!(modules(&addr), [] as [Value; 0]);
    let c = catalog();
    assert_eq!((c["modules"][0]["name"].as_str(), &c["modules"][0]["installed"]), (Some("hello"), &json!(false)), "{c}");

    // Установка: ход, раскладка, модуль работает.
    let mut steps: Vec<String> = Vec::new();
    for (name, data) in run("install", None) {
        if name == "modules:progress" {
            assert_eq!(data["name"], "hello");
            steps.push(data["step"].as_str().unwrap().to_owned());
        }
    }
    steps.dedup();
    assert_eq!(steps, ["download", "verify", "unpack", "start"]);
    let home = d.join("root/opt/lib/awg-manager/modules/hello");
    assert_eq!(std::fs::read_link(home.join("current")).unwrap(), Path::new(VERSION));
    until_running(&addr, &ev, "hello");
    assert_eq!(catalog()["modules"][0]["installed"], true);
    let (st, b) = call(&addr, "PUT", "/api/m/hello/note", Some(json!({"note": "e2e"})));
    assert_eq!(st, 204, "{b}");
    let file = d.join("data/modules/hello.json");
    let saved = std::fs::read(&file).unwrap();
    assert!(String::from_utf8_lossy(&saved).contains("e2e"));

    // Переустановка: процесс новый, заметка прежняя.
    let core = child_named(up.pid, "awgm-core");
    let first = child_named(core, "awgm-mod-hello");
    check_fetch(first);
    run("install", None);
    until_running(&addr, &ev, "hello");
    assert_ne!(child_named(core, "awgm-mod-hello"), first);
    assert_eq!(note(&addr)["note"], "e2e");

    // Удаление с настройками на месте: процесса и каталога нет, файл данных цел.
    run("uninstall", Some(json!({"settings": "keep"})));
    assert_eq!(modules(&addr), [] as [Value; 0]);
    assert_eq!(children(core), []);
    assert!(!home.exists());
    assert_eq!(std::fs::read(&file).unwrap(), saved);

    // Снова установлен — заметка прежняя (B13); SIGINT при работающем модуле не оставляет никого.
    run("install", None);
    until_running(&addr, &ev, "hello");
    assert_eq!(note(&addr)["note"], "e2e");
    assert_eq!(alive(&d), ["awgm-core", "awgm-devkit", "awgm-mod-hello"]);
    kill("-INT", up.pid);
    let st = up.wait();
    seen.extend(rx.try_iter());
    assert_eq!(st.code(), Some(0), "{seen:#?}");
    assert_eq!(alive(&d), [] as [&str; 0]);
    stopped_clean(&d, "hello");

    // Удаление пакета: модуль снят своим хуком, без отказов; файл данных цел.
    assert!(home.join("current").exists());
    let (code, log) = cleanup(&d);
    assert_eq!(code, Some(0), "{log}");
    assert!(log.lines().any(|l| l == "I модуль hello удалён") && !log.lines().any(|l| l.starts_with("E ")), "{log}");
    // Конец сохранения ядро узнало от шины, а не по сроку.
    assert!(!log.contains("сохранение"), "{log}");
    assert!(!home.parent().unwrap().exists());
    assert_eq!(std::fs::read(&file).unwrap(), saved);
    assert_eq!(alive(&d), [] as [&str; 0]);
}

// Q10, Q13, B28: сторонний модуль из архива, собранного без наших скриптов, — настоящие ядро,
// `awgm-fetch` и процесс. `awgm-mod-hello` под чужим именем `ready` не получит (имя в нём зашито),
// поэтому проверяется запуск, а не `running`. Мутации: ядро не берёт `file:///`
// и в dev-сборке; строка `done` не читается → красный.
#[test]
fn up_third_party_end_to_end() {
    check_bins();
    let d = TmpDir::new("third");
    let (tree, ar) = (d.join("tree"), d.join("x-demo.tar.zst"));
    std::fs::create_dir(&tree).unwrap();
    let manifest = json!({
        "name": "x-demo", "version": "0.4.1", "contract": awgm_proto::CONTRACT, "author": "Автор", "title": {"ru": "Демо", "en": "Demo"},
        "description": {"ru": "", "en": ""}, "bin": "demo", "executors": [], "requires": {"modules": [], "kmod": false}, "capabilities": [],
        "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1
    });
    std::fs::write(tree.join("manifest.json"), manifest.to_string()).unwrap();
    std::fs::copy(bins().join("awgm-mod-hello"), tree.join("demo")).unwrap();
    let pack = Command::new("sh").args(["-c", "tar --format=ustar -C \"$1\" -cf - . | zstd -q > \"$2\"", "sh"]).arg(&tree).arg(&ar).status().unwrap();
    assert!(pack.success());
    let Dev { mut up, mut seen, addr, ev, rx } = start_up(&["--module", "hello"], &d);
    let post = |path: &str, body: Value| {
        let (st, b) = call(&addr, "POST", &format!("/api/modules/{path}"), Some(body));
        assert_eq!(st, 202, "{b}");
        until_event(&ev, invalidated("modules", "finished"));
        serde_json::from_str::<Value>(&call(&addr, "GET", "/api/modules/catalog", None).1).unwrap()
    };
    // Узел не отвечает: отказ называет его, но не ссылку.
    let c = post("probe", json!({"url": "https://127.0.0.1:1/SECRET?key=SECRET"}));
    assert_eq!((&c["probeError"]["code"], &c["pending"]), (&json!("download_failed"), &Value::Null), "{c}");
    assert!(!c.to_string().contains("SECRET"), "{c}");

    let url = format!("file://{}", ar.display());
    let c = post("probe", json!({"url": url}));
    let p = &c["pending"];
    assert_eq!((&c["probeError"], &p["name"], &p["version"], &p["source"]), (&Value::Null, &json!("x-demo"), &json!("0.4.1"), &json!(url)), "{c}");
    assert_eq!(p["size"], std::fs::metadata(&ar).unwrap().len());
    let mods = d.join("root/opt/lib/awg-manager/modules");
    let staged = std::fs::read_dir(&mods).unwrap().map(|e| e.unwrap().file_name());
    assert_eq!(staged.collect::<Vec<_>>(), [".staging"]);

    let c = post("confirm", json!({"sha256": p["sha256"]}));
    assert_eq!((&c["errors"], &c["pending"]), (&json!({}), &Value::Null), "{c}");
    let row = modules(&addr).into_iter().find(|m| m["name"] == "x-demo").unwrap();
    assert_eq!((&row["source"], &row["version"]), (&json!("thirdParty"), &json!("0.4.1")));
    // Процесс запущен: его строка в журнале ядра.
    until_line(&rx, &mut seen, |l| l.contains(" [x-demo] ").then_some(()));
    let home = mods.join("x-demo");
    assert_eq!(std::fs::read_link(home.join("current")).unwrap(), Path::new("0.4.1"));
    let origin: Value = serde_json::from_slice(&std::fs::read(home.join("0.4.1/origin.json")).unwrap()).unwrap();
    assert_eq!(origin, json!({"url": url, "sha256": p["sha256"]}));
    assert!(!mods.join(".staging").exists());

    let c = post("x-demo/uninstall", json!({"settings": "delete", "force": true}));
    assert_eq!(c["errors"], json!({}));
    assert!(!home.exists());
    kill("-TERM", up.pid);
    assert!(up.wait().success(), "{seen:#?}");
    seen.extend(rx.try_iter());
    assert!(!seen.iter().any(|l| l.contains("SECRET")), "{seen:#?}");
}
