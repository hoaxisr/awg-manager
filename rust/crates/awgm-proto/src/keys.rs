//! Ключи WireGuard: base64, разбор, открытый ключ x25519 (feature `keys` — без неё `x25519-dalek` не тянется).

/// Base64 RFC 4648, стандартный алфавит с `=`: одна функция не стоит крейта.
pub fn base64(bytes: &[u8]) -> String {
    const ABC: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(bytes.len().div_ceil(3) * 4);
    for c in bytes.chunks(3) {
        let b = [c[0], c.get(1).copied().unwrap_or(0), c.get(2).copied().unwrap_or(0)];
        let n = u32::from(b[0]) << 16 | u32::from(b[1]) << 8 | u32::from(b[2]);
        for i in 0..4 {
            out.push(if i <= c.len() { char::from(ABC[(n >> (18 - 6 * i) & 63) as usize]) } else { '=' });
        }
    }
    out
}

/// Ключ WireGuard: каноничный base64 от 32 байт (43 символа и `=`; в последнем символе
/// данных младшие 2 бита — заполнение, нули).
pub fn is_key(s: &str) -> bool {
    key_bytes(s).is_some()
}

/// Байты ключа из его каноничного base64.
pub fn key_bytes(s: &str) -> Option<[u8; 32]> {
    let val = |c: u8| match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    };
    let b: &[u8; 44] = s.as_bytes().try_into().ok()?;
    let (mut key, mut n, mut acc, mut bits) = ([0; 32], 0, 0u32, 0);
    for &c in &b[..43] {
        acc = acc << 6 | u32::from(val(c)?);
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            key[n] = (acc >> bits) as u8;
            n += 1;
        }
    }
    // 43 знака — 258 бит: последние два — нули.
    (b[43] == b'=' && acc & 3 == 0).then_some(key)
}

/// Открытый ключ x25519 по закрытому.
#[cfg(feature = "keys")]
pub fn public_key(private: [u8; 32]) -> [u8; 32] {
    let secret = x25519_dalek::StaticSecret::from(private);
    x25519_dalek::PublicKey::from(&secret).to_bytes()
}

/// Пара ключей WireGuard в base64 — (закрытый, открытый) — из 32 случайных байт.
#[cfg(feature = "keys")]
pub fn keypair(secret: [u8; 32]) -> (String, String) {
    (base64(&secret), base64(&public_key(secret)))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rci_b10_base64_vectors() {
        // RFC 4648 §10.
        for (i, o) in [("", ""), ("f", "Zg=="), ("fo", "Zm8="), ("foo", "Zm9v"), ("foobar", "Zm9vYmFy")] {
            assert_eq!(base64(i.as_bytes()), o, "{i:?}");
        }
        assert_eq!(base64(&[0xfb, 0xff, 0xfe]), "+//+");
    }

    // Мутации: хвостовые биты не проверяются; `=` не проверяется → красный.
    #[test]
    fn key_bytes_reads_only_canonical_base64() {
        let key: [u8; 32] = std::array::from_fn(|i| 255 - i as u8 * 7);
        let text = base64(&key);
        assert_eq!(key_bytes(&text), Some(key));
        assert!(is_key(&text));
        let zeros = base64(&[0; 32]);
        for bad in [zeros[..43].to_owned(), format!("{}B=", &zeros[..42]), format!("{}A", &zeros[..43]), base64(&[0; 31])] {
            assert!(!is_key(&bad), "{bad}");
        }
    }

    // Мутация: части пары местами → красный.
    #[cfg(feature = "keys")]
    #[test]
    fn keypair_b10_is_private_then_public() {
        let secret = [7u8; 32];
        assert_eq!(keypair(secret), (base64(&secret), base64(&public_key(secret))));
    }

    // RFC 7748 §6.1.
    #[cfg(feature = "keys")]
    #[test]
    fn public_key_matches_rfc7748() {
        let hex = |s: &str| std::array::from_fn(|i| u8::from_str_radix(&s[2 * i..2 * i + 2], 16).unwrap());
        assert_eq!(
            public_key(hex("77076d0a7318a57d3c16c17251b26645df4c2f87ebc0992ab177fba51db92c2a")),
            hex("8520f0098930a754748b7ddcb43ef75a0dbf3a0d26381af4eba4a98eaa9b4e6a")
        );
    }
}
