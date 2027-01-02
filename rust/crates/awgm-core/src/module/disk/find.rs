//! Поиск установленных модулей и разбор годности.

use super::*;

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
        out.push(inspect(&home, name, link));
    }
    Ok(out)
}

/// Что сейчас на диске у установленного модуля; `link` — куда указывает `current`. Блокирующее.
pub(in crate::module) fn inspect(home: &Path, name: ModuleName, link: io::Result<PathBuf>) -> Found {
    load(home, &name, link).unwrap_or_else(|e| broken(name, None, e))
}

fn broken(name: ModuleName, version: Option<String>, why: String) -> Found {
    Found::Broken(Broken { name, version, reason: format!("файлы компонента повреждены: {why}") })
}

/// Манифест версии, на которую указывает `current`. Хэши не пересчитываются (B4). Не разобрался,
/// но он — чужого контракта: модуль не повреждён (Q11).
fn load(home: &Path, name: &ModuleName, link: io::Result<PathBuf>) -> Result<Found, String> {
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
    let bytes = std::fs::read(&mf).map_err(|e| at(&mf, e))?;
    let m = match Manifest::parse(&bytes) {
        Ok(m) => m,
        Err(e) => {
            let foreign = Foreign::read(&bytes, crate::VERSION).filter(|f| f.name == *name);
            // В тексте serde — имена полей из файла как есть.
            let why = || if let ManifestError::Json(s) = &e { s.escape_debug().to_string() } else { e.to_string() };
            return foreign.map(Found::Foreign).ok_or_else(|| format!("{}: {}", mf.display(), why()));
        }
    };
    let bare = !std::fs::symlink_metadata(dir.join(&m.bin)).is_ok_and(|b| b.is_file());
    let pages = !m.name.is_third_party() && !m.ui.routes.is_empty();
    let shell_pages = pages && !crate::ui::has_entry(&dir).map_err(|e| at(&dir.join("ui"), e))?;
    let i = Installed { manifest: Arc::new(m), dir: home.join("current"), source: Source::Disk, bare, shell_pages };
    Ok(match fit(&dir, name, &i) {
        Ok(()) => Found::Ok(i),
        Err(e) => broken(name.clone(), Some(i.manifest.version.clone()), e),
    })
}

/// Файлы версии `dir` годны под её разобранный манифест.
fn fit(dir: &Path, name: &ModuleName, i: &Installed) -> Result<(), String> {
    let m = &i.manifest;
    if m.name != *name {
        return Err(format!("{}: имя {}", dir.join("manifest.json").display(), m.name));
    }
    // Файлов может и не быть: ради места от версии перед заменой остаётся один манифест (П9). Это не порча:
    // модуль не запускается, но в списке он `outdated` и ждёт новой версии. Сторонних не срезают.
    if i.misfit().is_none() && (m.name.is_third_party() || !(i.bare && stripped(dir))) {
        let bin = dir.join(&m.bin);
        if !std::fs::symlink_metadata(&bin).map_err(|e| format!("{}: {e}", bin.display()))?.is_file() {
            return Err(format!("{} — не файл", bin.display()));
        }
    }
    Ok(())
}
