//! Стили страниц стороннего модуля: документ общий с панелью, и селектор без метки модуля задевает её.

use std::path::Path;

/// Файлы `.css` каталога, с вложенными: селекторы без метки — отказ со списком.
pub fn check(name: &str, dir: &Path) -> Result<(), String> {
    let mut found = Vec::new();
    walk(name, dir, &mut found)?;
    if found.is_empty() {
        return Ok(());
    }
    found.sort();
    Err(format!("селекторы заденут панель, начните их с `[data-module=\"{name}\"]` или `.{name}`:\n{}", found.join("\n")))
}

fn walk(name: &str, dir: &Path, found: &mut Vec<String>) -> Result<(), String> {
    let at = |p: &Path, e: std::io::Error| format!("{}: {e}", p.display());
    for e in std::fs::read_dir(dir).map_err(|e| at(dir, e))? {
        let e = e.map_err(|e| at(dir, e))?;
        let p = e.path();
        if e.file_type().map_err(|e| at(&p, e))?.is_dir() {
            walk(name, &p, found)?;
        } else if p.extension().is_some_and(|x| x == "css") {
            let text = std::fs::read_to_string(&p).map_err(|e| at(&p, e))?;
            found.extend(leaks(name, &text).into_iter().map(|s| format!("{}: {s}", p.display())));
        }
    }
    Ok(())
}

/// Селекторы, в которых нет ни метки модуля, ни метки области видимости Svelte или Vue.
// ponytail: метка ищется в тексте селектора, `:not(.x-foo)` сойдёт за свою; разбор — когда на этом ошибутся.
fn leaks(name: &str, css: &str) -> Vec<String> {
    let marks = [format!(".{name}"), format!("[data-module={name}]"), ".svelte-".to_owned(), "[data-v-".to_owned()];
    let own = |s: &str| {
        let s: String = s.chars().filter(|c| !matches!(c, '"' | '\'')).collect();
        marks.iter().any(|m| s.contains(m.as_str()))
    };
    let mut out = Vec::new();
    // Для каждой открытой скобки — смотреть ли селекторы внутри.
    let mut open = Vec::new();
    let mut head = String::new();
    let mut it = css.chars().peekable();
    while let Some(c) = it.next() {
        match c {
            '/' if it.peek() == Some(&'*') => {
                it.next();
                let mut star = false;
                for c in it.by_ref() {
                    if star && c == '/' {
                        break;
                    }
                    star = c == '*';
                }
            }
            '\\' => {
                head.push(c);
                head.extend(it.next());
            }
            '"' | '\'' => {
                head.push(c);
                while let Some(q) = it.next() {
                    head.push(q);
                    match q {
                        '\\' => head.extend(it.next()),
                        q if q == c => break,
                        _ => {}
                    }
                }
            }
            '{' => {
                let sel = std::mem::take(&mut head);
                let sel = sel.trim();
                let inside = if !open.last().copied().unwrap_or(true) {
                    false
                } else if let Some(at) = sel.strip_prefix('@') {
                    let word = at.split(|c: char| !c.is_ascii_alphanumeric() && c != '-').next().unwrap_or_default();
                    match word {
                        "media" | "supports" | "layer" | "container" | "starting-style" => true,
                        "scope" => !own(sel),
                        _ => false,
                    }
                } else {
                    out.extend(split(sel).into_iter().filter(|s| !own(s)).map(str::to_owned));
                    false
                };
                open.push(inside);
            }
            '}' => {
                open.pop();
                head.clear();
            }
            ';' => head.clear(),
            c => head.push(c),
        }
    }
    out
}

/// Список селекторов по запятым; запятая внутри `:is(…)` и `[…]` его не делит.
fn split(sel: &str) -> Vec<&str> {
    let mut depth = 0usize;
    sel.split(|c| {
        match c {
            '(' | '[' => depth += 1,
            ')' | ']' => depth = depth.saturating_sub(1),
            _ => {}
        }
        c == ',' && depth == 0
    })
    .map(str::trim)
    .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn css_own_selectors_pass() {
        for css in [
            ".x-foo { color: red }",
            ".x-foo__row, .x-foo > a:hover { color: red }",
            "[data-module=\"x-foo\"] button { a: b }\n[data-module=x-foo] p { a: b }",
            ".row.svelte-1abc { a: b } .row[data-v-7ba5bd90] { a: b }",
            ".x-foo { button { color: red } &:hover { a: b } }",
            "@media (width < 600px) { .x-foo a { a: b } }",
            "@scope ([data-module='x-foo']) { button { a: b } }",
            "@font-face { font-family: a } @keyframes x-foo-in { from { a: b } to { a: b } }",
            "@import url('a{b.css'); .x-foo { content: '} body {' }",
            "/* body { } */ .x-foo { background: url(data:a;b) }",
            "",
        ] {
            assert_eq!(leaks("x-foo", css), Vec::<String>::new(), "{css}");
        }
    }

    #[test]
    fn css_foreign_selectors_are_named() {
        for (css, want) in [
            ("body { margin: 0 }", &["body"][..]),
            (".x-foo a, button, :is(h1, h2) { a: b }", &["button", ":is(h1, h2)"]),
            ("@media print { @layer a { .card { a: b } } } .btn { a: b }", &[".card", ".btn"]),
            ("@scope (.panel) { a { a: b } }", &["a"]),
            (".x-foo { a: b } * { a: b }", &["*"]),
            ("@charset 'utf-8'; :root { a: b }", &[":root"]),
            (".x-fo { a: b }", &[".x-fo"]),
        ] {
            assert_eq!(leaks("x-foo", css), want, "{css}");
        }
    }

    #[test]
    fn css_check_reads_nested_files() {
        let dir = std::env::temp_dir().join(format!("awgm-devkit-css-{}", std::process::id()));
        std::fs::create_dir_all(dir.join("assets")).unwrap();
        std::fs::write(dir.join("index.js"), "body { }").unwrap();
        std::fs::write(dir.join("assets/a.css"), ".x-foo { a: b }").unwrap();
        let clean = check("x-foo", &dir);
        std::fs::write(dir.join("assets/a.css"), "body { a: b }").unwrap();
        let dirty = check("x-foo", &dir);
        std::fs::remove_dir_all(&dir).unwrap();
        assert_eq!(clean, Ok(()));
        let e = dirty.unwrap_err();
        assert!(e.contains("a.css: body") && !e.contains("index.js"), "{e}");
    }
}
