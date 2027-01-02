//! Команды `entry` и `index`: запись каталога одного компонента и сборка каталога из записей.

use super::*;

/// Строк «что нового» на одном языке.
const NOTES_LINES: usize = 3;

/// `notes` версии из `CHANGELOG.md` компонента: раздел `## <версия>`, в нём части `### ru` и `### en`.
pub(super) fn notes(changelog: &str, version: &str) -> Result<manifest::L10n, String> {
    let head = format!("## {version}");
    let mut section = changelog.lines().map(str::trim).skip_while(|l| *l != head);
    section.next().ok_or_else(|| format!("нет раздела `{head}`"))?;
    let (mut ru, mut en): (Vec<&str>, Vec<&str>) = (Vec::new(), Vec::new());
    let mut part = None;
    for line in section.take_while(|l| !l.starts_with("## ")) {
        match line {
            "" => {}
            "### ru" => part = Some(&mut ru),
            "### en" => part = Some(&mut en),
            _ => match part.as_mut().filter(|_| !line.starts_with('#')) {
                Some(part) => part.push(line),
                None => return Err(format!("`{head}`: {line:?} — вне частей `### ru` и `### en`")),
            },
        }
    }
    for (lang, lines) in [("ru", &ru), ("en", &en)] {
        if lines.is_empty() || lines.len() > NOTES_LINES {
            return Err(format!("`{head}`, `### {lang}`: нужно от одной до {NOTES_LINES} строк"));
        }
    }
    Ok(manifest::L10n { ru: ru.join("\n"), en: en.join("\n") })
}

/// Запись каталога компонента по архивам одной архитектуры из `dir` (вывод `pack-modules.sh` с одним модулем).
pub(super) fn entry(arch: &str, base: &str, changelog: &Path, dir: &Path) -> Result<Entry, String> {
    let mut all = modules(base, dir, Some(arch), None)?;
    if all.len() != 1 {
        return Err(format!("{}: нужны архивы одного компонента под {arch}, а найдено {}", dir.display(), all.len()));
    }
    let mut e = all.pop_first().expect("длина проверена").1;
    let at = |why: &dyn std::fmt::Display| format!("{}: {why}", changelog.display());
    let text = std::fs::read_to_string(changelog).map_err(|why| at(&why))?;
    e.notes = Some(notes(&text, &e.version).map_err(|why| at(&why))?);
    // Правила записи — те же, что у ядра; связи с другими проверит `index`.
    e.check()?;
    Ok(e)
}

/// Каталог из записей `entry`, модули по имени. Записи уходят как есть: поле, которого эта сборка ещё не знает,
/// доедет до ядра, которое знает.
pub(super) fn index(entries: &[&Path], external: Option<&Path>) -> Result<Value, String> {
    let read = |p: &&Path| -> Result<Value, String> {
        let at = |why: &dyn std::fmt::Display| format!("{}: {why}", p.display());
        serde_json::from_slice(&std::fs::read(p).map_err(|why| at(&why))?).map_err(|why| at(&why))
    };
    let mut modules = entries.iter().map(read).collect::<Result<Vec<_>, _>>()?;
    modules.sort_by(|a, b| a["name"].as_str().cmp(&b["name"].as_str()));
    let c = json!({"modules": modules, "external": read_external(external)?});
    Catalog::parse(c.to_string().as_bytes())?;
    Ok(c)
}

#[cfg(test)]
#[path = "component_tests.rs"]
mod tests;
