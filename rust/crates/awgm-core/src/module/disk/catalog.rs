//! Каталог релиза: чтение и проверка.

use super::*;
use awgm_proto::catalog::Archive;

/// Каталог выпуска без модулей.
pub fn empty_catalog() -> Catalog {
    Catalog { version: crate::VERSION.to_owned(), modules: Vec::new(), external: Vec::new() }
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
    if !cfg!(feature = "dev") {
        let local = |url: &String| url.starts_with("file:///");
        let urls = |a: &Archive| local(&a.url) || a.light.as_ref().is_some_and(|l| local(&l.url));
        let ours = c.modules.iter().find(|e| e.archives.values().any(urls)).map(|e| &e.name);
        if let Some(name) = ours.or_else(|| c.external.iter().find(|e| e.archives.values().any(local)).map(|e| &e.name)) {
            return bad(format!("модуль {name}: {FILE_URL_DEV_ONLY}"));
        }
    }
    c
}
