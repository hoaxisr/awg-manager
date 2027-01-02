//! Скрипт `NN-awgm-…` в каталоге хуков прошивки, `/opt/etc/ndm/*.d` (MODULES.md §8): у ядра и у модулей.

use std::io::{self, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// Ставит `path` с текстом `body`, 0755, с каталогом до него. Совпавшее содержимое не переписывается
/// (флеш), только права; иначе `.part` → fsync → rename. `.part` лежит над каталогом хуков: в самом каталоге
/// прошивка успевает взять его за хук. `warn` — о том, что установку не отменяет.
pub fn install(path: &Path, body: &[u8], warn: impl FnOnce(String)) -> io::Result<()> {
    let dir = path.parent().unwrap_or(Path::new("."));
    std::fs::DirBuilder::new().recursive(true).mode(0o755).create(dir)?;
    let exec = std::fs::Permissions::from_mode(0o755);
    match std::fs::read(path) {
        // Права трогаются, только если сбиты: chmod пишет ctime в инод на флеше на каждом старте.
        Ok(cur) if cur == body => {
            if std::fs::metadata(path)?.permissions().mode() & 0o7777 == 0o755 {
                return Ok(());
            }
            return std::fs::set_permissions(path, exec);
        }
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let mut part = dir.as_os_str().to_owned();
    for s in [".".as_ref(), path.file_name().unwrap_or_default(), ".part".as_ref()] {
        part.push(s);
    }
    let part = PathBuf::from(part);
    let r = (|| {
        let _ = std::fs::remove_file(&part);
        let mut f = std::fs::OpenOptions::new().write(true).create_new(true).mode(0o755).open(&part)?;
        f.write_all(body)?;
        // mode при open режется umask — права ставятся явно.
        f.set_permissions(exec)?;
        f.sync_all()?;
        std::fs::rename(&part, path)
    })();
    if r.is_err() {
        let _ = std::fs::remove_file(&part);
        return r;
    }
    // Сбой fsync каталога после rename не отменяет установку (Р4): скрипт уже на месте.
    if let Err(e) = std::fs::File::open(dir).and_then(|d| d.sync_all()) {
        warn(format!("fsync каталога {}: {e}", dir.display()));
    }
    Ok(())
}

/// Снимает файл; нет его — успех.
pub fn remove(path: &Path) -> io::Result<()> {
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => Err(e),
        _ => Ok(()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::TmpDir;

    // Мутации: `.part` в каталоге хуков (занятое имя не даст поставить); `.part` остаётся после замены → красный.
    #[test]
    fn the_part_is_never_in_the_hooks_directory() {
        let ndm = TmpDir::new("hookfile");
        let hooks = ndm.join("netfilter.d");
        std::fs::create_dir_all(hooks.join("50-awgm-x.sh.part")).unwrap();
        install(&hooks.join("50-awgm-x.sh"), b"#!/bin/sh\n", |w| panic!("{w}")).unwrap();
        assert_eq!(std::fs::read(hooks.join("50-awgm-x.sh")).unwrap(), b"#!/bin/sh\n");
        assert_eq!(std::fs::read_dir(&*ndm).unwrap().count(), 1);
    }
}
