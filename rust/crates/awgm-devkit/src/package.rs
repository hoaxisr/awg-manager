//! Команды `stamp` и `catalog`: упаковка модулей.

use super::*;

/// Манифест с `version` (В2), у стороннего — своей, из исходника. Разбирается целиком: негодный не доедет до архива.
pub(super) fn stamp(file: &Path, version: &str) -> Result<String, String> {
    let at = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
    let out = manifest::stamp(&std::fs::read(file).map_err(|e| at(&e))?, version).map_err(|e| at(&e))?;
    Manifest::parse(&out).map_err(|e| at(&e))?;
    String::from_utf8(out).map_err(|e| at(&e))
}

pub(super) fn to_json(c: &Catalog) -> String {
    serde_json::to_string_pretty(c).expect("каталог — обычный JSON")
}

/// Каталог выпуска из вывода `scripts/pack-modules.sh` (`<имя>-<arch>.tar.zst` и `.meta`,
/// `<имя>.manifest.json`): адрес архива — `<base>/<файл>`. Модули — по имени. `external` — файл со
/// сторонними (`rust/external.json`), без него их нет.
pub(super) fn catalog(version: &str, base: &str, dir: &Path, external: Option<&Path>) -> Result<Catalog, String> {
    let io = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    // Имя файла после `?` или `#` в путь не попало бы.
    if base.starts_with("https://") && base.contains(|c: char| c.is_whitespace() || c.is_control() || matches!(c, '?' | '#')) {
        return Err("--base-url: в https-адресе пробелы, `?` и `#` недопустимы".to_owned());
    }
    let mut mods: BTreeMap<String, Entry> = BTreeMap::new();
    for e in std::fs::read_dir(dir).map_err(|e| io(dir, e))? {
        let p = e.map_err(|e| io(dir, e))?.path();
        let Some(file) = p.file_name().and_then(|n| n.to_str()) else { continue };
        let Some(stem) = file.strip_suffix(".tar.zst") else { continue };
        let (name, arch) = stem.rsplit_once('-').ok_or_else(|| format!("{}: нужно <имя>-<arch>.tar.zst", p.display()))?;
        if !mods.contains_key(name) {
            let mf = dir.join(format!("{name}.manifest.json"));
            let m = Manifest::parse(&std::fs::read(&mf).map_err(|e| io(&mf, e))?).map_err(|e| format!("{}: {e}", mf.display()))?;
            if m.name.as_str() != name || m.version != version {
                return Err(format!("{}: модуль {} версии {}, а нужен {name} версии {version}", mf.display(), m.name, m.version));
            }
            let group = m.group.ok_or_else(|| format!("{}: нужно поле group", mf.display()))?;
            let exclusive = m.exclusive.map(|x| x.group);
            let e = Entry { name: m.name, title: m.title, description: m.description, group, requires: m.requires.modules, exclusive, archives: BTreeMap::new() };
            mods.insert(name.to_owned(), e);
        }
        let mp = dir.join(format!("{stem}.meta"));
        let meta = std::fs::read_to_string(&mp).map_err(|e| io(&mp, e))?;
        let parsed = match meta.split_whitespace().collect::<Vec<_>>()[..] {
            [size, unpacked, sha256] => size.parse::<u64>().ok().zip(unpacked.parse().ok()).map(|(s, u)| (s, u, sha256.to_owned())),
            _ => None,
        };
        let (size, unpacked_size, sha256) = parsed.ok_or_else(|| format!("{}: нужно `size unpackedSize sha256`", mp.display()))?;
        // Недописанный архив (копирование оборвалось) у пользователя не поставится.
        let real = std::fs::metadata(&p).map_err(|e| io(&p, e))?.len();
        if real != size {
            return Err(format!("{}: {real} байт, а в .meta — {size}", p.display()));
        }
        let a = Archive { url: format!("{}/{file}", base.trim_end_matches('/')), size, unpacked_size, sha256 };
        mods.get_mut(name).expect("вставлен выше").archives.insert(arch.to_owned(), a);
    }
    if mods.is_empty() {
        return Err(format!("{}: архивов <имя>-<arch>.tar.zst нет", dir.display()));
    }
    let external: Vec<External> = match external {
        Some(f) => serde_json::from_slice(&std::fs::read(f).map_err(|e| io(f, e))?).map_err(|e| format!("{}: {e}", f.display()))?,
        None => Vec::new(),
    };
    // Правила каталога — те же, что у ядра.
    Catalog::parse(to_json(&Catalog { version: version.to_owned(), modules: mods.into_values().collect(), external }).as_bytes())
}

/// Каталоги `up` по умолчанию: `rust/target/dev/<имя>`, у `--release` — `.release` (имя модуля с
/// точки не начинается).
pub(super) fn default_dir(repo: &Path, name: &str) -> PathBuf {
    repo.join("rust/target/dev").join(name)
}

/// Путь от корня, абсолютный: ядру он уходит в `--sys-root` и `--module`, длину сокета
/// считаем на нём же.
pub(super) fn absolute(p: &Path) -> Result<PathBuf, String> {
    std::path::absolute(p).map_err(|e| format!("{}: {e}", p.display()))
}
