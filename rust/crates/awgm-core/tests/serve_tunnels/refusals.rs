use super::*;

/// Отказ старта: код ≠ 0 за срок, stderr.
fn refused(args: &[&str]) -> String {
    let mut child = bin().args(args).stderr(Stdio::piped()).spawn().unwrap();
    let mut stderr = child.stderr.take().unwrap();
    assert!(!exit_within(child, Duration::from_secs(10)).success());
    let mut err = String::new();
    stderr.read_to_string(&mut err).unwrap();
    err
}

// Читателя журнала нет (logger умер): отказ — кодом 1, а не паникой. Мутация: `eprintln!` в
// `log.rs` ядра → код 101, красный.
#[test]
fn serve_log_survives_closed_stderr() {
    let (r, w) = std::io::pipe().unwrap();
    drop(r);
    let child = bin().args(["serve", "--listen", "localhost:0"]).stderr(w).spawn().unwrap();
    assert_eq!(exit_within(child, Duration::from_secs(10)).code(), Some(1));
}

// Слушаем только адрес IPv4, и не все сразу: имени, IPv6 и `0.0.0.0` — отказ до любых действий. Мутации:
// `SocketAddr` вместо `SocketAddrV4` → на `[::]` serve стартует; без `is_unspecified` → на `0.0.0.0` — красный.
#[test]
fn serve_refuses_listen_other_than_ipv4() {
    let (d, f) = (TmpDir::new("listen"), Fake::start());
    let root = sys_root(&d, None);
    let data = d.join("data");
    for listen in ["localhost:0", "[::]:0", "0.0.0.0", "0.0.0.0:0"] {
        let err = refused(&[
            "serve", "--listen", listen, "--rci", &f.addr.to_string(),
            "--data-dir", data.to_str().unwrap(), "--sys-root", root.to_str().unwrap(),
        ]);
        assert_eq!(err, format!("E --listen {listen}: нужен IPv4-адрес с портом, не 0.0.0.0\n"));
    }
    assert_eq!(f.requests(), 0);
    assert!(!data.exists(), "каталог данных создан до отказа");
}

// B5. Адреса из `--listen` у системы нет — ядро не стартует. Мутация: `IP_FREEBIND` и на нём → красный.
#[test]
fn serve_refuses_listen_address_system_lacks() {
    let (d, f) = (TmpDir::new("lacks"), Fake::start());
    let root = sys_root(&d, None);
    let err = refused(&[
        "serve", "--listen", "192.0.2.7:0", "--rci", &f.addr.to_string(),
        "--data-dir", d.join("data").to_str().unwrap(), "--sys-root", root.to_str().unwrap(),
    ]);
    assert!(err.contains("E listen 192.0.2.7:0: "), "{err}");
}

#[test]
fn serve_refuses_firmware_below_5() {
    let (d, f) = (TmpDir::new("fw4"), Fake::start());
    let root = sys_root(&d, Some(&components("4.03.C.6.3-9")));
    let err = refused(&[
        "serve", "--listen", "127.0.0.1:0", "--rci", &f.addr.to_string(),
        "--data-dir", d.join("data").to_str().unwrap(), "--sys-root", root.to_str().unwrap(),
    ]);
    assert!(err.contains("KeeneticOS < 5.0"), "{err}");
    // Без модели выпуск не читается, но версия есть — тоже отказ (ревью T16 M1).
    std::fs::write(root.join("etc/components.xml"), r#"<components version="4.03.C.6.3-9"></components>"#).unwrap();
    let err = refused(&[
        "serve", "--listen", "127.0.0.1:0", "--rci", &f.addr.to_string(),
        "--data-dir", d.join("data").to_str().unwrap(), "--sys-root", root.to_str().unwrap(),
    ]);
    assert!(err.contains("KeeneticOS < 5.0"), "{err}");
    assert_eq!(f.requests(), 0);
    // Файла нет — старт (версия неизвестна, отказывать нечем).
    std::fs::remove_file(root.join("etc/components.xml")).unwrap();
    let s = Serve::start(&d, &root, f.addr);
    let (ok, lines) = s.term();
    assert!(ok, "{lines:?}");
    assert!(lines.iter().any(|l| l.starts_with("W ") && l.contains("версия прошивки не прочитана")), "{lines:?}");
    assert!(lines.iter().any(|l| l.starts_with("W ") && l.contains("тестовый режим")), "{lines:?}");
    assert!(!lines.iter().any(|l| l.contains("SUN_LEN")), "{lines:?}");
}

#[test]
fn serve_kernel_without_module_is_error_and_silent() {
    let (d, f) = (TmpDir::new("kernel"), Fake::start());
    let root = sys_root(&d, None);
    let s = Serve::start(&d, &root, f.addr);
    let id = s.ok(&["POST", "/api/tunnels", &create_body("kernel")])["id"].as_str().unwrap().to_owned();
    s.ok(&["POST", &format!("/api/tunnels/{id}/start")]);
    wait_for(&s, "state error", || s.get(&id)["state"] == "error");
    let v = s.get(&id);
    assert_eq!(v["enabled"], true, "{v}");
    assert!(v["reason"].as_str().unwrap().contains("модул"), "{v}");
    assert_eq!(f.writes(), Vec::<Value>::new());
    let (ok, lines) = s.term();
    assert!(ok, "{lines:?}");
}
