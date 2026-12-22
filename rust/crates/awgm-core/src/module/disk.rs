//! Установленные модули на диске (B2, B3): `<каталог>/<имя>/<версия>/` и ссылка `current` на
//! версию. Модуль установлен, когда ссылка есть; годны ли его файлы — отдельный вопрос (B14).

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use awgm_proto::catalog::Catalog;
use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;

use super::{Broken, Found, Installed, Source};
use crate::log;

/// Каталог модулей на роутере.
pub const MODULES_DIR: &str = "/opt/lib/awg-manager/modules";

/// Каталог выпуска: какие модули в нём есть и откуда их качать.
pub const CATALOG_FILE: &str = "/opt/lib/awg-manager/catalog.json";

/// Архитектура сборки ядра — ключ архива в каталоге выпуска.
#[cfg(all(target_arch = "mips", target_endian = "little"))]
pub const ARCH: &str = "mipsel";
#[cfg(all(target_arch = "mips", target_endian = "big"))]
pub const ARCH: &str = "mips";
#[cfg(target_arch = "aarch64")]
pub const ARCH: &str = "aarch64";
#[cfg(target_arch = "x86_64")]
pub const ARCH: &str = "x86_64";
#[cfg(not(any(target_arch = "mips", target_arch = "aarch64", target_arch = "x86_64")))]
compile_error!("архитектура без архивов в каталоге выпуска");

/// Каталог выпуска без модулей.
pub fn empty_catalog() -> Catalog {
    Catalog { version: crate::VERSION.to_owned(), modules: Vec::new() }
}

/// Файла нет — пустой каталог молча. Файл не читается, битый или другой версии, а в выпускной
/// сборке и со ссылкой `file:///` — строка `E` и пустой каталог (П10): ядро и установленные
/// модули работают без него. Блокирующее.
pub fn load_catalog(path: &Path) -> Catalog {
    let bytes = match std::fs::read(path) {
        Ok(b) => b,
        Err(e) if e.kind() == ErrorKind::NotFound => return empty_catalog(),
        Err(e) => {
            log::error(format_args!("каталог выпуска {}: {e}", path.display()));
            return empty_catalog();
        }
    };
    let bad = |why: String| {
        log::error(format_args!("каталог выпуска {}: {why}", path.display()));
        empty_catalog()
    };
    let c = match Catalog::parse(&bytes) {
        Ok(c) => c,
        Err(e) => return bad(e),
    };
    if c.version != crate::VERSION {
        return bad(format!("версия {:?}, ядро {}", c.version, crate::VERSION));
    }
    // Ссылку в текст не берём: в `https://` бывает строка запроса, а у `file:///` — имя модуля.
    if !cfg!(feature = "dev")
        && let Some(e) = c.modules.iter().find(|e| e.archives.values().any(|a| a.url.starts_with("file:///")))
    {
        return bad(format!("модуль {}: ссылка file:/// только в dev-сборке", e.name));
    }
    c
}

/// Уборка каталога модулей (B16): остаются каталоги с годным именем модуля; в них без ссылки
/// `current` не остаётся ничего, со ссылкой — только она и её цель. Звать только под замком
/// spool (после `facade::start`), до запуска модулей, и если `find` не вернул `Err`. Блокирующее.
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
fn sweep_module(home: &Path) {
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
pub(super) fn remove(path: &Path) {
    let r = match std::fs::symlink_metadata(path) {
        Err(e) if e.kind() == ErrorKind::NotFound => return,
        Err(e) => Err(e),
        Ok(m) if m.is_dir() => std::fs::remove_dir_all(path),
        Ok(_) => std::fs::remove_file(path),
    };
    if let Err(e) = r {
        log::error(format_args!("уборка {}: {e}", path.display()));
    }
}

fn at(p: &Path, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {e}", p.display()))
}

/// Настоящий каталог на месте ссылки `current` — не наша раскладка (B2): что в нём, неизвестно, и
/// удалению он не подлежит. Блокирующее.
pub(super) fn check_current(home: &Path) -> io::Result<()> {
    let p = home.join("current");
    match std::fs::symlink_metadata(&p) {
        Ok(m) if m.is_dir() => Err(io::Error::other(format!("{} — каталог, а не ссылка: ядро его не удаляет", p.display()))),
        Err(e) if e.kind() != ErrorKind::NotFound => Err(at(&p, e)),
        _ => Ok(()),
    }
}

/// Модуль больше не установлен (B3). Ссылки уже нет — успех. Каталог на её месте не удаляется:
/// `unlink` на нём отказывает. Отказ `fsync` — не отказ: ссылки нет, а вернётся она после потери
/// питания — модуль повреждён, и удаление повторяется. Блокирующее.
pub(super) fn remove_current(home: &Path) -> io::Result<()> {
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
pub(super) fn remove_data(p: &Path) -> io::Result<()> {
    match std::fs::remove_file(p) {
        Err(e) if e.kind() != ErrorKind::NotFound => Err(at(p, e)),
        _ => Ok(()),
    }
}

/// Файлы хуков NDM, оставленные модулем (MODULES.md §8): `<ndm>/*.d/NN-awgm-<модуль>-*`, `NN` —
/// две цифры. Возврат — удалённые. Отказ по одному пути остальные не держит; возвращается
/// первый. Блокирующее.
pub fn remove_hook_files(ndm: &Path, module: &ModuleName) -> io::Result<Vec<PathBuf>> {
    let list = |p: &Path| -> io::Result<Vec<std::fs::DirEntry>> {
        match std::fs::read_dir(p) {
            // `NotADirectory` — файл с именем `*.d`.
            Err(e) if matches!(e.kind(), ErrorKind::NotFound | ErrorKind::NotADirectory) => Ok(Vec::new()),
            r => r.and_then(|d| d.collect()).map_err(|e| at(p, e)),
        }
    };
    let tail = format!("-awgm-{module}-");
    let ours = |name: &[u8]| name.len() >= 2 && name[..2].iter().all(u8::is_ascii_digit) && name[2..].starts_with(tail.as_bytes());
    let (mut gone, mut first) = (Vec::new(), None);
    for dir in list(ndm)?.iter().filter(|e| e.file_name().as_encoded_bytes().ends_with(b".d")) {
        let files = list(&dir.path()).unwrap_or_else(|e| {
            first.get_or_insert(e);
            Vec::new()
        });
        for f in files.iter().filter(|f| ours(f.file_name().as_encoded_bytes()) && !f.file_type().is_ok_and(|t| t.is_dir())) {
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

/// Только чтение: каталоги с годным именем модуля и ссылкой `current`. Блокирующее. Каталога нет
/// — пусто; иной отказ чтения каталога — `Err`: «не прочиталось» не равно «модулей нет».
pub fn find(modules: &Path) -> io::Result<Vec<Found>> {
    let dir = match std::fs::read_dir(modules) {
        Err(e) if e.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        r => r?,
    };
    let mut out = Vec::new();
    for e in dir {
        let e = e?;
        let Some(name) = e.file_name().to_str().and_then(|s| s.parse::<ModuleName>().ok()) else { continue };
        if !e.file_type()?.is_dir() {
            continue;
        }
        let home = e.path();
        let link = std::fs::read_link(home.join("current"));
        if link.as_ref().is_err_and(|e| e.kind() == ErrorKind::NotFound) {
            continue;
        }
        out.push(match load(&home, &name, link) {
            Ok(m) => Found::Ok(Installed { manifest: Arc::new(m), dir: home.join("current"), source: Source::Disk }),
            Err(e) => Found::Broken(Broken { name, reason: format!("файлы модуля повреждены: {e}") }),
        });
    }
    Ok(out)
}

/// Манифест версии, на которую указывает `current`. Хэши не пересчитываются (B4).
fn load(home: &Path, name: &ModuleName, link: io::Result<PathBuf>) -> Result<Manifest, String> {
    let at = |p: &Path, e: io::Error| format!("{}: {e}", p.display());
    let to = link.map_err(|e| at(&home.join("current"), e))?;
    // Один компонент — каталог рядом: `file_name` у `..`, `a/b` и `/x` с путём не совпадёт.
    if to.file_name() != Some(to.as_os_str()) {
        return Err(format!("current указывает на {}", to.display()));
    }
    let dir = home.join(to);
    if !std::fs::symlink_metadata(&dir).map_err(|e| at(&dir, e))?.is_dir() {
        return Err(format!("{} — не каталог", dir.display()));
    }
    let mf = dir.join("manifest.json");
    let m = Manifest::parse(&std::fs::read(&mf).map_err(|e| at(&mf, e))?).map_err(|e| format!("{}: {e}", mf.display()))?;
    if m.name != *name {
        return Err(format!("{}: имя {}", mf.display(), m.name));
    }
    // У прежней версии файлов может и не быть: перед обновлением от неё остаётся один манифест
    // (П9). Она не запускается, но в списке обязана остаться `outdated`, иначе её не обновят.
    if m.version == crate::VERSION {
        let bin = dir.join(&m.bin);
        if !std::fs::symlink_metadata(&bin).map_err(|e| at(&bin, e))?.is_file() {
            return Err(format!("{} — не файл", bin.display()));
        }
    }
    Ok(m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use std::collections::BTreeMap;
    use std::os::unix::fs::symlink;

    /// `<d>/<имя>/<версия>/` с манифестом и, если `bin`, файлом `bin`.
    fn put(d: &Path, home: &str, name: &str, version: &str, bin: bool) {
        let v = d.join(home).join(version);
        std::fs::create_dir_all(&v).unwrap();
        let mut m = crate::grant::manifest(&[]);
        m.name = name.parse().unwrap();
        m.version = version.into();
        std::fs::write(v.join("manifest.json"), serde_json::to_vec(&m).unwrap()).unwrap();
        if bin {
            std::fs::write(v.join(&m.bin), "x").unwrap();
        }
    }

    fn link(d: &Path, name: &str, to: &str) {
        std::fs::create_dir_all(d.join(name)).unwrap();
        symlink(to, d.join(name).join("current")).unwrap();
    }

    /// Имя → каталог исправного или причина повреждённого.
    fn found(d: &Path) -> BTreeMap<String, Result<PathBuf, String>> {
        let list = find(d).unwrap().into_iter().map(|f| match f {
            Found::Ok(i) => {
                assert_eq!(i.source, Source::Disk);
                (i.manifest.name.to_string(), Ok(i.dir))
            }
            Found::Broken(b) => (b.name.to_string(), Err(b.reason)),
        });
        list.collect()
    }

    fn tree(d: &Path) -> Vec<PathBuf> {
        let mut out = Vec::new();
        for e in std::fs::read_dir(d).unwrap().map(|e| e.unwrap()) {
            if e.file_type().unwrap().is_dir() {
                out.extend(tree(&e.path()));
            }
            out.push(e.path());
        }
        out.sort();
        out
    }

    // Мутации: `find` удаляет ненайденное; каталог без `current` — `Broken`; файл с именем модуля
    // — `Broken` (`ENOTDIR`) → красный.
    #[test]
    fn find_by_current_link() {
        let t = TmpDir::new("find");
        assert!(find(&t.join("none")).unwrap().is_empty());
        put(&t, "aa", "aa", crate::VERSION, true);
        link(&t, "aa", crate::VERSION);
        put(&t, "bb", "bb", "1.0", true);
        std::fs::write(t.join("junk"), "").unwrap();
        link(&t, "Bad-Name", "1.0");
        let before = tree(&t);
        assert_eq!(found(&t), BTreeMap::from([("aa".to_owned(), Ok(t.join("aa/current")))]));
        assert_eq!(tree(&t), before);
    }

    // B14. Мутации: `metadata` вместо `symlink_metadata` у цели `current` → `ee` найден; проверять
    // `bin` у любой версии → `old` повреждён; не проверять вовсе → `cut` исправен; без сверки
    // одного компонента или имени → `cc`, `dd`, `hh` исправны — красный.
    #[test]
    fn find_broken_forms_b14() {
        let t = TmpDir::new("find");
        put(&t, "ok", "ok", crate::VERSION, true);
        link(&t, "ok", crate::VERSION);
        link(&t, "bb", "2.0");
        put(&t, "Bad", "cc", "1.0", true);
        link(&t, "cc", "../Bad/1.0");
        put(&t, "dd/a", "dd", "1.0", true);
        link(&t, "dd", "a/1.0");
        put(&t, "ee", "ee", "1.0", true);
        symlink("1.0", t.join("ee/link")).unwrap();
        link(&t, "ee", "link");
        std::fs::create_dir_all(t.join("gg/1.0")).unwrap();
        std::fs::write(t.join("gg/1.0/manifest.json"), "{").unwrap();
        link(&t, "gg", "1.0");
        put(&t, "hh", "cc", "1.0", true);
        link(&t, "hh", "1.0");
        put(&t, "cut", "cut", crate::VERSION, false);
        link(&t, "cut", crate::VERSION);
        put(&t, "old", "old", "0.9", false);
        link(&t, "old", "0.9");
        // Не ссылка: установлен, но негоден — не мусор.
        std::fs::create_dir_all(t.join("real/current")).unwrap();
        let mut got = found(&t);
        assert_eq!(got.remove("ok"), Some(Ok(t.join("ok/current"))));
        assert_eq!(got.remove("old"), Some(Ok(t.join("old/current"))));
        assert_eq!(got.keys().collect::<Vec<_>>(), ["bb", "cc", "cut", "dd", "ee", "gg", "hh", "real"]);
        for (n, r) in got {
            let why = r.expect_err(&n);
            assert!(why.starts_with("файлы модуля повреждены: "), "{n}: {why}");
        }
    }

    // Каталог не прочитался — не «модулей нет». Мутация: любой отказ — пусто → красный.
    #[test]
    fn find_unreadable_dir_is_error() {
        let t = TmpDir::new("find");
        std::fs::write(t.join("modules"), "").unwrap();
        assert_eq!(find(&t.join("modules")).unwrap_err().kind(), ErrorKind::NotADirectory);
    }
    // B16. Мутация на каждый вид мусора (в `remove` пропуск пути по имени): `.new`, `.archive`,
    // `0.9`, `origin.json`, `.staging`, `junk`, `Bad-Name`; `bb` — без удаления каталога без
    // `current` → красный.
    #[test]
    fn sweep_removes_garbage_b16() {
        let t = TmpDir::new("sweep");
        put(&t, "aa", "aa", "1.0", false);
        link(&t, "aa", "1.0");
        for dir in ["aa/.new", "aa/0.9", ".staging", "bb/1.0", "Bad-Name"] {
            std::fs::create_dir_all(t.join(dir)).unwrap();
            std::fs::write(t.join(dir).join("x"), "x").unwrap();
        }
        for f in ["aa/.archive", "aa/origin.json", "junk"] {
            std::fs::write(t.join(f), "x").unwrap();
        }
        sweep(&t);
        let want = ["aa", "aa/1.0", "aa/1.0/manifest.json", "aa/current"];
        let got: Vec<_> = tree(&t).iter().map(|p| p.strip_prefix(&*t).unwrap().to_str().unwrap().to_owned()).collect();
        assert_eq!(got, want);
        assert_eq!(std::fs::read_link(t.join("aa/current")).unwrap(), Path::new("1.0"));
    }

    // B14, не B16: ссылка есть — модуль установлен, пусть и цель пропала. Мутация: `stat` вместо
    // `lstat` у `current` → каталог снесён целиком, красный.
    #[test]
    fn sweep_keeps_dangling_link() {
        let t = TmpDir::new("sweep");
        link(&t, "aa", "2.0");
        std::fs::create_dir_all(t.join("aa/0.9")).unwrap();
        sweep(&t);
        assert_eq!(tree(&t), [t.join("aa"), t.join("aa/current")]);
        assert_eq!(std::fs::read_link(t.join("aa/current")).unwrap(), Path::new("2.0"));
    }

    // Цель — имя целиком: `1`, `1.0.1`, `10` рядом с `1.0` — мусор. Мутация: сравнение по
    // префиксу имени → остаются `1.0.1` и `1.0.old`, красный.
    #[test]
    fn sweep_keeps_exactly_the_target() {
        let t = TmpDir::new("sweep");
        link(&t, "aa", "1.0");
        for v in ["1", "1.0", "1.0.1", "10", "1.0.old"] {
            std::fs::create_dir_all(t.join("aa").join(v)).unwrap();
        }
        sweep(&t);
        assert_eq!(tree(&t), [t.join("aa"), t.join("aa/1.0"), t.join("aa/current")]);
    }

    // Наружу уборка не заходит: ссылка удаляется как ссылка. Мутация: `remove` идёт по
    // `canonicalize` → содержимое `out` стёрто, красный.
    #[test]
    fn sweep_does_not_follow_links() {
        let t = TmpDir::new("sweep");
        std::fs::create_dir_all(t.join("out/sub")).unwrap();
        std::fs::write(t.join("out/sub/keep"), "k").unwrap();
        std::fs::create_dir_all(t.join("modules")).unwrap();
        let m = t.join("modules");
        symlink("../out", m.join("ev")).unwrap();
        symlink("../out", m.join("Bad-Name")).unwrap();
        put(&m, "aa", "aa", "1.0", false);
        link(&m, "aa", "1.0");
        symlink("../../out", m.join("aa/dir")).unwrap();
        symlink("../../out/sub/keep", m.join("aa/file")).unwrap();
        sweep(&m);
        assert_eq!(std::fs::read(t.join("out/sub/keep")).unwrap(), b"k");
        let got: Vec<_> = tree(&m).iter().map(|p| p.strip_prefix(&m).unwrap().to_str().unwrap().to_owned()).collect();
        assert_eq!(got, ["aa", "aa/1.0", "aa/1.0/manifest.json", "aa/current"]);
    }

    // `current` не ссылка или цель не каталог рядом — что цело, неизвестно: каталог не трогается.
    // Мутации: без проверки «не ссылка» → у `cc` стёрт `junk`; без проверки одного компонента →
    // стёрты `junk` у `aa` и `bb`, красный.
    #[test]
    fn sweep_leaves_unfit_current_alone() {
        let t = TmpDir::new("sweep");
        std::fs::create_dir_all(t.join("zz/1.0")).unwrap();
        link(&t, "zz", "1.0");
        link(&t, "aa", "../zz/1.0");
        link(&t, "bb", "/nowhere/1.0");
        link(&t, "dd", "./1.0");
        std::fs::create_dir_all(t.join("cc/current")).unwrap();
        for d in ["aa", "bb", "cc", "dd"] {
            std::fs::write(t.join(d).join("junk"), "x").unwrap();
        }
        let before = tree(&t);
        crate::log::take_lines();
        sweep(&t);
        assert_eq!(tree(&t), before);
        // Негодность этих модулей уже в журнале от `find` (B14): уборка молчит.
        assert_eq!(crate::log::take_lines(), Vec::<String>::new());
    }

    // Не `ENOENT` от `lstat` — не «без ссылки»: каталог цел, отказ в журнале. Мутация:
    // любая ошибка `lstat` — снос каталога → красный. Под root прав не отнять: тест пуст.
    #[test]
    fn sweep_lstat_failure_keeps_dir() {
        use std::os::unix::fs::PermissionsExt;
        let t = TmpDir::new("sweep");
        link(&t, "aa", "1.0");
        std::fs::write(t.join("aa/junk"), "x").unwrap();
        std::fs::set_permissions(t.join("aa"), std::fs::Permissions::from_mode(0o600)).unwrap();
        let denied = std::fs::symlink_metadata(t.join("aa/current")).is_err_and(|e| e.kind() == ErrorKind::PermissionDenied);
        crate::log::take_lines();
        if denied {
            sweep(&t);
        }
        std::fs::set_permissions(t.join("aa"), std::fs::Permissions::from_mode(0o755)).unwrap();
        if denied {
            assert_eq!(tree(&t), [t.join("aa"), t.join("aa/current"), t.join("aa/junk")]);
            let lines = crate::log::take_lines();
            assert!(lines.iter().any(|l| l.starts_with("E уборка ") && l.contains("aa/current")), "{lines:?}");
        }
    }

    // Отказ удаления одного пути пишется в журнал и не прерывает остальное. Мутация: `return`
    // после первого отказа → строк `E` одна вместо трёх, красный (при любом порядке readdir).
    // Под root прав не отнять: тест выходит до `sweep`.
    #[test]
    fn sweep_removal_failure_logged_and_continues() {
        use std::os::unix::fs::PermissionsExt;
        let t = TmpDir::new("sweep");
        link(&t, "aa", "1.0");
        std::fs::create_dir_all(t.join("aa/1.0")).unwrap();
        let ro: Vec<_> = (0..3).map(|i| t.join(format!("aa/ro{i}"))).collect();
        for d in &ro {
            std::fs::create_dir_all(d).unwrap();
            std::fs::write(d.join("x"), "x").unwrap();
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o500)).unwrap();
        }
        if std::fs::File::create(ro[0].join("y")).is_ok() {
            for d in &ro {
                std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
            }
            return;
        }
        for i in 0..2 {
            std::fs::write(t.join(format!("aa/j{i}")), "x").unwrap();
        }
        crate::log::take_lines();
        sweep(&t);
        let lines = crate::log::take_lines();
        for d in &ro {
            std::fs::set_permissions(d, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        assert_eq!(tree(&t).iter().filter(|p| p.file_name().is_some_and(|n| n.to_str().unwrap().starts_with('j'))).count(), 0);
        let e: Vec<_> = lines.iter().filter(|l| l.starts_with("E уборка ")).collect();
        assert_eq!(e.len(), 3, "{lines:?}");
        for d in &ro {
            assert!(e.iter().any(|l| l.contains(&d.display().to_string())), "{lines:?}");
        }
    }

    // Корень уборки — ссылка на чужой каталог: не разыменовывается, `W`, чужое цело. Мутация:
    // проверка корня снята → чужие файлы и каталоги стёрты, красный.
    #[test]
    fn sweep_root_link_untouched() {
        let t = TmpDir::new("sweep");
        std::fs::create_dir_all(t.join("out/Bad-Name")).unwrap();
        std::fs::write(t.join("out/junk"), "x").unwrap();
        symlink("out", t.join("modules")).unwrap();
        crate::log::take_lines();
        sweep(&t.join("modules"));
        assert_eq!(tree(&t.join("out")), [t.join("out/Bad-Name"), t.join("out/junk")]);
        let lines = crate::log::take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("W уборка "), "{lines:?}");
    }

    // Цель `current` — ссылка или она сама: стирать нечем, не разыменовывая, — каталог цел.
    // Мутация: `lstat` цели снят → стёрт `1.0-real` у `aa`, все версии у `bb`, красный.
    #[test]
    fn sweep_target_is_link_leaves_dir_alone() {
        let t = TmpDir::new("sweep");
        link(&t, "aa", "1.0");
        std::fs::create_dir_all(t.join("aa/1.0-real")).unwrap();
        symlink("1.0-real", t.join("aa/1.0")).unwrap();
        link(&t, "bb", "current");
        std::fs::create_dir_all(t.join("bb/1.0")).unwrap();
        let before = tree(&t);
        crate::log::take_lines();
        sweep(&t);
        assert_eq!(tree(&t), before);
        assert_eq!(crate::log::take_lines(), Vec::<String>::new());
    }

    // Иной отказ `lstat` цели (имя длиннее NAME_MAX) — `E` и каталог цел. Мутация: любой отказ
    // как `ENOENT` → `junk` стёрт, красный.
    #[test]
    fn sweep_target_lstat_failure_keeps_dir() {
        let t = TmpDir::new("sweep");
        link(&t, "aa", &"x".repeat(300));
        std::fs::write(t.join("aa/junk"), "x").unwrap();
        let before = tree(&t);
        crate::log::take_lines();
        sweep(&t);
        assert_eq!(tree(&t), before);
        let lines = crate::log::take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("E уборка "), "{lines:?}");
    }

    // Каталога модулей нет — тихо. Мутация: `NotFound` как отказ → строка `E`, красный.
    #[test]
    fn sweep_missing_dir_is_silent() {
        let t = TmpDir::new("sweep");
        crate::log::take_lines();
        sweep(&t.join("none"));
        assert_eq!(crate::log::take_lines(), Vec::<String>::new());
    }

    // Q3. Мутации: без сверки цифр → `5-` или `ab-`; без `-` после имени → `aab`; любой каталог, не
    // только `*.d` → `keep`; каталог с таким именем как файл → отказ — красный.
    #[test]
    fn remove_hook_files_exact_prefix() {
        let t = TmpDir::new("ndm");
        let aa: ModuleName = "aa".parse().unwrap();
        assert_eq!(remove_hook_files(&t.join("none"), &aa).unwrap(), Vec::<PathBuf>::new());
        for d in ["netfilter.d", "wan.d", "keep", "wan.d/50-awgm-aa-dir"] {
            std::fs::create_dir_all(t.join(d)).unwrap();
        }
        std::fs::write(t.join("file.d"), "").unwrap();
        let ours = ["netfilter.d/50-awgm-aa-x.sh", "wan.d/07-awgm-aa-y.sh"];
        let others = ["50-awgm-aab-x.sh", "50-awgm-core.sh", "5-awgm-aa-x.sh", "ab-awgm-aa-x.sh", "500-awgm-aa-x.sh", "50-awgm-aa.sh"];
        for f in ours.iter().map(|f| t.join(f)).chain(others.iter().map(|f| t.join("netfilter.d").join(f))).chain([t.join("keep/50-awgm-aa-x.sh")]) {
            std::fs::write(f, "x").unwrap();
        }
        let before = tree(&t);
        let mut gone = remove_hook_files(&t, &aa).unwrap();
        gone.sort();
        assert_eq!(gone, ours.map(|f| t.join(f)));
        let want: Vec<PathBuf> = before.into_iter().filter(|p| !gone.contains(p)).collect();
        assert_eq!(tree(&t), want);
    }

    // Отказ называет путь и остальное не держит. Мутация: выход на первом отказе → файл второго
    // каталога цел (порядок чтения каталогов случаен: закрыты два из трёх); отказ проглочен →
    // `Ok` — красный. Под root прав не отнять: тест пуст.
    #[test]
    fn remove_hook_files_failure_named_and_continues() {
        use std::os::unix::fs::PermissionsExt;
        let t = TmpDir::new("ndm");
        for d in ["a.d", "b.d", "c.d"] {
            std::fs::create_dir(t.join(d)).unwrap();
            std::fs::write(t.join(d).join("50-awgm-aa-x"), "").unwrap();
        }
        let mode = |m| ["a.d", "c.d"].iter().for_each(|d| std::fs::set_permissions(t.join(d), std::fs::Permissions::from_mode(m)).unwrap());
        mode(0o500);
        let root = std::fs::File::create(t.join("a.d/y")).is_ok();
        let r = remove_hook_files(&t, &"aa".parse().unwrap());
        mode(0o700);
        if !root {
            assert!(r.unwrap_err().to_string().contains(".d/50-awgm-aa-x"));
            assert!(!t.join("b.d/50-awgm-aa-x").exists() && t.join("a.d/50-awgm-aa-x").exists());
        }
    }

    fn catalog_json(version: &str, url: &str) -> String {
        let h = "0".repeat(64);
        serde_json::json!({"version": version, "modules": [{
            "name": "aa", "title": {"ru": "А", "en": "A"}, "description": {"ru": "", "en": ""}, "requires": [],
            "archives": {"mipsel": {"url": url, "size": 1, "unpackedSize": 1, "sha256": h}}
        }]})
        .to_string()
    }

    fn load(t: &TmpDir, body: &str) -> (usize, Vec<String>) {
        std::fs::write(t.join("catalog.json"), body).unwrap();
        crate::log::take_lines();
        let c = load_catalog(&t.join("catalog.json"));
        (c.modules.len(), crate::log::take_lines())
    }

    // П10. Мутации: отсутствие файла — `E`; битый — молча; версия не сверяется; годный не
    // отдаётся; чтение каталога вместо файла — молча → красный.
    #[test]
    fn catalog_missing_empty_broken_p10() {
        let t = TmpDir::new("cat");
        crate::log::take_lines();
        assert_eq!(load_catalog(&t.join("catalog.json")).modules.len(), 0);
        assert_eq!(crate::log::take_lines(), Vec::<String>::new());

        let (n, lines) = load(&t, &catalog_json(crate::VERSION, "https://h/a.tar.zst"));
        assert_eq!((n, lines), (1, vec![]));

        let (n, lines) = load(&t, "{");
        assert_eq!(n, 0);
        assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска ") && lines[0].contains("catalog.json"), "{lines:?}");

        let (n, lines) = load(&t, &catalog_json("0.0.1", "https://h/a.tar.zst"));
        assert_eq!(n, 0);
        assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска ") && lines[0].contains("0.0.1"), "{lines:?}");

        std::fs::remove_file(t.join("catalog.json")).unwrap();
        std::fs::create_dir(t.join("catalog.json")).unwrap();
        crate::log::take_lines();
        assert_eq!(load_catalog(&t.join("catalog.json")).modules.len(), 0);
        let lines = crate::log::take_lines();
        assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска "), "{lines:?}");
    }

    // П3: выпускное ядро отвергает каталог с `file:///` целиком, и ссылки в журнале нет.
    // Мутация: проверка снята → каталог принят, красный.
    #[cfg(not(feature = "dev"))]
    #[test]
    fn catalog_file_url_refused_in_release() {
        let t = TmpDir::new("cat");
        let (n, lines) = load(&t, &catalog_json(crate::VERSION, "file:///opt/secret/a.tar.zst"));
        assert_eq!(n, 0);
        assert!(lines.len() == 1 && lines[0].starts_with("E каталог выпуска ") && lines[0].contains("aa"), "{lines:?}");
        assert!(!lines[0].contains("secret"), "{lines:?}");
    }

    // Мутация: `file:///` отвергается и в dev-сборке → красный.
    #[cfg(feature = "dev")]
    #[test]
    fn catalog_file_url_accepted_in_dev() {
        let t = TmpDir::new("cat");
        let (n, lines) = load(&t, &catalog_json(crate::VERSION, "file:///opt/a.tar.zst"));
        assert_eq!((n, lines), (1, vec![]));
    }
}
