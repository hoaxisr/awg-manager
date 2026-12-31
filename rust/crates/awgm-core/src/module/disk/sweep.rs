//! Уборка остатков на носителе и файлов хуков модуля.

use super::*;

/// Уборка каталога модулей (B16): остаются каталоги с годным именем модуля; в них без ссылки
/// `current` не остаётся ничего, со ссылкой — только она и её цель. Звать только под замком
/// spool, до запуска модулей, и если `find` не вернул `Err`. Блокирующее.
/// Ссылки не разыменовываются: ни внутри, ни сам `modules` (ссылка вместо каталога — `W` и
/// выход), ссылка удаляется как ссылка. Отказ удаления одного пути — строка `E`, остальное
/// убирается дальше.
pub fn sweep(modules: &Path) {
    match std::fs::symlink_metadata(modules) {
        Ok(m) if m.is_dir() => {}
        Ok(_) => return log::warn(format_args!("уборка {}: не каталог (ссылка или файл), не тронут", modules.display())),
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        Err(e) => return log::error(format_args!("уборка {}: {e}", modules.display())),
    }
    let dir = match std::fs::read_dir(modules) {
        Ok(d) => d,
        Err(e) => return log::error(format_args!("уборка {}: {e}", modules.display())),
    };
    for e in dir {
        let e = match e {
            Ok(e) => e,
            Err(e) => return log::error(format_args!("уборка {}: {e}", modules.display())),
        };
        let path = e.path();
        // `file_type` записи каталога не разыменовывает ссылку.
        let is_dir = match e.file_type() {
            Ok(t) => t.is_dir(),
            Err(err) => {
                log::error(format_args!("уборка {}: {err}", path.display()));
                continue;
            }
        };
        if is_dir && e.file_name().to_str().is_some_and(|s| s.parse::<ModuleName>().is_ok()) {
            sweep_module(&path);
        } else {
            remove(&path);
        }
    }
}

/// Один `<имя>/`. «Без ссылки» — только `ENOENT` от `lstat`: иной отказ не повод удалять
/// установленное. `current` не ссылка или указывает не на каталог рядом — модуль негоден (B14),
/// что в нём цело, неизвестно: каталог не трогается. Цель — настоящий каталог или её нет (`ENOENT`,
/// B14): ссылка или файл с её именем (`1.0 → 1.0-real`, `current → current`) — каталог не трогается.
/// Остатки установки убираются у любого, и недокачанное тоже (B16): наше временное с цельностью
/// модуля не связано.
fn sweep_module(home: &Path) {
    leftovers(home).for_each(|p| remove(&p));
    let current = home.join("current");
    match std::fs::symlink_metadata(&current) {
        Err(e) if e.kind() == ErrorKind::NotFound => return remove(home),
        Err(e) => return log::error(format_args!("уборка {}: {e}", current.display())),
        Ok(m) if !m.is_symlink() => return,
        Ok(_) => {}
    }
    let to = match std::fs::read_link(&current) {
        Ok(to) => to,
        Err(e) => return log::error(format_args!("уборка {}: {e}", current.display())),
    };
    // Тот же один компонент, что требует `load`: иначе цель может лежать глубже или снаружи.
    if to.file_name() != Some(to.as_os_str()) {
        return;
    }
    let target = home.join(&to);
    match std::fs::symlink_metadata(&target) {
        Ok(m) if !m.is_dir() => return,
        Err(e) if e.kind() != ErrorKind::NotFound => return log::error(format_args!("уборка {}: {e}", target.display())),
        _ => {}
    }
    let dir = match std::fs::read_dir(home) {
        Ok(d) => d,
        Err(e) => return log::error(format_args!("уборка {}: {e}", home.display())),
    };
    for e in dir {
        let e = match e {
            Ok(e) => e,
            Err(e) => return log::error(format_args!("уборка {}: {e}", home.display())),
        };
        let name = e.file_name();
        if name != "current" && name.as_os_str() != to.as_os_str() {
            remove(&e.path());
        }
    }
}

/// Путь удаляется как есть: каталог — с содержимым, всё прочее, и ссылка, — одним unlink.
pub(in crate::module) fn remove(path: &Path) {
    if let Err(e) = try_remove(path) {
        log::error(format_args!("уборка {}: {e}", path.display()));
    }
}

/// `remove` с отказом вместо строки журнала; пути нет — успех, в том числе когда его стёрли рядом:
/// `.staging` после отмены убирает задача установщика, и новая загрузка её не ждёт.
pub fn try_remove(path: &Path) -> io::Result<()> {
    let gone = std::fs::symlink_metadata(path)
        .and_then(|m| if m.is_dir() { std::fs::remove_dir_all(path) } else { std::fs::remove_file(path) });
    match gone {
        Err(e) if e.kind() == ErrorKind::NotFound => Ok(()),
        res => res,
    }
}

/// Каталог модулей целиком (`cleanup`). `remove_dir_all` встал бы на первом отказе, поэтому записи
/// каталога удаляются по одной, сам он — если отказов нет. Ссылка на его месте снимается сама, без
/// того, что за ней. Возврат — отказы, каждый с путём. Блокирующее.
pub fn remove_modules(modules: &Path) -> Vec<io::Error> {
    let mut failed = Vec::new();
    if std::fs::symlink_metadata(modules).is_ok_and(|m| m.is_dir()) {
        match std::fs::read_dir(modules) {
            Err(e) => failed.push(at(modules, e)),
            Ok(dir) => failed.extend(dir.filter_map(|e| match e {
                Ok(e) => try_remove(&e.path()).map_err(|err| at(&e.path(), err)).err(),
                Err(e) => Some(at(modules, e)),
            })),
        }
    }
    if failed.is_empty() {
        failed.extend(try_remove(modules).map_err(|e| at(modules, e)).err());
    }
    failed
}

/// Модуль больше не установлен (B3). Ссылки уже нет — успех. Каталог на её месте не удаляется:
/// `unlink` на нём отказывает. Отказ `fsync` — не отказ: ссылки нет, а вернётся она после потери
/// питания — модуль повреждён, и удаление повторяется. Блокирующее.
pub(in crate::module) fn remove_current(home: &Path) -> io::Result<()> {
    let p = home.join("current");
    match std::fs::remove_file(&p) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(()),
        r => r.map_err(|e| at(&p, e))?,
    }
    if let Err(e) = std::fs::File::open(home).and_then(|d| d.sync_all()) {
        log::warn(format_args!("{}: fsync: {e}", home.display()));
    }
    Ok(())
}

/// Файл настроек модуля; его нет — успех. Блокирующее.
pub(in crate::module) fn remove_data(p: &Path) -> io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(at(p, e)),
        _ => Ok(()),
    }
}

/// Файлы хуков NDM, оставленные модулем (MODULES.md §8), без имени — любым:
/// `<ndm>/*.d/NN-awgm-<модуль>-*`, `NN` — две цифры. Возврат — удалённые. Отказ по одному пути
/// остальные не держит; возвращается первый. Блокирующее.
pub fn remove_hook_files(ndm: &Path, module: Option<&ModuleName>) -> io::Result<Vec<PathBuf>> {
    let list = |p: &Path| -> io::Result<Vec<std::fs::DirEntry>> {
        match std::fs::read_dir(p) {
            // `NotADirectory` — файл с именем `*.d`.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(Vec::new()),
            r => r.and_then(|d| d.collect()).map_err(|e| at(p, e)),
        }
    };
    let ours = |name: &[u8]| {
        let (nn, tail) = name.split_at_checked(2)?;
        let tail = tail.strip_prefix(b"-awgm-")?;
        // В имени модуля `-` — только второй байт стороннего (`x-…`): имя кончается на следующем.
        let from = if tail.starts_with(b"x-") { 2 } else { 0 };
        let end = from + tail[from..].iter().position(|b| *b == b'-')?;
        let owner: ModuleName = std::str::from_utf8(&tail[..end]).ok()?.parse().ok()?;
        (nn.iter().all(u8::is_ascii_digit) && module.is_none_or(|m| *m == owner)).then_some(())
    };
    let (mut gone, mut first) = (Vec::new(), None);
    for dir in list(ndm)?.iter().filter(|e| e.file_name().as_encoded_bytes().ends_with(b".d")) {
        let files = list(&dir.path()).unwrap_or_else(|e| {
            first.get_or_insert(e);
            Vec::new()
        });
        for f in files.iter().filter(|f| ours(f.file_name().as_encoded_bytes()).is_some() && !f.file_type().is_ok_and(|t| t.is_dir())) {
            let p = f.path();
            match std::fs::remove_file(&p) {
                Ok(()) => gone.push(p),
                Err(e) if e.kind() == ErrorKind::NotFound => {}
                Err(e) => drop(first.get_or_insert(at(&p, e))),
            }
        }
    }
    first.map_or(Ok(gone), Err)
}
