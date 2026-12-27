//! Хук-скрипт `50-awgm-core.sh`: текст и установка в каталоги хуков NDMS.

use std::io::{self, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use super::SCRIPT_NAME;

/// Каталоги хуков, в которые ставится скрипт; имя каталога без `.d` — `type=` строки.
const HOOK_DIRS: [&str; 5] = ["ifcreated.d", "ifdestroyed.d", "iflayerchanged.d", "ifipchanged.d", "time.d"];

const SCRIPT_TEMPLATE: &str = include_str!("../hook-script.sh");

/// Путь подставляется в шаблон как есть, без кавычек (шаблон дословный): допускаются только
/// `[A-Za-z0-9/._-]` — пробел или метасимвол shell сломал бы `>>` или стал бы командой.
fn render_script(spool_file: &Path) -> io::Result<String> {
    let p = spool_file.as_os_str().as_bytes();
    if p.is_empty() || !p.iter().all(|&b| b.is_ascii_alphanumeric() || b"/._-".contains(&b)) {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            format!("путь spool {:?}: допустимы только [A-Za-z0-9/._-]", spool_file),
        ));
    }
    // Проверено выше: путь — ASCII.
    Ok(SCRIPT_TEMPLATE.replace("@SPOOL@", &spool_file.to_string_lossy()))
}

/// Ставит `50-awgm-core.sh` во все каталоги хуков. Совпавшее содержимое не переписывается
/// (флеш), только права; иначе `.part` → fsync → rename. Чужие файлы каталогов не трогаются.
/// Все каталоги пробуются; наружу — первая ошибка.
pub fn install(ndm_dir: &Path, spool_file: &Path) -> io::Result<()> {
    let body = render_script(spool_file)?;
    let mut first = None;
    for d in HOOK_DIRS {
        let path = ndm_dir.join(d).join(SCRIPT_NAME);
        if let Err(e) = install_one(&path, body.as_bytes()) {
            crate::log::error(format_args!("хуки ndm: установка {}: {e}", path.display()));
            first.get_or_insert(io::Error::new(e.kind(), format!("{}: {e}", path.display())));
        }
    }
    first.map_or(Ok(()), Err)
}

fn install_one(path: &Path, body: &[u8]) -> io::Result<()> {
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
    let mut part = path.as_os_str().to_owned();
    part.push(".part");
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
        crate::log::warn(format_args!("хуки ndm: fsync каталога {}: {e}", dir.display()));
    }
    Ok(())
}

/// Снимает `50-awgm-core.sh` из всех каталогов хуков (удаление пакета); нет файла — успех. Все
/// каталоги пробуются; наружу — первая ошибка.
pub fn remove(ndm_dir: &Path) -> io::Result<()> {
    let mut first = None;
    for d in HOOK_DIRS {
        let path = ndm_dir.join(d).join(SCRIPT_NAME);
        if let Err(e) = std::fs::remove_file(&path)
            && e.kind() != io::ErrorKind::NotFound
        {
            first.get_or_insert(io::Error::new(e.kind(), format!("{}: {e}", path.display())));
        }
    }
    first.map_or(Ok(()), Err)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ndms::hooks::{HookKind, SPOOL_FILE, parse_line};
    use crate::testutil::{TmpDir, ino};
    use std::os::unix::fs::{MetadataExt, PermissionsExt};
    use std::time::Duration;

    // Отказ в одном каталоге остальные не держит. Мутации: остановиться на первом отказе → скрипт
    // остался; `NotFound` — отказ → `Err` на чистом роутере, красный.
    #[test]
    fn remove_takes_all_scripts_and_only_them() {
        let t = TmpDir::new("rmhooks");
        remove(&t).unwrap();
        install(&t, &t.join("events")).unwrap();
        let other = t.join(HOOK_DIRS[0]).join("50-awgm-hello-x.sh");
        std::fs::write(&other, "x").unwrap();
        // Не снять: на месте файла каталог.
        let stuck = t.join(HOOK_DIRS[0]).join(SCRIPT_NAME);
        std::fs::remove_file(&stuck).unwrap();
        std::fs::create_dir(&stuck).unwrap();
        let e = remove(&t).unwrap_err();
        assert!(e.to_string().starts_with(stuck.to_str().unwrap()), "{e}");
        assert!(HOOK_DIRS[1..].iter().all(|d| !t.join(d).join(SCRIPT_NAME).exists()) && other.exists());
        std::fs::remove_dir(&stuck).unwrap();
        remove(&t).unwrap();
    }

    /// Go TestHookScript_NoForks: пустой PATH ловит внешние утилиты, но не `$(…)`/backtick
    /// со встроенными командами — проверка текста шаблона.
    #[test]
    fn rci_b13_hook_script_no_forks() {
        for bad in ["$(", "`", "curl", "wget", "sed", "awk", "/opt/sbin/ip"] {
            assert!(!SCRIPT_TEMPLATE.contains(bad), "в хук-скрипте {bad:?}");
        }
    }

    #[test]
    fn rci_b13_spool_path_outside_charset_rejected() {
        for bad in ["/var/run/a b/ndm-hooks", "/tmp/$(reboot)", "/tmp/x;y", "/tmp/\u{43f}", "/tmp/a'b", ""] {
            let e = render_script(Path::new(bad)).unwrap_err();
            assert_eq!(e.kind(), io::ErrorKind::InvalidInput, "{bad:?}");
        }
        let ndm = TmpDir::new("badpath");
        assert!(install(&ndm, Path::new("/tmp/a b/ndm-hooks")).is_err());
        assert_eq!(std::fs::read_dir(&*ndm).unwrap().count(), 0, "при негодном пути ничего не ставится");
        assert!(render_script(Path::new("/var/run/awgm-core/hooks/ndm-hooks.x_1-2")).is_ok());
    }

    #[test]
    fn rci_b13_install_unchanged_keeps_ctime() {
        let ndm = TmpDir::new("ctime");
        let spool = Path::new("/var/run/awgm-core/hooks/ndm-hooks");
        install(&ndm, spool).unwrap();
        let ctime = |p: &Path| {
            let m = std::fs::metadata(p).unwrap();
            (m.ctime(), m.ctime_nsec())
        };
        let before: Vec<_> = HOOK_DIRS.iter().map(|d| ctime(&ndm.join(d).join(SCRIPT_NAME))).collect();
        // ctime на tmpfs/ext4 идёт грубыми часами ядра (тик до 10 мс): пауза больше тика.
        std::thread::sleep(Duration::from_millis(50));
        install(&ndm, spool).unwrap();
        let after: Vec<_> = HOOK_DIRS.iter().map(|d| ctime(&ndm.join(d).join(SCRIPT_NAME))).collect();
        assert_eq!(before, after, "инод скрипта тронут");
    }

    #[test]
    fn rci_b13_script_rendered_with_own_spool() {
        let p = Path::new("/var/run/awgm-core/hooks/ndm-hooks");
        let s = render_script(p).unwrap();
        assert!(!s.contains("@SPOOL@"));
        assert!(s.contains(">> /var/run/awgm-core/hooks/ndm-hooks\n"));
        assert!(!s.contains("awg-manager/"));
    }

    #[test]
    fn rci_b13_script_appends_only_when_dir_exists() {
        let root = TmpDir::new("script");
        let spool_dir = root.join("run/hooks");
        let spool = spool_dir.join(SPOOL_FILE);
        let hook_dir = root.join("ifcreated.d");
        std::fs::create_dir_all(&hook_dir).unwrap();
        let script = hook_dir.join(SCRIPT_NAME);
        std::fs::write(&script, render_script(&spool).unwrap()).unwrap();
        // Пустой PATH: любая внешняя утилита в скрипте упала бы «not found».
        let run = || {
            std::process::Command::new("/bin/sh")
                .arg(&script)
                .env_clear()
                .env("PATH", "")
                .env("id", "X")
                .env("system_name", "y")
                .output()
                .unwrap()
        };
        let out = run();
        assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
        assert!(!spool_dir.exists() && !spool.exists(), "без каталога spool ничего не создаётся");

        std::fs::create_dir_all(&spool_dir).unwrap();
        let out = run();
        assert!(out.status.success() && out.stdout.is_empty() && out.stderr.is_empty(), "{out:?}");
        let data = std::fs::read_to_string(&spool).unwrap();
        assert_eq!(data.matches('\n').count(), 1, "{data:?}");
        assert!(data.starts_with("type=ifcreated&id=X&system_name=y&layer=&level=&address=&t="), "{data:?}");
        let h = parse_line(data.trim_end()).unwrap();
        assert_eq!((h.kind, h.id.as_str(), h.system_name.as_str()), (HookKind::IfCreated, "X", "y"));
    }

    // Скрипт `time.d`, как его зовёт прошивка (стенд 25.12, 5.2.2): аргумент `start`, данных
    // интерфейса в окружении нет. Мутация: без `time.d` в `HOOK_DIRS` → скрипта нет, красный.
    #[test]
    fn time_hook_script_line_parses() {
        let t = TmpDir::new("time");
        let spool = t.join("hooks").join(SPOOL_FILE);
        std::fs::create_dir_all(spool.parent().unwrap()).unwrap();
        install(&t.join("ndm"), &spool).unwrap();
        let script = t.join("ndm/time.d").join(SCRIPT_NAME);
        let st = std::process::Command::new("/bin/sh").arg(script).arg("start").env_clear().env("timezone", "MSK-3").status().unwrap();
        assert!(st.success());
        let h = parse_line(std::fs::read_to_string(&spool).unwrap().trim_end()).unwrap();
        assert_eq!((h.kind, h.id.as_str(), h.system_name.as_str()), (HookKind::Time, "", ""));
    }

    #[test]
    fn rci_b13_install_writes_all_scripts_0755() {
        let ndm = TmpDir::new("install");
        let spool = Path::new("/var/run/awgm-core/hooks/ndm-hooks");
        let foreign = ndm.join("ifcreated.d/50-awg-manager.sh");
        std::fs::create_dir_all(foreign.parent().unwrap()).unwrap();
        std::fs::write(&foreign, b"#!/bin/sh\n# go 2.x\n").unwrap();
        let foreign_ino = ino(&foreign);
        install(&ndm, spool).unwrap();
        for d in HOOK_DIRS {
            let p = ndm.join(d).join(SCRIPT_NAME);
            assert_eq!(std::fs::read_to_string(&p).unwrap(), render_script(spool).unwrap(), "{d}");
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o7777, 0o755, "{d}");
        }
        assert_eq!(std::fs::read(&foreign).unwrap(), b"#!/bin/sh\n# go 2.x\n");
        assert_eq!(ino(&foreign), foreign_ino);
    }

    #[test]
    fn rci_b13_install_idempotent() {
        let ndm = TmpDir::new("idem");
        let spool = Path::new("/var/run/awgm-core/hooks/ndm-hooks");
        install(&ndm, spool).unwrap();
        let inos: Vec<u64> = HOOK_DIRS.iter().map(|d| ino(&ndm.join(d).join(SCRIPT_NAME))).collect();
        let bent = ndm.join("ifdestroyed.d").join(SCRIPT_NAME);
        std::fs::set_permissions(&bent, std::fs::Permissions::from_mode(0o600)).unwrap();
        install(&ndm, spool).unwrap();
        for (d, i) in HOOK_DIRS.iter().zip(inos) {
            let p = ndm.join(d).join(SCRIPT_NAME);
            assert_eq!(ino(&p), i, "{d}: файл переписан");
            assert_eq!(std::fs::metadata(&p).unwrap().permissions().mode() & 0o7777, 0o755, "{d}");
        }
    }

    #[test]
    fn rci_b13_install_replaces_changed_content() {
        let ndm = TmpDir::new("replace");
        let spool = Path::new("/var/run/awgm-core/hooks/ndm-hooks");
        let p = ndm.join("iflayerchanged.d").join(SCRIPT_NAME);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(&p, b"#!/bin/sh\n# old\n").unwrap();
        let before = ino(&p);
        install(&ndm, spool).unwrap();
        assert_eq!(std::fs::read_to_string(&p).unwrap(), render_script(spool).unwrap());
        assert_ne!(ino(&p), before);
        let names: Vec<String> = std::fs::read_dir(p.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().into_string().unwrap())
            .collect();
        assert_eq!(names, [SCRIPT_NAME], "остался .part");
    }
}
