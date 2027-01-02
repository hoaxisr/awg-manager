//! Команды `stamp` и `catalog`: упаковка модулей.

use super::*;

/// Манифест с `contract` (В2), у стороннего — своим, из исходника. Разбирается целиком: негодный не доедет до архива.
pub(super) fn stamp(file: &Path) -> Result<String, String> {
    let at = |e: &dyn std::fmt::Display| format!("{}: {e}", file.display());
    let out = manifest::stamp(&std::fs::read(file).map_err(|e| at(&e))?).map_err(|e| at(&e))?;
    Manifest::parse(&out).map_err(|e| at(&e))?;
    String::from_utf8(out).map_err(|e| at(&e))
}

pub(super) fn to_json(c: &Catalog) -> String {
    serde_json::to_string_pretty(c).expect("каталог — обычный JSON")
}

/// Облегчённый архив рядом с полным `<имя>-<arch>.tar.zst` — `<имя>.light-<arch>.tar.zst`.
const LIGHT: &str = ".light";

/// Архив и его `.meta`: первая строка — `size unpackedSize sha256`, дальше у облегчённого — чего в нём нет,
/// строками `sha256sum`. `url` — без имени файла.
fn archive(p: &Path, url: &str) -> Result<(Archive, BTreeMap<String, String>), String> {
    let at = |p: &Path, e: &dyn std::fmt::Display| format!("{}: {e}", p.display());
    let file = p.file_name().and_then(|n| n.to_str()).unwrap_or_default();
    let mp = p.with_file_name(file.replace(".tar.zst", ".meta"));
    let meta = std::fs::read_to_string(&mp).map_err(|e| at(&mp, &e))?;
    let (head, rest) = meta.split_once('\n').unwrap_or((&meta, ""));
    let parsed = match head.split_whitespace().collect::<Vec<_>>()[..] {
        [size, unpacked, sha256] => size.parse::<u64>().ok().zip(unpacked.parse().ok()).map(|(s, u)| (s, u, sha256.to_owned())),
        _ => None,
    };
    let (size, unpacked_size, sha256) = parsed.ok_or_else(|| at(&mp, &"нужно `size unpackedSize sha256`"))?;
    // Недописанный архив (копирование оборвалось) у пользователя не поставится.
    let real = std::fs::metadata(p).map_err(|e| at(p, &e))?.len();
    if real != size {
        return Err(at(p, &format_args!("{real} байт, а в .meta — {size}")));
    }
    let files = rest.lines().map(|l| l.split_once("  ").map(|(sum, path)| (path.to_owned(), sum.to_owned())));
    let files = files.collect::<Option<_>>().ok_or_else(|| at(&mp, &"нужны строки `sha256  путь`"))?;
    Ok((Archive { url: format!("{url}/{file}"), size, unpacked_size, sha256, light: None }, files))
}

/// Записи модулей из вывода `scripts/pack-modules.sh` (`<имя>-<arch>.tar.zst` и `.meta`, у кого есть —
/// `<имя>.light-<arch>` такие же, `<имя>.manifest.json`): адрес архива — `<base>/<файл>`. `only` — архивы одной
/// архитектуры; `core` — версия ядра, в пакет которого идёт каталог: такому ядру записи обязаны годиться.
pub(super) fn modules(base: &str, dir: &Path, only: Option<&str>, core: Option<&str>) -> Result<BTreeMap<String, Entry>, String> {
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
        if name.ends_with(LIGHT) || only.is_some_and(|a| a != arch) {
            continue;
        }
        if !mods.contains_key(name) {
            let mf = dir.join(format!("{name}.manifest.json"));
            let m = Manifest::parse(&std::fs::read(&mf).map_err(|e| io(&mf, e))?).map_err(|e| format!("{}: {e}", mf.display()))?;
            if m.name.as_str() != name {
                return Err(format!("{}: модуль {}, а нужен {name}", mf.display(), m.name));
            }
            let group = m.group.ok_or_else(|| format!("{}: нужно поле group", mf.display()))?;
            let contract = m.contract.ok_or_else(|| format!("{}: нужно поле contract", mf.display()))?;
            let exclusive = m.exclusive.map(|x| x.group);
            let e = Entry {
                name: m.name,
                version: m.version,
                contract,
                core: m.requires.core,
                title: m.title,
                description: m.description,
                group,
                routes: m.ui.routes,
                notes: None,
                requires: m.requires.modules,
                exclusive,
                archives: BTreeMap::new(),
            };
            // Такое ядро свой же каталог не поставило бы.
            if let Some((version, why)) = core.and_then(|v| Some((v, e.misfit(v)?))) {
                return Err(format!("{}: ядру {version} не годится: {why:?}", mf.display()));
            }
            mods.insert(name.to_owned(), e);
        }
        let (mut a, _) = archive(&p, base.trim_end_matches('/'))?;
        let light = dir.join(format!("{name}{LIGHT}-{arch}.tar.zst"));
        if light.exists() {
            let (l, reuse) = archive(&light, base.trim_end_matches('/'))?;
            a.light = Some(Light { url: l.url, size: l.size, unpacked_size: l.unpacked_size, sha256: l.sha256, reuse });
        }
        mods.get_mut(name).expect("вставлен выше").archives.insert(arch.to_owned(), a);
    }
    if mods.is_empty() {
        return Err(format!("{}: архивов <имя>-<arch>.tar.zst нет", dir.display()));
    }
    Ok(mods)
}

/// Сторонние в нашем списке (`rust/external.json`); без файла их нет.
pub(super) fn read_external(file: Option<&Path>) -> Result<Vec<External>, String> {
    let Some(f) = file else { return Ok(Vec::new()) };
    let at = |e: &dyn std::fmt::Display| format!("{}: {e}", f.display());
    serde_json::from_slice(&std::fs::read(f).map_err(|e| at(&e))?).map_err(|e| at(&e))
}

/// Каталог выпуска ядра `version`: все модули из `dir`, по имени.
pub(super) fn catalog(version: &str, base: &str, dir: &Path, external: Option<&Path>) -> Result<Catalog, String> {
    let modules = modules(base, dir, None, Some(version))?.into_values().collect();
    // Правила каталога — те же, что у ядра.
    Catalog::parse(to_json(&Catalog { modules, external: read_external(external)? }).as_bytes())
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
