//! Чужой процесс: сигнал ему, чем он кончился, что названо в его аргументах.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::process::ExitStatusExt;
use std::path::Path;
use std::process::ExitStatus;

/// `target` > 0 — процесс, < 0 — группа.
pub fn kill(target: i32, sig: libc::c_int) {
    // SAFETY: kill(2) без указателей; ESRCH (процесса или группы уже нет) — не ошибка.
    unsafe { libc::kill(target, sig) };
}

/// Имена файлов из аргументов всех процессов (`<proc>/<pid>/cmdline`). Без пути: он мог быть
/// относительным. Процесс, кончившийся на ходу, пропускается.
pub fn files_in_args(proc: &Path) -> std::io::Result<Vec<OsString>> {
    let mut out = Vec::new();
    for p in std::fs::read_dir(proc)? {
        let line = std::fs::read(p?.path().join("cmdline")).unwrap_or_default();
        out.extend(line.split(|b| *b == 0).filter_map(|a| Path::new(OsStr::from_bytes(a)).file_name()).map(OsStr::to_owned));
    }
    Ok(out)
}

/// Чем кончился процесс, кроме кода 0: текст причины.
pub fn ended(status: Option<ExitStatus>) -> String {
    match (status.and_then(|s| s.code()), status.and_then(|s| s.signal())) {
        (Some(c), _) => format!("код {c}"),
        (None, Some(s)) => format!("сигнал {s}"),
        (None, None) => "статус выхода не получен".to_owned(),
    }
}
