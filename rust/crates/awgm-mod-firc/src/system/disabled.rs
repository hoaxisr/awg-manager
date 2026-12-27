//! Метка `/opt/etc/firc/disabled` (B14, Q9).

use std::fs::{self, File, OpenOptions};
use std::io::{self, ErrorKind};
use std::os::unix::fs::OpenOptionsExt;
use std::path::Path;

pub(super) const DISABLED_PATH: &str = "opt/etc/firc/disabled";

/// Проверяет наличие метки `/opt/etc/firc/disabled` (семантика `disabled_flag.c`:
/// любая ошибка `stat`, кроме `ENOENT`, считается наличием метки).
pub fn disabled_present(root: &Path) -> bool {
    match fs::metadata(root.join(DISABLED_PATH)) {
        Ok(_) => true,
        Err(error) if error.kind() == ErrorKind::NotFound => false,
        Err(_) => true,
    }
}

/// Создаёт пустую метку `/opt/etc/firc/disabled` и синхронизирует каталог.
pub fn set_disabled(root: &Path) -> io::Result<()> {
    let path = root.join(DISABLED_PATH);
    let dir = path
        .parent()
        .expect("DISABLED_PATH содержит родительский каталог");
    fs::create_dir_all(dir)?;
    OpenOptions::new()
        .write(true)
        .create(true)
        .truncate(true)
        .mode(0o644)
        .open(&path)?;
    sync_dir(dir)
}

/// Снимает метку `/opt/etc/firc/disabled` (`ENOENT` — успех) и синхронизирует каталог.
pub fn remove_disabled(root: &Path) -> io::Result<()> {
    let path = root.join(DISABLED_PATH);
    match fs::remove_file(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(()),
        Err(error) => return Err(error),
    }
    let dir = path
        .parent()
        .expect("DISABLED_PATH содержит родительский каталог");
    sync_dir(dir)
}

fn sync_dir(dir: &Path) -> io::Result<()> {
    File::open(dir)?.sync_all()
}
