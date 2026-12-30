//! Части URL, которые разбирают модули: ссылки `vless://`, `phobos://` и прочие.

/// `+` stays `+`: keys in links are base64.
pub fn percent_decode(text: &str) -> String {
    let hex = |b: &u8| char::from(*b).to_digit(16);
    let mut bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    while let Some((&first, mut tail)) = bytes.split_first() {
        let mut byte = first;
        if first == b'%'
            && let [hi, lo, after @ ..] = tail
            && let (Some(hi), Some(lo)) = (hex(hi), hex(lo))
        {
            byte = (hi * 16 + lo) as u8;
            tail = after;
        }
        out.push(byte);
        bytes = tail;
    }
    String::from_utf8_lossy(&out).into_owned()
}
