use super::*;

/// `core.json` до старта: право группы `routing` у `aa`.
fn seed_right(t: &TmpDir) -> PathBuf {
    std::fs::create_dir_all(t.join("data")).unwrap();
    let f = t.join("data/core.json");
    std::fs::write(&f, r#"{"schema":1,"exclusive":{"routing":"aa"}}"#).unwrap();
    f
}

fn right(core_json: &Path) -> serde_json::Value {
    serde_json::from_slice::<serde_json::Value>(&std::fs::read(core_json).unwrap()).unwrap()["exclusive"]["routing"].clone()
}

// B14. Мутации: `find` не вызван; отказ старта на повреждённом; причина не в журнале → красный.
#[test]
fn serve_starts_with_broken_module_b14() {
    let (t, rci) = (tmp("broken"), Rci::start(false));
    let d = modules_dir(&t);
    put_module(&d, "good");
    std::fs::create_dir(d.join("bad")).unwrap();
    std::os::unix::fs::symlink("2.0", d.join("bad/current")).unwrap();
    let key = seed_key(&t.join("data"));
    let mut core = Core::start(&t, &rci);
    let addr = core.wait_line("I HTTP: ");
    core.wait_line("I ядро готово");
    let (s, v) = api(&addr, &key, "/api/modules");
    assert_eq!((s.as_str(), v.as_array().map(Vec::len)), ("200", Some(2)), "{v}");
    let (bad, good) = (&v[0], &v[1]);
    assert_eq!((bad["name"].as_str(), bad["state"].as_str()), (Some("bad"), Some("failed")), "{v}");
    assert!(bad["reason"]["message"].as_str().unwrap().starts_with("файлы компонента повреждены: "), "{v}");
    assert_eq!((good["name"].as_str(), good["source"].as_str(), good["state"].as_str()), (Some("good"), Some("catalog"), Some("starting")), "{v}");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    let logged: Vec<_> = lines.iter().filter(|l| l.starts_with("E модуль bad: ")).collect();
    assert_eq!(logged, [&format!("E модуль bad: {}", bad["reason"]["message"].as_str().unwrap())], "{lines:#?}");
}

// П5. Каталог модулей не прочитан — ядро работает, а право держателя, которого не видно, цело;
// каталога нет — держателя и правда нет, право снято. Мутации: `Err` как пустой список → право
// стёрто; без `forget_absent` в `serve` → не стёрто во втором случае; `sweep` вне `modules_read`
// → строка `уборка` в журнале — красный.
#[test]
fn serve_unreadable_modules_dir_keeps_rights() {
    let (t, rci) = (tmp("unread"), Rci::start(false));
    let core_json = seed_right(&t);
    let d = modules_dir(&t);
    std::fs::remove_dir(&d).unwrap();
    std::fs::write(&d, "x").unwrap();
    let mut core = Core::start(&t, &rci);
    core.wait_line("I ядро готово");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("E каталог модулей ") && l.contains(&d.display().to_string())), "{lines:#?}");
    // Не прочитан — не убираем: `sweep` вне условия `modules_read` оставил бы здесь строку.
    assert!(!lines.iter().any(|l| l.contains("уборка")), "{lines:#?}");
    assert_eq!(right(&core_json), "aa");
    assert_eq!(std::fs::read(&d).unwrap(), b"x");

    std::fs::remove_file(&d).unwrap();
    let mut core = Core::start(&t, &rci);
    core.wait_line("I ядро готово");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("W модуль aa не установлен")), "{lines:#?}");
    assert_eq!(right(&core_json), serde_json::Value::Null);
}

// Второй процесс без замка права не трогает. Мутация: `flock` не берётся → право стёрто, красный.
#[test]
fn serve_second_core_keeps_rights() {
    let (t, rci) = (tmp("twicer"), Rci::start(false));
    let mut first = Core::start(&t, &rci);
    first.wait_line("I ядро готово");
    let core_json = seed_right(&t);
    let (ok, lines) = Core::start(&t, &rci).exit(false);
    assert!(!ok && lines.iter().any(|l| l.contains("занят другим процессом")), "{lines:#?}");
    assert_eq!(right(&core_json), "aa");
    let (ok, lines) = first.exit(true);
    assert!(ok, "{lines:#?}");
}

/// Мусор в каталоге модулей: недокачанная установка `aa/.new/x` и `.staging`.
fn plant_garbage(d: &Path) -> [PathBuf; 2] {
    let g = [d.join("aa/.new/x"), d.join(".staging/y")];
    for f in &g {
        std::fs::create_dir_all(f.parent().unwrap()).unwrap();
        std::fs::write(f, "x").unwrap();
    }
    g
}

// B16. Уборка — после замка и первого списка NDMS: пока фейк молчит, мусор цел, и модуль уже
// прочитан; после готовности — убран, а установленный модуль на месте. Мутация: `sweep` рядом
// с `find` → мусор убран до сигнала, красный.
#[test]
fn serve_sweeps_after_spool_lock() {
    let (t, rci) = (tmp("sweep"), Rci::start(true));
    let d = modules_dir(&t);
    put_module(&d, "good");
    let garbage = plant_garbage(&d);
    let key = seed_key(&t.join("data"));
    let mut core = Core::start(&t, &rci);
    let addr = core.wait_line("I HTTP: ");
    for g in &garbage {
        assert!(g.exists(), "убрано до замка spool: {}", g.display());
    }
    rci.release();
    core.wait_line("I ядро готово");
    for g in &garbage {
        assert!(!g.exists(), "не убрано: {}", g.display());
    }
    assert!(!d.join("aa").exists() && !d.join(".staging").exists());
    let (_, v) = api(&addr, &key, "/api/modules");
    assert_eq!((v[0]["name"].as_str(), v[0]["state"].as_str()), (Some("good"), Some("starting")), "{v}");
    assert_eq!(std::fs::read_link(d.join("good/current")).unwrap(), Path::new("1"));
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
}

// Второе ядро замок не берёт — чужую установку не убирает. Мутация: `flock` не берётся → мусор
// убран вторым ядром, красный.
#[test]
fn serve_second_core_keeps_garbage() {
    let (t, rci) = (tmp("sweep2"), Rci::start(false));
    let mut first = Core::start(&t, &rci);
    first.wait_line("I ядро готово");
    let garbage = plant_garbage(&modules_dir(&t));
    let (ok, lines) = Core::start(&t, &rci).exit(false);
    assert!(!ok && lines.iter().any(|l| l.contains("занят другим процессом")), "{lines:#?}");
    for g in &garbage {
        assert!(g.exists(), "{lines:#?}");
    }
    let (ok, lines) = first.exit(true);
    assert!(ok, "{lines:#?}");
}

/// Каталог выпуска под `--sys-root` с записью `aa`.
fn put_catalog(t: &TmpDir) -> PathBuf {
    let f = t.join("root/opt/lib/awgm/catalog.json");
    std::fs::create_dir_all(f.parent().unwrap()).unwrap();
    let h = "0".repeat(64);
    let c = serde_json::json!({"modules": [{
        "name": "aa", "version": awgm_proto::VERSION, "contract": awgm_proto::CONTRACT, "routes": [], "title": {"ru": "Альфа", "en": "Alpha"}, "description": {"ru": "", "en": ""}, "group": "system", "requires": [],
        "archives": {"mipsel": {"url": "https://h/a.tar.zst", "size": 1, "unpackedSize": 1, "sha256": h}}
    }]});
    std::fs::write(&f, c.to_string()).unwrap();
    f
}

// П10, B14: `catalog.json` ядро читает под `--sys-root`: повреждённый модуль показан названием
// из каталога; битый файл — `E` и ядро работает. Мутации: каталог не читается (пустой) → название
// — имя; строка `E` не пишется → красный.
#[test]
fn serve_reads_catalog_and_survives_broken_one() {
    let (t, rci) = (tmp("catalog"), Rci::start(false));
    let d = modules_dir(&t);
    std::fs::create_dir_all(d.join("aa")).unwrap();
    std::os::unix::fs::symlink("2.0", d.join("aa/current")).unwrap();
    let file = put_catalog(&t);
    let key = seed_key(&t.join("data"));
    let mut core = Core::start(&t, &rci);
    let addr = core.wait_line("I HTTP: ");
    core.wait_line("I ядро готово");
    let (_, v) = api(&addr, &key, "/api/modules");
    assert_eq!((v[0]["name"].as_str(), &v[0]["title"], v[0]["state"].as_str()), (Some("aa"), &serde_json::json!({"ru": "Альфа", "en": "Alpha"}), Some("failed")), "{v}");
    let (ok, lines) = core.exit(true);
    assert!(ok && !lines.iter().any(|l| l.contains("каталог выпуска")), "{lines:#?}");

    std::fs::write(&file, "{").unwrap();
    let mut core = Core::start(&t, &rci);
    let addr = core.wait_line("I HTTP: ");
    core.wait_line("I ядро готово");
    let (_, v) = api(&addr, &key, "/api/modules");
    assert_eq!(&v[0]["title"], &serde_json::json!({"ru": "aa", "en": "aa"}), "{v}");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("E каталог выпуска ") && l.contains("catalog.json")), "{lines:#?}");
}
