use super::*;

fn cli(args: &[&str]) -> (bool, String, String) {
    let o = Command::new(env!("CARGO_BIN_EXE_awgm-core")).arg("api").args(args).output().unwrap();
    (o.status.success(), String::from_utf8(o.stdout).unwrap(), String::from_utf8(o.stderr).unwrap())
}

// Пробелы по краям файла — не часть ключа. Мутации: заголовок не шлётся; без `trim` → красный.
#[test]
fn api_cli_sends_key() {
    let (t, rci) = (tmp("key"), Rci::start(false));
    let key = seed_key(&t.join("data"));
    let text = std::fs::read_to_string(&key).unwrap();
    std::fs::write(&key, format!(" \t{text}\n")).unwrap();
    let (_core, addr) = ready(&t, &rci);
    let (ok, out, err) = cli(&["--listen", &addr, "--key-file", key.to_str().unwrap(), "GET", "/api/tunnels"]);
    assert_eq!((ok, out.as_str()), (true, "200\n[]\n"), "{err}");
}

#[test]
fn api_cli_without_key_gets_401() {
    let (t, rci) = (tmp("nokey"), Rci::start(false));
    seed_key(&t.join("data"));
    let (_core, addr) = ready(&t, &rci);
    for args in [&["GET", "/api/tunnels"][..], &["POST", "/api/tunnels", "{}"]] {
        let (ok, out, _) = cli(&[&["--listen", &addr], args].concat());
        assert!(!ok && out.starts_with("401\n") && out.contains("auth_required"), "{args:?}: {out}");
    }
}

/// Никто не соединялся.
fn untouched(l: &TcpListener) -> bool {
    l.set_nonblocking(true).unwrap();
    l.accept().is_err_and(|e| e.kind() == std::io::ErrorKind::WouldBlock)
}

// Аргументы видны всем процессам: ключа среди них не бывает. Мутация: без проверки флагов → `--key` стал
// методом, а ключ — путём запроса, красный.
#[test]
fn api_cli_key_not_in_argv() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap().to_string();
    for args in [&["--key", "awgk_secret", "GET", "/x"][..], &["--key", "awgk_secret"], &["--key=awgk_secret", "GET", "/x"], &["GET", "/x", "--key", "awgk_secret"], &["GET", "--key", "awgk_secret"]] {
        let (ok, _, err) = cli(&[&["--listen", &addr], args].concat());
        assert_eq!((ok, err.as_str()), (false, "api: неизвестный флаг --key\n"), "{args:?}");
    }
    let (_, _, usage) = cli(&[]);
    assert!(usage.contains("[--key-file <file>]") && !usage.contains("--key "), "{usage}");
    assert!(untouched(&l));
}

fn chmod(f: impl AsRef<Path>, mode: u32) {
    std::fs::set_permissions(f, std::fs::Permissions::from_mode(mode)).unwrap();
}

// Мутации: без проверки прав; смотреть только запись; только группу → красный.
#[test]
fn api_cli_key_file_open_to_others_fails_before_connect() {
    let (t, l) = (tmp("openkey"), TcpListener::bind("127.0.0.1:0").unwrap());
    let f = t.join("key");
    let f = f.to_str().unwrap();
    std::fs::write(f, "awgk_secret").unwrap();
    for mode in [0o644, 0o640, 0o604, 0o602, 0o700] {
        chmod(f, mode);
        let (ok, out, err) = cli(&["--listen", &l.local_addr().unwrap().to_string(), "--key-file", f, "GET", "/api/health"]);
        let want = format!("--key-file {f}: права {mode:o} шире 600, а ключ заменяет пароль панели: выполните chmod 600 {f}\n");
        assert_eq!((ok, out.as_str(), err), (false, "", want));
    }
    assert!(untouched(&l));
}

#[test]
fn api_cli_missing_key_file_fails_before_connect() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let (ok, out, err) = cli(&["--listen", &l.local_addr().unwrap().to_string(), "--key-file", "/nonexistent/key", "GET", "/api/health"]);
    assert!(!ok && out.is_empty() && err.starts_with("--key-file /nonexistent/key: "), "{out}{err}");
    assert!(untouched(&l));
}

// Мутации: пустой файл — ключ; пробелы — ключ → красный.
#[test]
fn api_cli_empty_key_file_fails_before_connect() {
    let (t, l) = (tmp("emptykey"), TcpListener::bind("127.0.0.1:0").unwrap());
    let f = t.join("key");
    let f = f.to_str().unwrap();
    for text in ["", " \t\n"] {
        std::fs::write(f, text).unwrap();
        chmod(f, 0o600);
        let (ok, out, err) = cli(&["--listen", &l.local_addr().unwrap().to_string(), "--key-file", f, "GET", "/api/health"]);
        assert_eq!((ok, out.as_str(), err), (false, "", format!("--key-file {f}: файл пуст\n")), "{text:?}");
    }
    assert!(untouched(&l));
}
