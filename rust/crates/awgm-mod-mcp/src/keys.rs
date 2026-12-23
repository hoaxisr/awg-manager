//! Ключи MCP: выпуск, проверка, разбор заголовка. Открытый текст ключа живёт только в ответе
//! на создание; в файле — SHA-256.

use std::collections::HashMap;
use std::fmt::Write;
use std::io::{self, Read};
use std::sync::{Mutex, MutexGuard};

use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};

/// По префиксу утёкший ключ узнают в чужом тексте.
const PREFIX: &str = "awgm_";
const NAME_MAX: usize = 64;

/// Запись ключа в файле данных.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Key {
    pub id: String,
    pub name: String,
    /// SHA-256 открытого текста, hex.
    hash: String,
    /// Unix-время, секунды.
    pub created_at: u64,
    pub read_only: bool,
}

/// Ключ в ответе API: поля хэша нет.
#[derive(Debug, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct KeyOut<'a> {
    id: &'a str,
    name: &'a str,
    created_at: u64,
    read_only: bool,
}

impl<'a> From<&'a Key> for KeyOut<'a> {
    fn from(k: &'a Key) -> Self {
        Self { id: &k.id, name: &k.name, created_at: k.created_at, read_only: k.read_only }
    }
}

/// Время последнего вызова по id ключа (B20): только в памяти, перезапуск модуля его стирает.
#[derive(Default)]
pub struct LastUsed(Mutex<HashMap<String, u64>>);

impl LastUsed {
    pub fn touch(&self, id: &str, now: u64) {
        self.lock().insert(id.to_owned(), now);
    }

    pub fn get(&self, id: &str) -> Option<u64> {
        self.lock().get(id).copied()
    }

    fn lock(&self) -> MutexGuard<'_, HashMap<String, u64>> {
        // Под замком только вставка и чтение: паники там нет.
        self.0.lock().expect("замок LastUsed")
    }
}

#[derive(Debug, PartialEq, Eq, thiserror::Error)]
pub enum NameError {
    #[error("имя ключа пустое")]
    Empty,
    #[error("имя ключа длиннее {NAME_MAX} символов")]
    TooLong,
    #[error("в имени ключа управляющий или невидимый символ")]
    Hidden,
}

/// Проверенное имя ключа (B12).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Name(String);

/// Имя попадает в строку журнала каждого вызова: перевод строки в нём подделал бы запись.
pub fn name(s: &str) -> Result<Name, NameError> {
    let s = s.trim();
    if s.is_empty() {
        return Err(NameError::Empty);
    }
    if s.chars().count() > NAME_MAX {
        return Err(NameError::TooLong);
    }
    if s.chars().any(hidden) {
        return Err(NameError::Hidden);
    }
    Ok(Name(s.to_owned()))
}

/// Управляющий или невидимый символ. Список — как у видимых строк манифеста: в `awgm-proto`
/// он закрыт внутри разбора манифеста.
fn hidden(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{AD}' | '\u{61C}' | '\u{200B}'..='\u{200F}' | '\u{2028}'..='\u{202E}' | '\u{2060}'..='\u{2064}' | '\u{2066}'..='\u{2069}' | '\u{FEFF}')
}

fn hex(b: &[u8]) -> String {
    b.iter().fold(String::with_capacity(b.len() * 2), |mut s, b| {
        // Запись в String не отказывает.
        let _ = write!(s, "{b:02x}");
        s
    })
}

fn hash(token: &str) -> String {
    hex(&Sha256::digest(token.as_bytes()))
}

/// Новый ключ и его открытый текст (B13). `rand` — `/dev/urandom`.
pub fn mint(name: Name, read_only: bool, now: u64, rand: &mut dyn Read) -> io::Result<(Key, String)> {
    let (mut secret, mut id) = ([0u8; 32], [0u8; 8]);
    rand.read_exact(&mut secret)?;
    rand.read_exact(&mut id)?;
    let token = format!("{PREFIX}{}", hex(&secret));
    let key = Key { id: hex(&id), name: name.0, hash: hash(&token), created_at: now, read_only };
    Ok((key, token))
}

/// Ключ, которому принадлежит `token` (B17). Сравниваются хэши: время сравнения о самом
/// ключе ничего не говорит.
pub fn verify<'a>(keys: &'a [Key], token: &str) -> Option<&'a Key> {
    let h = hash(token);
    keys.iter().find(|k| k.hash == h)
}

/// Токен из значений заголовка `Authorization` (B3). Два заголовка — отказ: какой из них
/// главный, прокси решают по-разному.
pub fn bearer<'a>(mut values: impl Iterator<Item = &'a [u8]>) -> Option<&'a str> {
    let (v, None) = (values.next()?, values.next()) else { return None };
    let (scheme, token) = std::str::from_utf8(v).ok()?.split_once(' ')?;
    let token = token.trim();
    (scheme.eq_ignore_ascii_case("bearer") && !token.is_empty()).then_some(token)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn key(n: &str, byte: u8) -> (Key, String) {
        mint(name(n).unwrap(), false, 7, &mut io::repeat(byte)).unwrap()
    }

    #[test]
    fn b3_bearer_accepts_one_well_formed_header() {
        let one = |v: &'static str| bearer([v.as_bytes()].into_iter());
        assert_eq!(one("Bearer awgm_x"), Some("awgm_x"));
        assert_eq!(one("bEARER  awgm_X "), Some("awgm_X"));
        for bad in ["", "Bearer", "Bearer ", "Bearer    ", "Basic awgm_x", "awgm_x", "Bearerawgm_x"] {
            assert_eq!(one(bad), None, "{bad:?}");
        }
        assert_eq!(bearer([&b"Bearer \xff"[..]].into_iter()), None);
        assert_eq!(bearer(std::iter::empty()), None);
        // Мутация: брать первый заголовок, не глядя на второй → красный.
        assert_eq!(bearer([&b"Bearer awgm_x"[..], b"Bearer awgm_x"].into_iter()), None);
    }

    #[test]
    fn b12_name_is_trimmed_and_checked() {
        assert_eq!(name("  Mac\u{a0}Pro \n").unwrap().0, "Mac\u{a0}Pro");
        assert_eq!(name(" \t"), Err(NameError::Empty));
        // Предел — в символах, не в байтах.
        // Числом, а не `NAME_MAX`: иначе тест двигается вместе с пределом.
        assert!(name(&"я".repeat(64)).is_ok());
        assert_eq!(name(&"я".repeat(65)), Err(NameError::TooLong));
        for bad in ["a\nb", "a\u{0}b", "a\u{85}b"] {
            assert_eq!(name(bad), Err(NameError::Hidden), "{bad:?}");
        }
        // Оба края каждого диапазона невидимых. Мутация: выкинуть или укоротить диапазон → красный.
        for c in "\u{AD}\u{61C}\u{200B}\u{200F}\u{2028}\u{202E}\u{2060}\u{2064}\u{2066}\u{2069}\u{FEFF}".chars() {
            assert_eq!(name(&format!("a{c}b")), Err(NameError::Hidden), "{c:?}");
        }
        // Соседи диапазонов — обычные символы.
        for good in ["a\u{200A}b", "a\u{2010}b", "a\u{2027}b", "a\u{202F}b", "a\u{206A}b"] {
            assert!(name(good).is_ok(), "{good:?}");
        }
    }

    #[test]
    fn b13_mint_uses_all_random_bytes_and_stores_only_the_hash() {
        let mut bytes: Vec<u8> = (0..40).collect();
        let (k, token) = mint(name("a").unwrap(), true, 7, &mut &bytes[..]).unwrap();
        assert_eq!(token, "awgm_000102030405060708090a0b0c0d0e0f101112131415161718191a1b1c1d1e1f");
        assert_eq!((k.id.as_str(), k.created_at, k.read_only), ("2021222324252627", 7, true));
        // Эталон: printf %s <token> | shasum -a 256.
        assert_eq!(k.hash, "16ef34059c27793fa0a866957436fc4be21b42dd1d012fbb4fdab132f95e392a");
        let file = serde_json::to_string(&k).unwrap();
        assert!(!file.contains(&token[PREFIX.len()..]), "{file}");
        // Случайных байтов не хватило — ключа нет.
        bytes.pop();
        assert!(mint(name("a").unwrap(), true, 7, &mut &bytes[..]).is_err());
    }

    // Мутация: поле `hash` в `KeyOut` → красный.
    #[test]
    fn b14_response_has_no_hash() {
        for read_only in [false, true] {
            let (k, _) = mint(name("a").unwrap(), read_only, 7, &mut io::repeat(1)).unwrap();
            assert_eq!(
                serde_json::to_value(KeyOut::from(&k)).unwrap(),
                serde_json::json!({"id": k.id, "name": "a", "createdAt": 7, "readOnly": read_only})
            );
        }
    }

    #[test]
    fn b17_verify_finds_the_owner_and_nothing_else() {
        let ((a, ta), (b, tb)) = (key("a", 1), key("b", 2));
        let keys = [a, b];
        assert_eq!(verify(&keys, &ta).unwrap().name, "a");
        assert_eq!(verify(&keys, &tb).unwrap().name, "b");
        let hash = keys[0].hash.clone();
        for bad in ["", PREFIX, &ta[..ta.len() - 1], &ta.to_uppercase(), &ta[PREFIX.len()..], &hash] {
            assert!(verify(&keys, bad).is_none(), "{bad:?}");
        }
        assert!(verify(&[], &ta).is_none());
        // Хэш сверяется целиком. Мутация: сравнивать начало → красный.
        let mut near = keys[0].clone();
        let last = near.hash.pop();
        near.hash.push(if last == Some('0') { '1' } else { '0' });
        assert!(verify(&[near], &ta).is_none());
    }
}
