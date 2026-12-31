//! Списки пакетов (`Packages`, вывод `opkg info`): блоки `Поле: значение` через пустую строку.

use std::io::{self, BufRead};

/// Поля одного блока — его строки как есть.
#[derive(Debug, Clone, Default)]
pub struct Fields(String);

impl Fields {
    /// Значение поля без пробелов по краям; повтор — действует последний. Строка с отступом — продолжение
    /// предыдущей (`Description`), полем не бывает.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.0
            .lines()
            .rev()
            .filter(|l| !l.starts_with([' ', '\t']))
            .find_map(|l| l.split_once(':').filter(|(k, _)| *k == key))
            .map(|(_, v)| v.trim())
    }
}

/// Блоки по порядку. Концы строк — `\n` и `\r\n`, байты не-UTF-8 заменяются.
pub struct Blocks<R> {
    text: R,
}

impl<R: BufRead> Blocks<R> {
    pub fn new(text: R) -> Self {
        Blocks { text }
    }

    pub fn into_inner(self) -> R {
        self.text
    }
}

impl<R: BufRead> Iterator for Blocks<R> {
    type Item = io::Result<Fields>;

    fn next(&mut self) -> Option<io::Result<Fields>> {
        let mut block = Vec::new();
        loop {
            let from = block.len();
            let end = match self.text.read_until(b'\n', &mut block) {
                Ok(n) => n == 0,
                Err(e) => return Some(Err(e)),
            };
            if !block[from..].trim_ascii().is_empty() {
                continue;
            }
            block.truncate(from);
            if !block.is_empty() {
                return Some(Ok(Fields(String::from_utf8_lossy(&block).into_owned())));
            }
            if end {
                return None;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn read(text: &[u8]) -> Vec<Fields> {
        Blocks::new(text).map(Result::unwrap).collect()
    }

    // Мутации: блок в конце без пустой строки теряется; пустые строки подряд дают пустой блок; `\r` остаётся в
    // значении → красный.
    #[test]
    fn blocks_are_split_by_blank_lines() {
        let got = read(b"\r\nPackage: a\r\nVersion: 1\r\n\r\n \n\nPackage: b\nNote: \xff");
        let of = |key| got.iter().map(|b| b.get(key)).collect::<Vec<_>>();
        assert_eq!(of("Package"), [Some("a"), Some("b")]);
        assert_eq!(of("Version"), [Some("1"), None]);
        assert_eq!(of("Note"), [None, Some("\u{fffd}")]);
        assert_eq!(read(b"\n\n").len() + read(b"").len(), 0);
    }

    // Мутация: не пропускать строки с отступом → красный.
    #[test]
    fn blocks_continuation_is_not_a_field() {
        let got = read(b"Description: text\n see: http://x\n\tVersion: 9\nVersion: 1\n Version: 8\n");
        assert_eq!((got.len(), got[0].get("Description"), got[0].get("Version")), (1, Some("text"), Some("1")));
        assert_eq!((got[0].get(" see"), got[0].get("see")), (None, None));
    }
}
