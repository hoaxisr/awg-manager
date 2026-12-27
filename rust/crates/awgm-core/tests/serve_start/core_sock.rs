use super::*;

// R001: HTTP отвечает, пока старт канала ждёт первый список. Мутация: HTTP после
// `facade::start` → строки `I HTTP:` до отпускания списка нет, `wait_line` — провал.
#[test]
fn serve_health_answers_while_first_list_pending() {
    let (t, rci) = (tmp("health"), Rci::start(true));
    let key = seed_key(&t.join("data"));
    let mut core = Core::start(&t, &rci);
    let addr = core.wait_line("I HTTP: ");
    let (s, v) = api(&addr, &key, "/api/health");
    assert_eq!((s.as_str(), &v["ready"]), ("200", &serde_json::json!(false)), "{v}");
    let (s, v) = api(&addr, &key, "/api/tunnels");
    assert_eq!((s.as_str(), v["code"].as_str()), ("503", Some("unavailable")), "{v}");
    rci.release();
    core.wait_line("I ядро готово");
    let (s, v) = api(&addr, &key, "/api/health");
    assert_eq!((s.as_str(), &v["ready"]), ("200", &serde_json::json!(true)), "{v}");
    assert_eq!(api(&addr, &key, "/api/tunnels").0, "200");
    let (ok, lines) = core.exit(true);
    assert!(ok, "{lines:#?}");
}

// MODULES.md §8. Мутация: не удалять файл `core.sock` при остановке → файл остался, красный.
#[test]
fn serve_core_sock_modes_and_removed_on_stop() {
    let (t, rci) = (tmp("csock"), Rci::start(false));
    let run = t.join("root/var/run/awgm-core");
    let sock = run.join("core.sock");
    for _ in 0..2 {
        let mut core = Core::start(&t, &rci);
        core.wait_line("I ядро готово");
        assert_eq!(mode(&run), 0o700);
        assert!(std::fs::symlink_metadata(&sock).unwrap().file_type().is_socket());
        assert_eq!(mode(&sock), 0o600);
        let (ok, lines) = core.exit(true);
        assert!(ok, "{lines:#?}");
        assert!(!sock.exists(), "core.sock остался");
    }
}

// Замок — первое действие: второе ядро отказывает на нём, а не на `core.json`, который первое
// может переписывать в эту минуту, и сокет работающего не трогает. Мутация: замок после
// `load_core` → отказ разбора вместо «занят», красный.
#[test]
fn serve_second_core_keeps_first_core_sock() {
    let (t, rci) = (tmp("twice"), Rci::start(false));
    let sock = t.join("root/var/run/awgm-core/core.sock");
    let mut first = Core::start(&t, &rci);
    first.wait_line("I ядро готово");
    let ino = std::fs::symlink_metadata(&sock).unwrap().ino();
    std::fs::create_dir_all(t.join("data")).unwrap();
    std::fs::write(t.join("data/core.json"), "{").unwrap();
    let (ok, lines) = Core::start(&t, &rci).exit(false);
    assert!(!ok, "{lines:#?}");
    assert!(lines.iter().any(|l| l.starts_with("E ") && l.contains("занят другим процессом")), "{lines:#?}");
    assert_eq!(std::fs::symlink_metadata(&sock).unwrap().ino(), ino, "сокет первого ядра заменён");
    std::os::unix::net::UnixStream::connect(&sock).expect("сокет первого ядра не принимает");
    let (ok, lines) = first.exit(true);
    assert!(ok, "{lines:#?}");
}
