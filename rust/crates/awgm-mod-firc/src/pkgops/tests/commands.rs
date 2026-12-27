//! Внешние команды: вывод, сроки, каталог ipk и жизнь `opkg` дольше модуля.

use super::*;
use crate::command::OUTPUT_MAX;
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::thread;

// B31, B17: в тексте — конец вывода, stderr важнее stdout, ссылок нет.
#[test]
fn b31_diagnostics_keep_tail_and_stderr_priority() {
    let fx = Fx::new("diag");
    fx.hook("install", "i=1; while [ $i -le 200 ]; do echo \"stdout line $i\"; echo \"stderr line $i\" >&2; i=$((i+1)); done; echo 'final (https://h/x?key=1) cause' >&2; exit 1");
    let e = fx.install().unwrap_err().to_string();
    assert!(e.ends_with("stderr line 200\nfinal ([url]) cause"), "{e}");
    assert!(!e.contains("stderr line 1\n") && !e.contains("stdout"), "{e}");
    assert!(e.len() <= "opkg install: ".len() + OUTPUT_MAX, "{}", e.len());
    fx.hook("install", "echo причина; exit 1");
    assert_eq!(fx.install(), Err(PackageOpError::Install("причина".into())));
}

// B31: срок команды вышел — снята вся её группа, ответ — отказ, замок свободен.
#[test]
fn b31_overdue_command_is_killed_with_descendants() {
    thread::scope(|scope| {
        for step in ["update", "info", "fetch", "install"] {
            scope.spawn(move || {
                let fx = Fx::new(step);
                let (seen, ours) = fifo(&fx.d.join("seen"));
                fx.hook(step, "echo шум >&2; ( printf x; sleep 30; printf late ) > \"$D/seen\" & wait");
                let mut ops = fx.ops();
                let limits = if step == "fetch" { &mut ops.fetch_limits } else { &mut ops.opkg_limits };
                limits.bound = Duration::from_secs(10);
                let e = install(&ops).unwrap_err().to_string();
                assert!(e.ends_with(": не закончилась за 10 с, снята: шум"), "{step}: {e}");
                drop(ours);
                // Чтение кончается, когда пишущих нет: живой потомок дописал бы `late`.
                let seen = rest(seen);
                assert!(!seen.contains("late"), "{step}: потомок пережил срок");
                assert_eq!(fx.lock.status(), OpStatus { error: Some(e), ..OpStatus::default() });
                assert!(fx.lock.begin(Action::Install).is_some(), "{step}");
            });
        }
    });
    assert_eq!((OPKG_LIMITS.bound, FETCH_LIMITS.bound), (Duration::from_secs(600), Duration::from_secs(600)));
}

// B31: `opkg` по сроку получает SIGINT и дописывает базу — и тогда, когда сам модуль запущен с
// игнорированием SIGINT. Не послушался — снят SIGKILL после второго срока.
#[test]
fn b31_overdue_opkg_is_interrupted_first() {
    // SAFETY: системный вызов без указателей. Наследуют это только дочерние процессы тестов, и
    // каждый, кому SIGINT важен, запущен здесь.
    unsafe { libc::signal(libc::SIGINT, libc::SIG_IGN) };
    let fx = Fx::new("interrupt");
    fx.hook("install", "trap 'echo база > \"$D/base\"; exit 130' INT; i=0; while [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done");
    let mut ops = fx.ops();
    ops.opkg_limits.bound = Duration::from_secs(10);
    assert_eq!(install(&ops), Err(PackageOpError::Install("не закончилась за 10 с, снята".into())));
    assert_eq!(fs::read_to_string(fx.d.join("base")).unwrap(), "база\n");

    fx.hook("install", "trap 'echo INT >> \"$D/ints\"' INT; i=0; while [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done; echo late >> \"$D/ints\"");
    ops.opkg_limits.grace = Some(Duration::from_secs(5));
    assert_eq!(install(&ops), Err(PackageOpError::Install("не закончилась за 10 с, снята".into())));
    assert_eq!(fs::read_to_string(fx.d.join("ints")).unwrap(), "INT\n");
    assert_eq!(OPKG_LIMITS.grace, Some(Duration::from_secs(60)));
}

// B31: загрузчика по сроку снимает сразу SIGKILL; ход загрузки в текст отказа не идёт.
#[test]
fn b31_overdue_fetch_is_killed_without_progress_in_text() {
    let fx = Fx::new("slow");
    fx.hook("fetch", "trap 'echo INT > \"$D/ints\"' INT; echo download 5 9; i=0; while [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done");
    let mut ops = fx.ops();
    ops.fetch_limits.bound = Duration::from_secs(10);
    assert_eq!(install(&ops), Err(PackageOpError::Fetch("не закончилась за 10 с, снята".into())));
    assert!(!fx.d.join("ints").exists());
}

// B31: каталог ipk создаёт слой, доступ к нему — только владельцу.
#[test]
fn b31_ipk_dir_is_private() {
    use std::os::unix::fs::PermissionsExt;
    let fx = Fx::new("private");
    fx.install().unwrap();
    assert_eq!(fs::metadata(fx.d.join("ipk")).unwrap().permissions().mode() & 0o777, 0o700);
}

// B31: модуль со всей группой убит посреди `opkg install` — opkg пишет вывод дальше и
// доделывает установку. Модулем служит этот же тест в отдельном процессе.
#[test]
fn b31_opkg_outlives_module() {
    const DIR: &str = "AWGM_FIRC_TEST_MODULE";
    if let Some(d) = std::env::var_os(DIR) {
        let _ = install(&ops_at(Path::new(&d), Arc::default()));
        return;
    }
    let fx = Fx::new("outlives");
    let (mut seen, ours) = fifo(&fx.d.join("seen"));
    let (_, release) = fifo(&fx.d.join("release"));
    fx.hook("install", &format!("exec 3> \"$D/seen\" 4< \"$D/release\"; printf x >&3; cat <&4; echo out; echo err >&2; {}; printf done >&3", fx.installs(VERSION)));
    // Пишущий конец — у модуля (stdin): кончится раньше времени — чтение вернёт конец файла.
    let mut module = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "pkgops::tests::commands::b31_opkg_outlives_module"])
        .env(DIR, &*fx.d)
        .process_group(0)
        .stdin(ours)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut entered = [0];
    let n = seen.read(&mut entered).unwrap();
    // SAFETY: системный вызов без указателей; процесс ещё не подобран.
    unsafe { libc::kill(-(module.id() as libc::pid_t), libc::SIGKILL) };
    module.wait().unwrap();
    drop(release);
    assert_eq!((n, rest(seen).as_str()), (1, "done"));
    assert!(matches!(detect(&fx.d.join("root"), MINIMUM_VERSION), Ok(PackageInfo::Ready { .. })));
}
