//! Файл состояния в tmpfs, 0600: заменяется целиком, без fsync — перезагрузку он не переживает.

use std::io::{self, ErrorKind, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

/// Каталога нет — создаётся, 0700.
pub fn write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::DirBuilder::new().recursive(true).mode(0o700).create(dir)?;
    }
    let part = part(path);
    // След оборванной записи: `create_new` на нём отказал бы.
    let _ = std::fs::remove_file(&part);
    let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o600).open(&part)?;
    let r = f.write_all(bytes).and_then(|()| std::fs::rename(&part, path));
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    r
}

/// Снимает файл и след оборванной записи; их нет — не отказ.
pub fn remove(path: &Path) -> io::Result<()> {
    for p in [path, &part(path)] {
        match std::fs::remove_file(p) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(e),
            _ => {}
        }
    }
    Ok(())
}

fn part(path: &Path) -> PathBuf {
    let mut p = path.as_os_str().to_owned();
    p.push(".part");
    p.into()
}
