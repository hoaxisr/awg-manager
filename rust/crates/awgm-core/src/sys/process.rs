//! Чужой процесс: сигнал ему и чем он кончился.

use std::os::unix::process::ExitStatusExt;
use std::process::ExitStatus;

/// `target` > 0 — процесс, < 0 — группа.
pub fn kill(target: i32, sig: libc::c_int) {
    // SAFETY: kill(2) без указателей; ESRCH (процесса или группы уже нет) — не ошибка.
    unsafe { libc::kill(target, sig) };
}

/// Чем кончился процесс, кроме кода 0: текст причины.
pub fn ended(status: Option<ExitStatus>) -> String {
    match (status.and_then(|s| s.code()), status.and_then(|s| s.signal())) {
        (Some(c), _) => format!("код {c}"),
        (None, Some(s)) => format!("сигнал {s}"),
        (None, None) => "статус выхода не получен".to_owned(),
    }
}
