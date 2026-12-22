//! Установленные модули на диске (B2, B3): `<каталог>/<имя>/<версия>/` и ссылка `current` на
//! версию. Модуль установлен, когда ссылка есть; годны ли его файлы — отдельный вопрос (B14).

use std::io::{self, ErrorKind};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use awgm_proto::manifest::Manifest;
use awgm_proto::name::ModuleName;

use super::{Broken, Found, Installed, Source};

/// Каталог модулей на роутере.
pub const MODULES_DIR: &str = "/opt/lib/awg-manager/modules";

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
}
