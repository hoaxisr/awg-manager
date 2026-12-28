use super::*;

/// Запуск `serve` с `core.json` = `body`; RCI — слушающий сокет, на который не должно
/// прийти ни одного соединения. Возвращает stderr; код выхода обязан быть ≠ 0.
fn refused(name: &str, body: &[u8]) -> (String, PathBuf) {
    let (d, t) = (DataDir::new(name), tmp(name));
    let core = d.0.join("core.json");
    std::fs::write(&core, body).unwrap();
    let rci = TcpListener::bind("127.0.0.1:0").unwrap();
    rci.set_nonblocking(true).unwrap();
    let mut child = Command::new(env!("CARGO_BIN_EXE_awgm-core"))
        .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
        .arg(&d.0)
        .arg("--sys-root")
        .arg(t.join("root"))
        .args(["--rci", &rci.local_addr().unwrap().to_string()])
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = child.stderr.take().unwrap();
    assert!(!exit_within(child, Duration::from_secs(5)).success());
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
    assert_eq!(std::fs::read(&core).unwrap(), body, "файл изменён");
    let names: Vec<_> = std::fs::read_dir(&d.0).unwrap().map(|e| e.unwrap().file_name()).collect();
    assert_eq!(names, ["core.json"], "рядом что-то создано");
    match rci.accept() {
        Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {}
        other => panic!("до RCI дошло соединение: {other:?}"),
    }
    (err, core)
}

#[test]
fn serve_refuses_corrupt_core_json() {
    let (err, core) = refused("corrupt", b"{\n  oops\n}");
    assert!(err.contains(&core.display().to_string()), "{err}");
    assert!(err.contains("line 2"), "{err}");
    assert!(err.contains("column"), "{err}");
}

#[test]
fn serve_refuses_foreign_schema() {
    let (err, core) = refused("schema", br#"{"schema": 99}"#);
    assert!(err.contains(&core.display().to_string()), "{err}");
    assert!(err.contains("schema 99, ожидалась schema 1"), "{err}");
    // Отказ serve — строка журнала с уровнем, как остальные строки ядра.
    assert!(err.starts_with("E "), "{err}");
}

#[test]
fn serve_fails_on_busy_port() {
    let busy = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = busy.local_addr().unwrap().to_string();
    // Каталог данных по умолчанию (/opt/etc/awg-manager) на машине сборки не создать:
    // отказ случился бы раньше порта. core.json там нет — каталог не трогается.
    let data = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let t = tmp("port");
    let mut child = Command::new(env!("CARGO_BIN_EXE_awgm-core"))
        .args(["serve", "--listen", &addr, "--data-dir"])
        .arg(data)
        .arg("--sys-root")
        .arg(t.join("root"))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    // Зависание тоже провал, а не вечный тест.
    let mut stderr = child.stderr.take().unwrap();
    assert!(!exit_within(child, Duration::from_secs(5)).success());
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
    assert!(err.contains(&addr), "{err}");
    assert!(err.starts_with("E "), "{err}");
}

// Текст usage — не строка журнала: без уровня.
#[test]
fn serve_bad_args_prints_bare_usage() {
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(["serve", "--nope"]).output().unwrap();
    assert!(!o.status.success());
    assert!(String::from_utf8_lossy(&o.stderr).starts_with("usage: "), "{o:?}");
}

// Выпуск флага `--module` не знает: usage, а не отказ старта. Мутация: флаг без cfg →
// красный (до usage дело не дойдёт).
#[cfg(not(feature = "dev"))]
#[test]
fn serve_module_flag_unknown_without_dev() {
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(["serve", "--listen", "127.0.0.1:0", "--module", "hello=/x"]).output().unwrap();
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.starts_with("usage: ") && !err.contains("--module"), "{err}");
    assert!(!err.lines().any(|l| l.starts_with("E ")), "{err}");
}

// Dev-сборка флаг знает: в usage он есть, негодный `--module` — отказ старта строкой `E `,
// а не usage. Мутации: dev-USAGE без `--module`; `"--module" => return None` → красный.
#[cfg(feature = "dev")]
#[test]
fn serve_module_flag_known_with_dev() {
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(["serve", "--nope"]).output().unwrap();
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.starts_with("usage: ") && err.contains("[--module <имя>=<каталог>]..."), "{err}");
    let t = tmp("flag");
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).args(["serve", "--listen", "127.0.0.1:0", "--module", "hello=/x", "--sys-root"]).arg(t.join("root")).output().unwrap();
    assert!(!o.status.success());
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.starts_with("E --module hello=/x: ") && !err.contains("usage"), "{err}");
}

// П12: один модуль и флагом, и на диске — отказ старта: у двух был бы один сокет. Мутация:
// `Registry::new` молча берёт последний → ядро стартует, красный (по сроку).
#[cfg(feature = "dev")]
#[test]
fn serve_module_flag_and_disk_same_name_refused() {
    let t = tmp("both");
    let d = modules_dir(&t);
    put_module(&d, "aa");
    let mut child = Command::new(env!("CARGO_BIN_EXE_awgm-core"))
        .args(["serve", "--listen", "127.0.0.1:0", "--data-dir"])
        .arg(t.join("data"))
        .arg("--sys-root")
        .arg(t.join("root"))
        .arg("--module")
        .arg(format!("aa={}", d.join("aa/1").display()))
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stderr = child.stderr.take().unwrap();
    assert!(!exit_within(child, WAIT).success());
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
    assert!(err.starts_with("E модуль aa задан дважды"), "{err}");
}

// Dev-сборка говорит о себе при старте — до готовности ядра. Мутация: без строки
// `сборка dev` в `serve` → красный.
#[cfg(feature = "dev")]
#[test]
fn serve_dev_build_warns_on_start() {
    let (t, rci) = (tmp("devwarn"), Rci::start(false));
    let mut core = Core::start(&t, &rci);
    core.wait_line("I ядро готово");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
    let w = "W сборка dev (AWGM-DEV-UNSIGNED-MODULES): неподписанные модули разрешены";
    let at = lines.iter().position(|l| l == w).unwrap_or_else(|| panic!("{lines:#?}"));
    assert!(at < lines.iter().position(|l| l.starts_with("I ядро готово")).unwrap(), "{lines:#?}");
}
