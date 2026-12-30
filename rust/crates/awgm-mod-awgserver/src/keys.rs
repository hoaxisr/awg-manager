//! Ключи сервера и клиентов (B10, B17). Случайность — параметром: на роутере `/dev/urandom`.

use std::io::{self, Read};

use awgm_proto::keys;

fn bytes(random: &mut impl Read) -> io::Result<[u8; 32]> {
    let mut b = [0; 32];
    random.read_exact(&mut b)?;
    Ok(b)
}

/// `<префикс>-` и 32 случайных бита: id, которого ещё нет (B2).
pub fn id(prefix: &str, random: &mut impl Read, taken: impl Fn(&str) -> bool) -> io::Result<String> {
    loop {
        let mut bits = [0; 4];
        random.read_exact(&mut bits)?;
        let id = format!("{prefix}-{:08x}", u32::from_le_bytes(bits));
        if !taken(&id) {
            return Ok(id);
        }
    }
}

/// PSK и ключ защиты заголовков: 32 случайных байта в base64.
pub fn secret(random: &mut impl Read) -> io::Result<String> {
    bytes(random).map(|b| keys::base64(&b))
}

/// (закрытый, открытый) в base64.
pub fn pair(random: &mut impl Read) -> io::Result<(String, String)> {
    bytes(random).map(keys::keypair)
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутации: открытый ключ не от закрытого; короткое чтение принято (`read` вместо `read_exact`): красный.
    #[test]
    fn keys_b10_from_the_given_random() {
        let input: Vec<u8> = (0..64).collect();
        let mut random = input.as_slice();
        let (private, public) = pair(&mut random).expect("32 байта есть");
        let used: [u8; 32] = std::array::from_fn(|i| i as u8);
        assert_eq!(keys::key_bytes(&private), Some(used));
        assert_eq!(keys::key_bytes(&public), Some(keys::public_key(used)));
        assert_eq!(keys::key_bytes(&secret(&mut random).expect("ещё 32")), Some(std::array::from_fn(|i| 32 + i as u8)));
        assert!(pair(&mut &input[..31]).is_err());
    }
}
