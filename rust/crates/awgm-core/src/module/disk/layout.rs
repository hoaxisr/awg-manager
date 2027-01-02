//! Раскладка версии модуля: каталоги, переключение `current`.

use super::*;

pub(super) fn ensure_dir(d: &Path, up: Option<&Path>) -> io::Result<()> {
    match std::fs::create_dir(d) {
        Err(e) if e.kind() == ErrorKind::AlreadyExists => Ok(()),
        Err(e) => Err(at(d, e)),
        Ok(()) => {
            // `mkdir` режется umask.
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o755)).map_err(|e| at(d, e))?;
            up.map_or(Ok(()), sync_dir)
        }
    }
}

/// Каталоги `modules` и `<имя>/`, 0755 (П4). Блокирующее.
pub(in crate::module) fn make_home(modules: &Path, home: &Path) -> io::Result<()> {
    ensure_dir(modules, modules.parent())?;
    ensure_dir(home, Some(modules))
}

/// Файл для потоковой загрузки стороннего архива (в каталоге модулей). Прежнее неподтверждённое
/// (`.staging`) стирается раньше: вдвоём с принимаемым архивом они могли бы не поместиться.
/// Блокирующее.
pub(crate) fn create_upload(modules: &Path, path: &Path) -> io::Result<std::fs::File> {
    ensure_dir(modules, modules.parent())?;
    let staging = modules.join(STAGING);
    try_remove(&staging).map_err(|e| at(&staging, e))?;
    match std::fs::remove_file(path) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(at(path, e)),
        _ => {}
    }
    std::fs::File::options().write(true).create_new(true).mode(0o600).open(path).map_err(|e| at(path, e))
}

pub(super) fn sync_dir(d: &Path) -> io::Result<()> {
    std::fs::File::open(d).and_then(|f| f.sync_all()).map_err(|e| at(d, e))
}

/// Каталог версии, на которую указывает `current`; ссылки нет, она не на каталог рядом или его
/// нет — `None`. Блокирующее.
pub(in crate::module) fn current_dir(home: &Path) -> Option<PathBuf> {
    let to = std::fs::read_link(home.join("current")).ok()?;
    let dir = (to.file_name() == Some(to.as_os_str())).then(|| home.join(&to))?;
    std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()).then_some(dir)
}

/// От версии остаётся один `manifest.json` (П9). `bin` — первым: оборвётся питание — модуль без
/// части файлов на старте ядра не сойдёт за целый (`load`). Блокирующее.
pub(in crate::module) fn strip(dir: &Path) -> io::Result<()> {
    let mf = dir.join("manifest.json");
    if let Some(m) = std::fs::read(&mf).ok().and_then(|b| Manifest::parse(&b).ok()) {
        let bin = dir.join(m.bin);
        match std::fs::remove_file(&bin) {
            Err(e) if e.kind() != ErrorKind::NotFound => return Err(at(&bin, e)),
            _ => {}
        }
    }
    for e in std::fs::read_dir(dir).map_err(|e| at(dir, e))? {
        let p = e?.path();
        if p != mf {
            try_remove(&p).map_err(|e| at(&p, e))?;
        }
    }
    Ok(())
}

/// От версии остался один `manifest.json`: `strip` прошёл, а новая не встала. Блокирующее.
pub(super) fn stripped(dir: &Path) -> bool {
    std::fs::read_dir(dir).is_ok_and(|mut d| d.all(|e| e.is_ok_and(|e| e.file_name() == "manifest.json")))
}

/// Проверенный каталог `new` — на место `<версия>`, затем `current` на неё и прочь прежняя версия (B6,
/// П9). Процесса модуля в это время нет. Отказ до замены ссылки оставляет её прежней, а каталога
/// новой версии не оставляет: на него наткнулась бы следующая установка. Та же версия: прежний
/// каталог отложен и при отказе возвращается; с `rename` новая уже установлена, отказ `fsync` — не
/// отказ. Блокирующее.
pub(in crate::module) fn place(modules: &Path, name: &ModuleName, version: &str, new: &Path) -> io::Result<()> {
    let home = modules.join(name.as_str());
    let dir = home.join(version);
    let old = current_dir(&home);
    // Ссылка уже та: замены нет, и отказать ей нечем.
    if old.as_ref() == Some(&dir) {
        let aside = home.join(OLD);
        std::fs::rename(&dir, &aside).map_err(|e| at(&aside, e))?;
        if let Err(e) = std::fs::rename(new, &dir) {
            if let Err(e) = std::fs::rename(&aside, &dir) {
                log::error(format_args!("прежний каталог не вернулся: {}", at(&dir, e)));
            }
            return Err(at(&dir, e));
        }
        if let Err(e) = sync_dir(&home) {
            log::warn(format_args!("fsync: {e}"));
        }
        remove(&aside);
        return Ok(());
    }
    // Остаток неудачной операции. Файл или ссылка здесь — не наши: `rename` откажет.
    if std::fs::symlink_metadata(&dir).is_ok_and(|m| m.is_dir()) {
        remove(&dir);
    }
    std::fs::rename(new, &dir).map_err(|e| at(&dir, e))?;
    let r = sync_dir(&home).and_then(|()| swap_current(modules, name, version));
    if r.is_err() {
        remove(&dir);
    } else if let Some(old) = old {
        remove(&old);
    }
    r
}

/// `current` → `version` через `.current` и `rename`: ссылка есть всегда, прежняя или новая. Отказ
/// `fsync` — не отказ: ссылка уже новая. Блокирующее.
pub fn swap_current(modules: &Path, name: &ModuleName, version: &str) -> io::Result<()> {
    let home = modules.join(name.as_str());
    let tmp = home.join(".current");
    match std::fs::remove_file(&tmp) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Err(at(&tmp, e)),
        _ => {}
    }
    symlink(version, &tmp).map_err(|e| at(&tmp, e))?;
    let to = home.join("current");
    std::fs::rename(&tmp, &to).map_err(|e| at(&to, e))?;
    if let Err(e) = sync_dir(&home) {
        log::warn(format_args!("fsync: {e}"));
    }
    Ok(())
}

/// Остатки незаконченной установки: всё в `<имя>/`, что начинается с точки, кроме недокачанного
/// (`.part`): его продолжит следующая попытка, а чужой и устаревший снимет сам загрузчик. `<имя>` —
/// ссылка: за ней файлы не наши. Блокирующее.
pub(in crate::module) fn discard(home: &Path) {
    leftovers(home).filter(|p| !is_part(p)).for_each(|p| remove(&p));
}

/// Всё в `<имя>/`, что начинается с точки. Блокирующее.
pub(super) fn leftovers(home: &Path) -> impl Iterator<Item = PathBuf> {
    let ours = std::fs::symlink_metadata(home).is_ok_and(|m| m.is_dir());
    let all = ours.then(|| entries(home)).into_iter().flatten();
    all.filter(|p| p.file_name().is_some_and(|n| n.as_encoded_bytes().starts_with(b".")))
}

pub(super) fn is_part(p: &Path) -> bool {
    p.file_name().is_some_and(|n| n.as_encoded_bytes().ends_with(b".part"))
}

pub(crate) fn at(p: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", p.display()))
}

/// Раскладка `<имя>/` наша (B2) или его ещё нет — первый шаг и установки, и удаления. `<имя>` —
/// ссылка: увела бы ядро наружу, а `find` такой модуль не видит. Настоящий каталог на месте ссылки
/// `current`: что в нём, неизвестно, и удалению он не подлежит. Блокирующее.
pub(in crate::module) fn check_layout(home: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(home) {
        Ok(m) if !m.is_dir() => return Err(io::Error::other(format!("{} — не каталог", home.display()))),
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        Err(e) => return Err(at(home, e)),
        Ok(_) => {}
    }
    let p = home.join("current");
    match std::fs::symlink_metadata(&p) {
        Ok(m) if m.is_dir() => Err(io::Error::other(format!("{} — каталог, а не ссылка: ядро его не удаляет", p.display()))),
        Err(e) if e.kind() != ErrorKind::NotFound => Err(at(&p, e)),
        _ => Ok(()),
    }
}
