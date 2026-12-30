//! Записи tar: счёт и путь. Общее у архива модуля и пакета Phobos.

use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::path::{Component, Path, PathBuf};

use crate::module::Fail;

pub(crate) fn bad(why: impl std::fmt::Display) -> Fail {
    Fail::Archive(why.to_string())
}

/// Ещё одна запись; сверх `max` — отказ.
pub(crate) fn one_more(count: &mut usize, max: usize) -> Result<(), Fail> {
    *count += 1;
    if *count > max { Err(bad(format!("записей в архиве больше {max}"))) } else { Ok(()) }
}

/// Относительный путь записи: ведущий `./` отброшен, остальное — обычные имена. Пусто — корень.
pub(crate) fn rel_path(raw: &[u8]) -> Result<PathBuf, Fail> {
    let mut out = PathBuf::new();
    for (i, c) in Path::new(OsStr::from_bytes(raw)).components().enumerate() {
        match c {
            Component::CurDir if i == 0 => {}
            Component::Normal(n) => out.push(n),
            _ => return Err(bad(format!("недопустимый путь в архиве: {:?}", String::from_utf8_lossy(raw)))),
        }
    }
    Ok(out)
}
