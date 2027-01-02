use super::*;

/// `up` в репозитории-заготовке `repo` со скриптом `core` вместо `awgm-core`; `<repo>/bin`
/// впереди в PATH. Возврат — после строки `I HTTP:` ядра.
fn up_with_core(repo: &Path, core: &str) -> (Up, Receiver<String>, Vec<String>) {
    for p in ["rust/crates/awgm-mod-hello", "rust/target/debug", "bin"] {
        std::fs::create_dir_all(repo.join(p)).unwrap();
    }
    for (f, text) in [("rust/Cargo.toml", ""), ("rust/crates/awgm-mod-hello/manifest.json", r#"{"version":"1.0.0"}"#), ("rust/target/debug/awgm-mod-hello", "")] {
        std::fs::write(repo.join(f), text).unwrap();
    }
    executable(&repo.join("rust/target/debug/awgm-core"), &format!("#!/bin/sh\n{core}\n"));
    let mut c = Command::new(env!("CARGO_BIN_EXE_awgm-devkit"))
        .args(["up", "--module", "hello", "--dir", "dev"])
        .current_dir(repo)
        .env("PATH", format!("{}:{}", repo.join("bin").display(), std::env::var("PATH").unwrap()))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let rx = lines(&mut c);
    let up = Up::new(c);
    let mut seen = Vec::new();
    until_line(&rx, &mut seen, |l| l.starts_with("API: ").then_some(()));
    (up, rx, seen)
}

/// Ядро-заглушка: «слушает» и живёт до сигнала; один процесс.
const IDLE_CORE: &str = "echo 'I HTTP: 127.0.0.1:1' >&2\nexec tail -f /dev/null";

// `tail` умирает от SIGTERM, то есть ядро остановилось не чисто. Мутация: после сигнала код
// ядра не смотреть → `up` вышел с 0, красный.
#[test]
fn up_reports_unclean_core_exit_after_signal() {
    let repo = TmpDir::new("unclean");
    let (mut up, rx, mut seen) = up_with_core(&repo, IDLE_CORE);
    kill("-TERM", up.pid);
    let st = up.wait();
    assert_eq!(st.code(), Some(1), "{seen:#?}");
    until_line(&rx, &mut seen, |l| l.starts_with("ядро вышло: ").then_some(()));
}

// Первый `kill` отказывает, второй шлёт сигнал. Мутация: `term_core` всегда true → второй
// сигнал не принят, `up` не вышел, красный.
#[test]
fn up_retries_term_after_failed_kill() {
    let repo = TmpDir::new("retry");
    let (mut up, rx, mut seen) = up_with_core(&repo, IDLE_CORE);
    executable(&repo.join("bin/kill"), "#!/bin/sh\nif [ -e \"$0.failed\" ]; then kill \"$@\"; else : >\"$0.failed\"; exit 1; fi\n");
    kill("-TERM", up.pid);
    until_line(&rx, &mut seen, |l| l.starts_with("kill -TERM ").then_some(()));
    kill("-TERM", up.pid);
    up.wait();
}
