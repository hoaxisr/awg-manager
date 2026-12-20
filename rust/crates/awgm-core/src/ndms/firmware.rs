//! Версия прошивки из `/etc/components.xml` (Р1): чтение файла — без RCI и ndmc,
//! поэтому на старте в журнале роутера нет ни строки, а на прошивке без команды
//! токенов нет и E «no such command».

use super::Firmware;
use std::io::Read;
use std::path::Path;

pub const COMPONENTS_XML: &str = "/etc/components.xml";
/// Файл на стенде — единицы КиБ; больший не наш формат, целиком не читаем.
const MAX_SIZE: u64 = 256 * 1024;

impl Firmware {
    /// Команда `authentication token` появилась в 5.02 (заметка `reference_keenetic52_rci_token_ndw4`).
    pub fn supports_token(&self) -> bool {
        (self.major, self.minor) >= (5, 2)
    }
}

/// Атрибут `version` корня `<components>`: `5.02.C.2.0-1` → `{5, 2}`. Любой сбой — `None`.
pub fn read(path: &Path) -> Option<Firmware> {
    let mut buf = Vec::new();
    std::fs::File::open(path).ok()?.take(MAX_SIZE + 1).read_to_end(&mut buf).ok()?;
    if buf.len() as u64 > MAX_SIZE {
        return None;
    }
    parse(std::str::from_utf8(&buf).ok()?)
}

fn parse(xml: &str) -> Option<Firmware> {
    let version = root_attr(xml, "components", "version")?;
    let mut parts = version.split('.');
    let major = parts.next()?.parse().ok()?;
    let minor = parts.next()?.parse().ok()?;
    Some(Firmware { major, minor })
}

/// Значение атрибута `attr` корневого тега, если тот зовётся `root`. Объявление
/// `<?xml version="1.0"?>`, комментарии и `<!DOCTYPE>` до корня пропускаются: у
/// объявления свой `version`, его не спутать с версией прошивки.
fn root_attr<'a>(xml: &'a str, root: &str, attr: &str) -> Option<&'a str> {
    let mut rest = xml;
    let tag = loop {
        rest = &rest[rest.find('<')?..];
        if let Some(r) = rest.strip_prefix("<!--") {
            rest = &r[r.find("-->")? + 3..];
        } else if rest.starts_with("<?") || rest.starts_with("<!") {
            rest = &rest[rest.find('>')? + 1..];
        } else {
            break &rest[1..];
        }
    };
    // Режем по первому `>`: `>` внутри значения атрибута обрежет тег — отказ, а не чужая версия.
    let tag = &tag[..tag.find('>')?];
    let mut attrs = tag.strip_prefix(root)?;
    // Имя корня целиком: `<componentsX` — чужой корень.
    if !attrs.starts_with(|c: char| c.is_ascii_whitespace() || c == '/') && !attrs.is_empty() {
        return None;
    }
    // Разбор по атрибутам, а не поиском подстроки: `version=` внутри значения
    // другого атрибута не принимается за атрибут.
    loop {
        attrs = attrs.trim_start();
        let (name, after) = attrs.split_once('=')?;
        let after = after.trim_start();
        let quote = after.chars().next().filter(|&q| q == '"' || q == '\'')?;
        let (value, tail) = after[1..].split_once(quote)?;
        if name.trim_end() == attr {
            return Some(value);
        }
        attrs = tail;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testutil::TmpDir;
    use std::path::PathBuf;
    use std::sync::atomic::{AtomicUsize, Ordering};

    fn file(d: &TmpDir, body: &[u8]) -> PathBuf {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let p = d.join(format!("components-{}.xml", SEQ.fetch_add(1, Ordering::Relaxed)));
        std::fs::write(&p, body).unwrap();
        p
    }

    fn components(version: &str) -> String {
        format!(
            "<?xml version=\"1.0\" encoding=\"UTF-8\"?>\n<!-- generated -->\n<components platform=\"Keenetic Ltd.\" model=\"KN-1810\" version=\"{version}\" hw_id=\"KN-1810\">\n<component name=\"base\" version=\"9.9\"/>\n</components>\n"
        )
    }

    #[test]
    fn rci_b3_firmware_version_from_components_xml() {
        let d = TmpDir::new("fw");
        let fw = read(&file(&d, components("5.02.C.2.0-1").as_bytes())).unwrap();
        assert_eq!(fw, Firmware { major: 5, minor: 2 });
        assert!(fw.supports_token());

        let fw = read(&file(&d, components("5.01.C.3.0-1").as_bytes())).unwrap();
        assert_eq!(fw, Firmware { major: 5, minor: 1 });
        assert!(!fw.supports_token());

        let fw = read(&file(&d, components("4.03.C.6.3-9").as_bytes())).unwrap();
        assert_eq!(fw, Firmware { major: 4, minor: 3 });
        assert!(!fw.supports_token());

        assert!(Firmware { major: 6, minor: 0 }.supports_token());
    }

    #[test]
    fn rci_b3_firmware_foreign_root_or_garbage_is_none() {
        let d = TmpDir::new("fw");
        let foreign = components("5.02.C.2.0-1").replace("components", "packages");
        assert_eq!(read(&file(&d, foreign.as_bytes())), None, "чужой корень");
        let prefixed = components("5.02.C.2.0-1").replace("<components ", "<componentsX ");
        assert_eq!(read(&file(&d, prefixed.as_bytes())), None, "корень с тем же началом");
        let no_attr = "<components platform=\"Keenetic Ltd.\" model=\"KN-1810\">\n</components>\n";
        assert_eq!(read(&file(&d, no_attr.as_bytes())), None, "нет атрибута");
        // Версия в значении другого атрибута — не атрибут.
        let in_value = "<components model=\"x version='5.02.A'\">\n</components>\n";
        assert_eq!(read(&file(&d, in_value.as_bytes())), None, "version внутри значения");
        assert_eq!(read(&file(&d, components("abc").as_bytes())), None, "version=abc");
        assert_eq!(read(&file(&d, components("5").as_bytes())), None, "без минорной");
        let mut big = components("5.02.C.2.0-1").into_bytes();
        big.resize(MAX_SIZE as usize + 1, b' ');
        assert_eq!(read(&file(&d, &big)), None, "больше 256 КиБ");
        assert_eq!(read(&file(&d, &[0xff, 0xfe, 0x00])), None, "не UTF-8");
        assert_eq!(read(&d.join("missing.xml")), None, "нет файла");
    }
}
