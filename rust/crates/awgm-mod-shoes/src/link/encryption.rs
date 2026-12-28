//! VLESS' own encryption: `mlkem768x25519plus.<mode>.<0rtt|1rtt>.[padding.]<keys>`.
//! shoes reads it while loading its configuration, so every part is checked here.

use base64::Engine;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;

pub(super) const PREFIX: &str = "mlkem768x25519plus.";
const MLKEM_KEY: usize = 1184;
/// What follows ML-KEM's coefficients in its key.
const MLKEM_SEED: usize = 32;

/// The points X25519 gives the same answer for whatever the secret, lowest
/// byte first and without the top bit; shoes refuses them.
const WEAK: [&str; 7] = [
    "0000000000000000000000000000000000000000000000000000000000000000",
    "0100000000000000000000000000000000000000000000000000000000000000",
    "e0eb7a7c3b41b8ae1656e3faf19fc46ada098deb9c32b1fd866205165f49b800",
    "5f9c95bca3508c24b1d0b1559c83ef5b04445cc4581c8e86d8224eddd09f1157",
    "ecffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    "edffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
    "eeffffffffffffffffffffffffffffffffffffffffffffffffffffffffffff7f",
];

pub(super) fn sound(text: &str) -> bool {
    let Some(rest) = text.strip_prefix(PREFIX) else { return false };
    let parts: Vec<&str> = rest.split('.').collect();
    let [mode, rtt, rest @ ..] = parts.as_slice() else { return false };
    // Padding is told from keys by its length.
    let keys = rest.iter().position(|p| p.len() >= 20).unwrap_or(rest.len());
    let (paddings, keys) = rest.split_at(keys);
    ["native", "xorpub", "random"].contains(mode)
        && ["0rtt", "1rtt"].contains(rtt)
        && padding(paddings).is_some()
        && !keys.is_empty()
        && keys.iter().all(|k| key(k))
}

/// `probability-from-to` by turns of bytes and of milliseconds.
fn padding(items: &[&str]) -> Option<()> {
    let mut sums = [0u32; 2];
    for (i, item) in items.iter().enumerate() {
        let numbers: Option<Vec<u32>> = item
            .split('-')
            .map(|n| n.bytes().all(|b| b.is_ascii_digit()).then(|| n.parse().ok())?)
            .collect();
        let [chance, from, to] = numbers?[..] else { return None };
        if chance > 100 || from > to || (i == 0 && (chance != 100 || from < 35)) {
            return None;
        }
        sums[i % 2] = sums[i % 2].checked_add(to)?;
    }
    (sums[0] <= 65553 && sums[1] <= 30000).then_some(())
}

fn key(text: &str) -> bool {
    let Ok(mut key) = URL_SAFE_NO_PAD.decode(text) else { return false };
    match key.len() {
        32 => {
            key[31] &= 0x7f;
            let hex: String = key.iter().map(|b| format!("{b:02x}")).collect();
            !WEAK.contains(&hex.as_str())
        }
        // Two 12-bit coefficients in three bytes, each below the modulus.
        MLKEM_KEY => key[..MLKEM_KEY - MLKEM_SEED].chunks_exact(3).all(|c| {
            let (a, b, c) = (u16::from(c[0]), u16::from(c[1]), u16::from(c[2]));
            (a | (b & 0xf) << 8) < 3329 && (b >> 4 | c << 4) < 3329
        }),
        _ => false,
    }
}
