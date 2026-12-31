//! Чужой процесс: сигнал ему, что названо в его аргументах.

use std::ffi::{OsStr, OsString};
use std::os::unix::ffi::OsStrExt;
use std::path::Path;

pub use awgm_proto::exit::ended;

/// `target` > 0 — процесс, < 0 — группа.
pub fn kill(target: i32, sig: libc::c_int) {
    // SAFETY: kill(2) без указателей; ESRCH (процесса или группы уже нет) — не ошибка.
    unsafe { libc::kill(target, sig) };
}

/// Аргумент процесса `pid`, стоящий за `flag`.
pub fn arg_after(proc: &Path, pid: i32, flag: &str) -> Option<String> {
    let line = std::fs::read(proc.join(pid.to_string()).join("cmdline")).ok()?;
    let mut args = line.split(|b| *b == 0).skip_while(|a| *a != flag.as_bytes());
    String::from_utf8(args.nth(1)?.to_vec()).ok()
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
