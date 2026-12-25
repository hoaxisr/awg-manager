//! Типы-обёртки для секретов, нормализация MTProto-секрета и маскирование.
//!
//! Гарантируется, что исходное значение секрета не попадает в `Debug`,
//! тексты ошибок и публичные представления (`B15`, `B23`, `B24`, `B30`, `B56`).

use std::fmt;

use serde::{Deserialize, Deserializer, Serialize, Serializer};
use thiserror::Error;

use crate::address::effective_tls_domain;

/// Ошибка проверки или нормализации секрета.
///
/// Ни один вариант не включает исходную строку секрета.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum SecretError {
    /// Секрет пуст.
    #[error("секрет не может быть пустым")]
    Empty,
    /// Строка содержит недопустимые шестнадцатеричные символы или нечётную длину.
    #[error("секрет должен быть корректной шестнадцатеричной строкой")]
    InvalidHex,
    /// Длина или префикс MTProto-секрета не соответствуют формату (`32` hex, `dd`+32 hex, `ee`+32 hex+домен).
    #[error("ожидаются 32 hex-символа (или MTProto-секрет с префиксом dd/ee)")]
    InvalidMtProtoFormat,
    /// Формат секрета профиля веб-прокси не декодируется в 16 байт или 17 байт с префиксом `0xdd`.
    #[error("секрет профиля должен декодироваться в 16 байт либо 17 байт с префиксом dd")]
    InvalidTproxySecret,
    /// Секрет-заглушка состоит из одних нулей.
    #[error("секрет-заглушка не может быть нулевым")]
    ZeroDummySecret,
    /// Секрет-заглушка совпал с секретом одного из пользователей.
    #[error("секрет-заглушка не должен совпадать с секретом пользователя")]
    DummyCollidesWithUser,
}

/// Произвольная секретная строка (например, пароль SOCKS5).
///
/// Реализация `Debug` всегда скрывает значение; `Display` намеренно отсутствует.
#[derive(Clone, PartialEq, Eq)]
pub struct SecretString(String);

impl SecretString {
    /// Создаёт секретную строку.
    pub fn new(value: impl Into<String>) -> Self {
        Self(value.into())
    }

    /// Возвращает `true`, если строка пуста.
    pub fn is_empty(&self) -> bool {
        self.0.is_empty()
    }

    /// Явный доступ к значению для внутренних операций (например, сериализации хранилища).
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for SecretString {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("[REDACTED]")
    }
}

impl Serialize for SecretString {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for SecretString {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Ok(Self(raw))
    }
}

/// Нормализованный 16-байтный MTProto-секрет в виде 32 строчных hex-символов (`B15`).
///
/// Реализация `Debug` скрывает значение; `Display` намеренно не реализуется.
#[derive(Clone, PartialEq, Eq, Hash)]
pub struct MtProtoSecret(String);

impl MtProtoSecret {
    /// Проверяет и нормализует пользовательский MTProto-секрет (`B15`).
    ///
    /// Допускаются:
    /// - 32 hex-символа (16 байт);
    /// - `dd` + 32 hex-символа;
    /// - Fake-TLS `ee` + 32 hex-символа + непустая чётная hex-строка домена.
    pub fn normalize(raw: &str) -> Result<Self, SecretError> {
        let trimmed = raw.trim().to_ascii_lowercase();
        if trimmed.is_empty() {
            return Err(SecretError::Empty);
        }
        if !is_valid_hex(&trimmed) {
            return Err(SecretError::InvalidHex);
        }
        let core = if trimmed.len() == 32 {
            trimmed
        } else if trimmed.len() == 34 && trimmed.starts_with("dd") {
            trimmed[2..].to_owned()
        } else if trimmed.len() > 34 && trimmed.starts_with("ee") {
            trimmed[2..34].to_owned()
        } else {
            return Err(SecretError::InvalidMtProtoFormat);
        };
        Ok(Self(core))
    }

    /// Создаёт секрет из 16 байт.
    pub fn from_bytes(bytes: [u8; 16]) -> Self {
        Self(encode_hex_lower(&bytes))
    }

    /// Возвращает `true`, если все 16 байт равны нулю.
    pub fn is_all_zero(&self) -> bool {
        self.0.bytes().all(|b| b == b'0')
    }

    /// Возвращает маскированное представление для публичных ответов (`B24`).
    pub fn masked(&self) -> String {
        mask_secret(&self.0)
    }

    /// Явный доступ к 32-символьной hex-основе секрета.
    pub fn expose_hex(&self) -> &str {
        &self.0
    }

    /// Собирает клиентский Fake-TLS секрет вида `ee<32hex><hex(tls_domain)>` (`B25`).
    ///
    /// При пустом `tls_domain` подставляется `ya.ru` (`DEFAULT_EFFECTIVE_TLS_DOMAIN`).
    pub fn fake_tls_client_secret(&self, tls_domain: &str) -> String {
        let domain = effective_tls_domain(tls_domain);
        let hex_domain = encode_hex_lower(domain.as_bytes());
        format!("ee{}{hex_domain}", self.0)
    }
}

impl fmt::Debug for MtProtoSecret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("MtProtoSecret([REDACTED])")
    }
}

impl Serialize for MtProtoSecret {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        serializer.serialize_str(&self.0)
    }
}

impl<'de> Deserialize<'de> for MtProtoSecret {
    fn deserialize<D: Deserializer<'de>>(deserializer: D) -> Result<Self, D::Error> {
        let raw = String::deserialize(deserializer)?;
        Self::normalize(&raw).map_err(|_| serde::de::Error::custom("некорректный MTProto-секрет"))
    }
}

/// Проверяет секрет-заглушку для случая, когда все пользователи выключены или отсутствуют (`B30`).
pub fn validate_dummy_secret(
    candidate: &MtProtoSecret,
    forbidden_user_secrets: &[&MtProtoSecret],
) -> Result<(), SecretError> {
    if candidate.is_all_zero() {
        return Err(SecretError::ZeroDummySecret);
    }
    if forbidden_user_secrets.contains(&candidate) {
        return Err(SecretError::DummyCollidesWithUser);
    }
    Ok(())
}

/// Маскирует секрет, оставляя только последние 4 символа (`B24`).
///
/// Для пустой строки возвращает `""`, для строк длиной `<= 8` символов — `"********"`.
pub fn mask_secret(raw: &str) -> String {
    if raw.is_empty() {
        return String::new();
    }
    if raw.len() <= 8 {
        return "********".to_owned();
    }
    let chars: Vec<char> = raw.chars().collect();
    if chars.len() <= 8 {
        return "********".to_owned();
    }
    let tail: String = chars[chars.len() - 4..].iter().collect();
    format!("********{tail}")
}

/// Проверяет и декодирует секрет профиля `tproxy` (`B56`).
///
/// Допускаются:
/// - 32 hex-символа (16 байт, включая обычные секреты, начинающиеся с `ee`);
/// - 34 hex-символа (17 байт с первым байтом `0xdd`);
/// - base64url (с дополнением `=` или без него), декодирующийся в 16 байт или 17 байт с префиксом `0xdd`.
pub fn validate_tproxy_profile_secret(raw: &str) -> Result<usize, SecretError> {
    decode_tproxy_profile_secret(raw).map(|decoded| decoded.len())
}

/// Декодирует секрет профиля `tproxy` в 16 байт либо 17 байт с префиксом `0xdd` (`B56`).
pub(crate) fn decode_tproxy_profile_secret(raw: &str) -> Result<Vec<u8>, SecretError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(SecretError::InvalidTproxySecret);
    }
    let decoded = if trimmed.len() == 32 || trimmed.len() == 34 {
        decode_hex(trimmed).ok_or(SecretError::InvalidTproxySecret)?
    } else {
        decode_base64url(trimmed).ok_or(SecretError::InvalidTproxySecret)?
    };
    if decoded.len() == 16 || (decoded.len() == 17 && decoded[0] == 0xdd) {
        return Ok(decoded);
    }
    Err(SecretError::InvalidTproxySecret)
}

/// Кодирует байты в строчный hex.
pub(crate) fn encode_hex_lower(bytes: &[u8]) -> String {
    const HEX: &[u8; 16] = b"0123456789abcdef";
    let mut out = String::with_capacity(bytes.len() * 2);
    for &b in bytes {
        out.push(HEX[(b >> 4) as usize] as char);
        out.push(HEX[(b & 0x0f) as usize] as char);
    }
    out
}

fn is_valid_hex(s: &str) -> bool {
    !s.is_empty() && s.len().is_multiple_of(2) && s.bytes().all(|b| b.is_ascii_hexdigit())
}

fn decode_hex(s: &str) -> Option<Vec<u8>> {
    if !is_valid_hex(s) {
        return None;
    }
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len() / 2);
    for chunk in bytes.as_chunks::<2>().0 {
        let hi = hex_nibble(chunk[0])?;
        let lo = hex_nibble(chunk[1])?;
        out.push((hi << 4) | lo);
    }
    Some(out)
}

fn hex_nibble(b: u8) -> Option<u8> {
    match b {
        b'0'..=b'9' => Some(b - b'0'),
        b'a'..=b'f' => Some(b - b'a' + 10),
        b'A'..=b'F' => Some(b - b'A' + 10),
        _ => None,
    }
}

/// Декодирует base64url (RFC 4648 §5) без дополнения либо с корректным дополнением `=`.
fn decode_base64url(input: &str) -> Option<Vec<u8>> {
    let bytes = input.as_bytes();
    if bytes.is_empty() {
        return None;
    }

    let (body, padded) = if let Some(first_pad) = bytes.iter().position(|&b| b == b'=') {
        if !bytes.len().is_multiple_of(4) {
            return None;
        }
        let pad_len = bytes.len() - first_pad;
        if pad_len > 2 || !bytes[first_pad..].iter().all(|&b| b == b'=') {
            return None;
        }
        (&bytes[..first_pad], true)
    } else {
        (bytes, false)
    };

    if !padded && body.len() % 4 == 1 {
        return None;
    }

    let mut out = Vec::with_capacity((body.len() * 3) / 4);
    let (chunks, rem) = body.as_chunks::<4>();
    for chunk in chunks {
        let v0 = b64url_val(chunk[0])?;
        let v1 = b64url_val(chunk[1])?;
        let v2 = b64url_val(chunk[2])?;
        let v3 = b64url_val(chunk[3])?;
        out.push((v0 << 2) | (v1 >> 4));
        out.push((v1 << 4) | (v2 >> 2));
        out.push((v2 << 6) | v3);
    }

    match rem.len() {
        0 => {}
        2 => {
            let v0 = b64url_val(rem[0])?;
            let v1 = b64url_val(rem[1])?;
            // Неканонические хвостовые биты не допускаются.
            if (v1 & 0x0f) != 0 {
                return None;
            }
            out.push((v0 << 2) | (v1 >> 4));
        }
        3 => {
            let v0 = b64url_val(rem[0])?;
            let v1 = b64url_val(rem[1])?;
            let v2 = b64url_val(rem[2])?;
            if (v2 & 0x03) != 0 {
                return None;
            }
            out.push((v0 << 2) | (v1 >> 4));
            out.push((v1 << 4) | (v2 >> 2));
        }
        _ => return None,
    }

    Some(out)
}

fn b64url_val(b: u8) -> Option<u8> {
    match b {
        b'A'..=b'Z' => Some(b - b'A'),
        b'a'..=b'z' => Some(b - b'a' + 26),
        b'0'..=b'9' => Some(b - b'0' + 52),
        b'-' => Some(62),
        b'_' => Some(63),
        _ => None,
    }
}
