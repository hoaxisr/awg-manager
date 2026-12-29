//! Внешние команды: вывод и сроки.

use super::*;
use std::thread;

// B31, B17: в тексте — конец вывода, stderr важнее stdout, ссылок нет.
#[test]
fn b31_diagnostics_keep_tail_and_stderr_priority() {
    let fx = Fx::new("diag");
    hook(&fx, "install", "i=1; while [ $i -le 200 ]; do echo \"stdout line $i\"; echo \"stderr line $i\" >&2; i=$((i+1)); done; echo 'final (https://h/x?key=1) cause' >&2; exit 1");
    let e = fx.install().unwrap_err().to_string();
    assert!(e.ends_with("stderr line 200\nfinal ([url]) cause"), "{e}");
    assert!(!e.contains("stderr line 1\n") && !e.contains("stdout"), "{e}");
    assert!(e.len() <= "opkg install: ".len() + OUTPUT_MAX, "{}", e.len());
    hook(&fx, "install", "echo причина; exit 1");
    assert_eq!(fx.install(), Err(PackageOpError::Install("причина".into())));
}

// B31: срок команды вышел — снята вся её группа, ответ — отказ.
#[test]
fn b31_overdue_command_is_killed_with_descendants() {
    thread::scope(|scope| {
        for step in ["update", "info", "fetch", "install"] {
            scope.spawn(move || {
                let fx = Fx::new(step);
                let (seen, ours) = fifo(&fx.d.join("seen"));
                hook(&fx, step, "echo шум >&2; ( printf x; sleep 30; printf late ) > \"$D/seen\" & wait");
                let mut ops = fx.ops();
                let limits = if step == "fetch" { &mut ops.fetch_limits } else { &mut ops.opkg_limits };
                limits.bound = Duration::from_secs(10);
                let e = install(&ops).unwrap_err().to_string();
                assert!(e.ends_with(": не закончилась за 10 с, снята: шум"), "{step}: {e}");
                drop(ours);
                // Чтение кончается, когда пишущих нет: живой потомок дописал бы `late`.
                let seen = rest(seen);
                assert!(!seen.contains("late"), "{step}: потомок пережил срок");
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
    hook(&fx, "install", "trap 'echo база > \"$D/base\"; exit 130' INT; i=0; while [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done");
    let mut ops = fx.ops();
    ops.opkg_limits.bound = Duration::from_secs(10);
    assert_eq!(install(&ops), Err(PackageOpError::Install("не закончилась за 10 с, снята".into())));
    assert_eq!(fs::read_to_string(fx.d.join("base")).unwrap(), "база\n");

    hook(&fx, "install", "trap 'echo INT >> \"$D/ints\"' INT; i=0; while [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done; echo late >> \"$D/ints\"");
    ops.opkg_limits.grace = Some(Duration::from_secs(5));
    assert_eq!(install(&ops), Err(PackageOpError::Install("не закончилась за 10 с, снята".into())));
    assert_eq!(fs::read_to_string(fx.d.join("ints")).unwrap(), "INT\n");
    assert_eq!(OPKG_LIMITS.grace, Some(Duration::from_secs(60)));
}

// B31: загрузчика по сроку снимает сразу SIGKILL; ход загрузки в текст отказа не идёт.
#[test]
fn b31_overdue_fetch_is_killed_without_progress_in_text() {
    let fx = Fx::new("slow");
    hook(&fx, "fetch", "trap 'echo INT > \"$D/ints\"' INT; echo download 5 9; i=0; while [ $i -lt 30 ]; do sleep 1; i=$((i+1)); done");
    let mut ops = fx.ops();
    ops.fetch_limits.bound = Duration::from_secs(10);
    assert_eq!(install(&ops), Err(PackageOpError::Fetch("не закончилась за 10 с, снята".into())));
    assert!(!fx.d.join("ints").exists());
}
