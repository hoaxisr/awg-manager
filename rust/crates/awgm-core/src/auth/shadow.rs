//! Вход паролем Entware: `/opt/etc/shadow`, затем `/opt/etc/passwd` (B1, B3). Код синхронный:
//! счёт занимает поток на сотни миллисекунд, на рантайме его не звать.

use std::hint::black_box;
use std::io::ErrorKind;
use std::path::PathBuf;

use md5::Md5;
use sha_crypt::{Params, sha256_crypt, sha512_crypt};
use subtle::ConstantTimeEq;
use zeroize::Zeroizing;

use super::hash;

/// Базы учёток. На роутере — `/opt/etc/shadow` и `/opt/etc/passwd`.
pub struct ShadowFiles {
    pub shadow: PathBuf,
    pub passwd: PathBuf,
}

#[derive(Debug, PartialEq, Eq)]
pub enum Checked {
    Ok,
    /// Нет логина, учётка заперта, схема неизвестна, пароль неверен — снаружи неразличимо.
    Rejected,
    /// Пароль верен, но это заводской пароль Entware.
    Weak,
    /// Проверять не по чему: нет ни одной базы или `shadow` есть, но не читается.
    Unavailable,
}

/// Для холостого счёта: `$6$` с 5000 кругов. Результат отбрасывается, войти по нему нельзя.
const DUMMY: &str = "$6$saltstring$svn8UoSVapNtMuq1ukKS4tPQd8iKwSMHWjl/O817G3uBnIFNjnQJuesI68u4OTLiBFdcbYEdFCoEOfaS35inz1";

/// Пароль, с которым Entware ставится: с ним в панель не пускаем.
const WEAK: &[u8] = b"keenetic";

/// Есть по чему проверять: иначе `check` ответит `Unavailable`.
#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 8"))]
pub fn available(f: &ShadowFiles) -> bool {
    !read(f).is_empty()
}

/// Порядок — как у libc: запись в `shadow` есть — решает она, даже замок; нет записи или файла —
/// `passwd`. Любой отказ стоит одного счёта: быстрый ответ выдал бы, какие логины есть.
pub fn check(f: &ShadowFiles, login: &str, password: &[u8]) -> Checked {
    let files = read(f);
    if files.is_empty() {
        return Checked::Unavailable;
    }
    // Замок (`!…`, `*`), `x` и пустое поле — не хэши: схемы у них нет, `crypt` даст `None`.
    let hash = files.iter().find_map(|data| hash_field(data, login)).unwrap_or_default();
    let Some(got) = crypt(password, hash).map(Zeroizing::new) else {
        if let Some(scheme) = foreign_scheme(hash) {
            crate::log::warn(format_args!(
                "вход: схема хэша пароля Entware не поддерживается: {scheme}; задайте пароль заново командой passwd"
            ));
        }
        // black_box: иначе компилятор вправе выбросить счёт, результат которого не нужен.
        black_box(crypt(password, DUMMY));
        return Checked::Rejected;
    };
    if !bool::from(got.as_bytes().ct_eq(hash.as_bytes())) {
        return Checked::Rejected;
    }
    // После сверки: неверному паролю слабость не раскрывается. Хэш DES (единственный без `$`) от
    // заводского пароля подходит и паролям длиннее: сравнивается то, что видит DES.
    let weak = if hash.starts_with('$') { password.ct_eq(WEAK) } else { des_key(password).ct_eq(&*des_key(WEAK)) };
    if weak.into() { Checked::Weak } else { Checked::Ok }
}

/// Базы в порядке опроса. `shadow` есть, но не читается — пусто: по одному `passwd` не видно, заперта
/// ли учётка.
fn read(f: &ShadowFiles) -> Vec<Zeroizing<Vec<u8>>> {
    let shadow = match std::fs::read(&f.shadow) {
        Err(e) if e.kind() != ErrorKind::NotFound => return Vec::new(),
        r => r.ok(),
    };
    shadow.into_iter().chain(std::fs::read(&f.passwd).ok()).map(Zeroizing::new).collect()
}

/// Второе поле записи `login`; не UTF-8 — пустое: запись есть, но войти по ней нельзя.
fn hash_field<'a>(data: &'a [u8], login: &str) -> Option<&'a str> {
    data.split(|b| *b == b'\n').filter(|line| !line.starts_with(b"#")).find_map(|line| {
        let mut fields = line.split(|b| *b == b':');
        (fields.next() == Some(login.as_bytes())).then(|| fields.next())?.map(|h| str::from_utf8(h).unwrap_or_default())
    })
}

/// Название схемы хэша, который `crypt` не взял, — только из этого списка: ничего из самой записи в журнал
/// не попадёт. Не хэш (замок, `x`, пустое поле) — `None`.
fn foreign_scheme(hash: &str) -> Option<&'static str> {
    Some(match hash.strip_prefix('$')?.split_once('$').map(|(id, _)| id) {
        Some("y") => "$y$ (yescrypt)",
        Some("7") => "$7$ (scrypt)",
        Some("2a" | "2b" | "2y") => "bcrypt",
        Some("1" | "5" | "6") => "запись повреждена",
        _ => "неизвестная",
    })
}

/// Строка crypt(3) пароля со схемой, солью и кругами из `hash`: `$1$`, `$5$`, `$6$`, DES.
/// Иная схема или негодная запись — `None`, счёта нет.
fn crypt(password: &[u8], hash: &str) -> Option<String> {
    let out = match hash.get(..3) {
        Some("$1$") => md5_crypt(password, salt(&hash[3..], 8)?),
        Some(id @ ("$5$" | "$6$")) => sha_crypt(password, id, &hash[3..])?,
        _ => des_crypt(password, hash)?,
    };
    #[cfg(test)]
    tests::COUNTED.with_borrow_mut(|c| c.push(hash.to_owned()));
    Some(out)
}

/// Соль — до `$`; длиннее `max` — обрезается, как в crypt(3).
fn salt(rest: &str, max: usize) -> Option<&str> {
    let (salt, _) = rest.split_once('$')?;
    salt.get(..max.min(salt.len()))
}

/// Число кругов; вне пределов — зажимается, как в спецификации SHA-crypt.
fn rounds(n: &str) -> Option<u32> {
    Some(n.parse::<u64>().ok()?.clamp(Params::ROUNDS_MIN.into(), Params::ROUNDS_MAX.into()) as u32)
}

fn sha_crypt(password: &[u8], id: &str, rest: &str) -> Option<String> {
    let (params, shown, rest) = match rest.strip_prefix("rounds=") {
        Some(r) => {
            let (n, rest) = r.split_once('$')?;
            let n = rounds(n)?;
            (Params::new(n).ok()?, format!("rounds={n}$"), rest)
        }
        None => (Params::RECOMMENDED, String::new(), rest),
    };
    let salt = salt(rest, 16)?;
    let mut out = format!("{id}{shown}{salt}$");
    if id == "$5$" {
        let d = Zeroizing::new(sha256_crypt(password, salt.as_bytes(), params));
        put_sha(&mut out, &*d, 10, 2);
        put(&mut out, [0, d[31], d[30]], 3);
    } else {
        let d = Zeroizing::new(sha512_crypt(password, salt.as_bytes(), params));
        put_sha(&mut out, &*d, 21, 1);
        put(&mut out, [0, 0, d[63]], 2);
    }
    Some(out)
}

/// Алфавит crypt(3) — не base64 из RFC 4648.
const ITOA64: &[u8; 64] = b"./0123456789ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz";

/// Три байта — `n` знаков, младшие шесть бит первыми.
fn put(out: &mut String, [a, b, c]: [u8; 3], n: usize) {
    let w = u32::from_be_bytes([0, a, b, c]);
    out.extend((0..n).map(|i| char::from(ITOA64[(w >> (6 * i) & 0x3f) as usize])));
}

/// Тройки SHA-crypt: байты через `step`, каждая следующая тройка сдвинута по кругу ещё на `turn`.
fn put_sha(out: &mut String, d: &[u8], step: usize, turn: usize) {
    for i in 0..step {
        let mut t = [d[i], d[i + step], d[i + 2 * step]];
        t.rotate_left(i * turn % 3);
        put(out, t, 4);
    }
}

const MD5_ORDER: [[usize; 3]; 5] = [[0, 6, 12], [1, 7, 13], [2, 8, 14], [3, 9, 15], [4, 10, 5]];

/// MD5-crypt Поула-Хеннинга Кампа.
fn md5_crypt(password: &[u8], salt: &str) -> String {
    let s = salt.as_bytes();
    let alt = hash::<Md5, 16>(&[password, s, password]);
    let mut parts = vec![password, b"$1$", s];
    parts.extend(password.chunks(16).map(|part| &alt[..part.len()]));
    let mut n = password.len();
    while n > 0 {
        parts.push(if n & 1 != 0 { &[0] } else { &password[..1] });
        n >>= 1;
    }
    let mut d = hash::<Md5, 16>(&parts);
    for i in 0..1000 {
        let (first, last) = if i & 1 != 0 { (password, &d[..]) } else { (&d[..], password) };
        let salt = if i % 3 != 0 { s } else { &[] };
        let middle = if i % 7 != 0 { password } else { &[] };
        d = hash::<Md5, 16>(&[first, salt, middle, last]);
    }
    let mut out = format!("$1${salt}$");
    for t in MD5_ORDER {
        put(&mut out, t.map(|i| d[i]), 4);
    }
    put(&mut out, [0, 0, d[11]], 2);
    out
}

// Таблицы DES — FIPS 46-3, биты с 1 от старшего.
const DES_FP: [u8; 64] = [
    40, 8, 48, 16, 56, 24, 64, 32, 39, 7, 47, 15, 55, 23, 63, 31, //
    38, 6, 46, 14, 54, 22, 62, 30, 37, 5, 45, 13, 53, 21, 61, 29, //
    36, 4, 44, 12, 52, 20, 60, 28, 35, 3, 43, 11, 51, 19, 59, 27, //
    34, 2, 42, 10, 50, 18, 58, 26, 33, 1, 41, 9, 49, 17, 57, 25,
];
const DES_P: [u8; 32] = [
    16, 7, 20, 21, 29, 12, 28, 17, 1, 15, 23, 26, 5, 18, 31, 10, //
    2, 8, 24, 14, 32, 27, 3, 9, 19, 13, 30, 6, 22, 11, 4, 25,
];
const DES_PC1: [u8; 56] = [
    57, 49, 41, 33, 25, 17, 9, 1, 58, 50, 42, 34, 26, 18, //
    10, 2, 59, 51, 43, 35, 27, 19, 11, 3, 60, 52, 44, 36, //
    63, 55, 47, 39, 31, 23, 15, 7, 62, 54, 46, 38, 30, 22, //
    14, 6, 61, 53, 45, 37, 29, 21, 13, 5, 28, 20, 12, 4,
];
const DES_PC2: [u8; 48] = [
    14, 17, 11, 24, 1, 5, 3, 28, 15, 6, 21, 10, 23, 19, 12, 4, //
    26, 8, 16, 7, 27, 20, 13, 2, 41, 52, 31, 37, 47, 55, 30, 40, //
    51, 45, 33, 48, 44, 49, 39, 56, 34, 53, 46, 42, 50, 36, 29, 32,
];
const DES_SBOX: [[u8; 64]; 8] = [
    [
        14, 4, 13, 1, 2, 15, 11, 8, 3, 10, 6, 12, 5, 9, 0, 7,
        0, 15, 7, 4, 14, 2, 13, 1, 10, 6, 12, 11, 9, 5, 3, 8,
        4, 1, 14, 8, 13, 6, 2, 11, 15, 12, 9, 7, 3, 10, 5, 0,
        15, 12, 8, 2, 4, 9, 1, 7, 5, 11, 3, 14, 10, 0, 6, 13,
    ],
    [
        15, 1, 8, 14, 6, 11, 3, 4, 9, 7, 2, 13, 12, 0, 5, 10,
        3, 13, 4, 7, 15, 2, 8, 14, 12, 0, 1, 10, 6, 9, 11, 5,
        0, 14, 7, 11, 10, 4, 13, 1, 5, 8, 12, 6, 9, 3, 2, 15,
        13, 8, 10, 1, 3, 15, 4, 2, 11, 6, 7, 12, 0, 5, 14, 9,
    ],
    [
        10, 0, 9, 14, 6, 3, 15, 5, 1, 13, 12, 7, 11, 4, 2, 8,
        13, 7, 0, 9, 3, 4, 6, 10, 2, 8, 5, 14, 12, 11, 15, 1,
        13, 6, 4, 9, 8, 15, 3, 0, 11, 1, 2, 12, 5, 10, 14, 7,
        1, 10, 13, 0, 6, 9, 8, 7, 4, 15, 14, 3, 11, 5, 2, 12,
    ],
    [
        7, 13, 14, 3, 0, 6, 9, 10, 1, 2, 8, 5, 11, 12, 4, 15,
        13, 8, 11, 5, 6, 15, 0, 3, 4, 7, 2, 12, 1, 10, 14, 9,
        10, 6, 9, 0, 12, 11, 7, 13, 15, 1, 3, 14, 5, 2, 8, 4,
        3, 15, 0, 6, 10, 1, 13, 8, 9, 4, 5, 11, 12, 7, 2, 14,
    ],
    [
        2, 12, 4, 1, 7, 10, 11, 6, 8, 5, 3, 15, 13, 0, 14, 9,
        14, 11, 2, 12, 4, 7, 13, 1, 5, 0, 15, 10, 3, 9, 8, 6,
        4, 2, 1, 11, 10, 13, 7, 8, 15, 9, 12, 5, 6, 3, 0, 14,
        11, 8, 12, 7, 1, 14, 2, 13, 6, 15, 0, 9, 10, 4, 5, 3,
    ],
    [
        12, 1, 10, 15, 9, 2, 6, 8, 0, 13, 3, 4, 14, 7, 5, 11,
        10, 15, 4, 2, 7, 12, 9, 5, 6, 1, 13, 14, 0, 11, 3, 8,
        9, 14, 15, 5, 2, 8, 12, 3, 7, 0, 4, 10, 1, 13, 11, 6,
        4, 3, 2, 12, 9, 5, 15, 10, 11, 14, 1, 7, 6, 0, 8, 13,
    ],
    [
        4, 11, 2, 14, 15, 0, 8, 13, 3, 12, 9, 7, 5, 10, 6, 1,
        13, 0, 11, 7, 4, 9, 1, 10, 14, 3, 5, 12, 2, 15, 8, 6,
        1, 4, 11, 13, 12, 3, 7, 14, 10, 15, 6, 8, 0, 5, 9, 2,
        6, 11, 13, 8, 1, 4, 10, 7, 9, 5, 0, 15, 14, 2, 3, 12,
    ],
    [
        13, 2, 8, 4, 6, 15, 11, 1, 10, 9, 3, 14, 5, 0, 12, 7,
        1, 15, 13, 8, 10, 3, 7, 4, 12, 5, 6, 11, 0, 14, 9, 2,
        7, 11, 4, 1, 9, 12, 14, 2, 0, 6, 10, 13, 15, 3, 5, 8,
        2, 1, 14, 7, 4, 10, 8, 13, 15, 12, 9, 0, 3, 5, 6, 11,
    ],
];

/// Бит `i` результата (от старшего) — бит `table[i]` числа шириной `width`.
fn permute(src: u64, table: &[u8], width: u8) -> u64 {
    table.iter().fold(0, |out, b| (out << 1) | ((src >> (width - b)) & 1))
}

/// Ключ DES: младшие 7 бит первых 8 байт пароля.
fn des_key(password: &[u8]) -> Zeroizing<u64> {
    Zeroizing::new((0..8).fold(0, |k, i| (k << 8) | u64::from(password.get(i).map_or(0, |b| b << 1))))
}

/// DES-crypt(3): 13 знаков, два первых — соль; она переставляет входы таблицы расширения,
/// поэтому готовый DES не годится.
fn des_crypt(password: &[u8], hash: &str) -> Option<String> {
    let bits = |c: &u8| ITOA64.iter().position(|x| x == c);
    let h = hash.as_bytes();
    if h.len() != 13 || !h.iter().all(|c| bits(c).is_some()) {
        return None;
    }
    let salt = bits(&h[0])? | (bits(&h[1])? << 6);
    // Таблица расширения (32 → 48): шестёрки соседних битов с шагом 4.
    let mut e: [u8; 48] = std::array::from_fn(|i| ((i / 6 * 4 + i % 6 + 31) % 32 + 1) as u8);
    for i in (0..12).filter(|i| (salt >> i) & 1 != 0) {
        e.swap(i, i + 24);
    }
    let cd = permute(*des_key(password), &DES_PC1, 64);
    let mut cd = Zeroizing::new([cd >> 28, cd & 0xfff_ffff]);
    let keys = Zeroizing::new(std::array::from_fn::<u64, 16, _>(|i| {
        let s = if matches!(i, 0 | 1 | 8 | 15) { 1 } else { 2 };
        *cd = cd.map(|x| ((x << s) | (x >> (28 - s))) & 0xfff_ffff);
        permute((cd[0] << 28) | cd[1], &DES_PC2, 56)
    }));
    // 25 шифрований нулевого блока. Начальная перестановка нуля — ноль, а между шифрованиями
    // она и конечная взаимно обратны: остаётся одна конечная после последнего.
    let (mut l, mut r) = (0, 0);
    for _ in 0..25 {
        for k in keys.iter() {
            let x = permute(r, &e, 32) ^ k;
            let f = DES_SBOX.iter().enumerate().fold(0, |f, (n, table)| {
                let six = (x >> (42 - 6 * n)) & 0x3f;
                let at = (six & 0x20) | ((six & 1) << 4) | ((six >> 1) & 0xf);
                (f << 4) | u64::from(table[at as usize])
            });
            (l, r) = (r, l ^ permute(f, &DES_P, 32));
        }
        (l, r) = (r, l);
    }
    let block = permute((l << 32) | r, &DES_FP, 64);
    let mut out = hash[..2].to_owned();
    // 64 бита по шесть от старших; последнему знаку не хватает двух — нули.
    out.extend((0..11).map(|i| {
        let six = if i < 10 { block >> (58 - 6 * i) } else { block << 2 };
        char::from(ITOA64[(six & 0x3f) as usize])
    }));
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::wiped;
    use awgm_devkit::TmpDir;
    use std::cell::RefCell;

    thread_local! {
        /// Хэши, по которым счёт состоялся, — по порядку.
        pub(super) static COUNTED: RefCell<Vec<String>> = const { RefCell::new(Vec::new()) };
    }

    fn counted(run: impl FnOnce() -> Checked) -> (Checked, Vec<String>) {
        COUNTED.take();
        (run(), COUNTED.take())
    }

    /// `None` — файла нет.
    fn files(d: &TmpDir, shadow: Option<&str>, passwd: Option<&str>) -> ShadowFiles {
        let f = ShadowFiles { shadow: d.join("shadow"), passwd: d.join("passwd") };
        for (path, text) in [(&f.shadow, shadow), (&f.passwd, passwd)] {
            let _ = std::fs::remove_file(path);
            if let Some(t) = text {
                std::fs::write(path, t).unwrap();
            }
        }
        f
    }

    const HORSE: &[u8] = b"correct horse";
    const HORSE_6: &str = "$6$saltstring$.r0X7ub5wGR2v4Xz7svCIozfnlorFh19V89t8KC9Umd81uGhFgsyTRNyzQDXDIm17fFcR9z3z7oBNdsyYBbtm/";
    const HORSE_5: &str = "$5$saltstring$vc6YOOogU4kWVvwga8e9zTFgKcy4tb5LaPxIiPJzqEC";
    const HORSE_1: &str = "$1$saltstr$xCG7.tBSa9CJbD9lBlLuj.";
    const KEENETIC_DES: &str = "Nrzc8yOSz4klA";
    const DES_12345: &str = "n3ir9fmvQaZ9k";

    // Мутации: снять feature `zeroize` у `sha2` — её состояния держат пароль внутри `sha-crypt`; ключ DES без
    // `Zeroizing` → не собирается.
    #[test]
    fn shadow_secrets_are_wiped() {
        wiped(&<sha2::Sha512 as sha2::Digest>::new());
        wiped(&<sha2::Sha256 as sha2::Digest>::new());
        wiped(&des_key(HORSE));
    }

    // B1. `openssl passwd`; длинные пароли, `rounds=1400` и пустой — векторы Go-версии (спецификация
    // SHA-crypt и glibc); DES — glibc. Мутации: переставить два индекса в `MD5_ORDER`; не менять
    // таблицу расширения DES по соли — красный.
    #[test]
    fn crypt_known_vectors() {
        let long = b"a very much longer text to encrypt.  This one even stretches over morethan one line.";
        let vectors: &[(&[u8], &str)] = &[
            (HORSE, HORSE_6),
            (HORSE, HORSE_5),
            (HORSE, HORSE_1),
            (HORSE, "$6$rounds=5011$saltstring$zB0vZWJxAEMOBIJjrsbu1pCz.9eQISYYl.56I6lmONc0MehVYwsaBDvO5BcoHpZCRZvtb7zCyGWj.Rw2UqzwT1"),
            (HORSE, "$5$rounds=5011$saltstring$B5S6iU6Nnfkuq.kAXz5wonjGsxsm0dfkFjgPSJa.8m4"),
            (b"password", "$1$saltsalt$qjXMvbEw8oaL.CzflDtaK/"),
            (long, "$6$rounds=1400$anotherlongsalts$POfYwTEok97VWcjxIiSOjiykti.o/pQs.wPvMxQ6Fm7I6IoYN3CmLs66x9t0oSwbtEW7o7UmJEiDwGqd8p4ur1"),
            (long, "$5$rounds=1400$anotherlongsalts$Rx.j8H.h8HjEDGomFU8bDkXm3XIUnzyxf12oP84Bnq1"),
            (b"a longer password string for md5-crypt testing", "$1$12345678$d9PFCeI1XzHDb4bFKZYKm/"),
            (b"", "$1$$qRPK7m23GJusamGpoGLby/"),
            (b"keenetic", KEENETIC_DES),
            (b"12345", DES_12345),
            (b"", "ISjxqTXrvELTA"),
            ("тест".as_bytes(), "ozwp6kznTMyGE"),
            // DES берёт первые 8 байт, как glibc.
            (b"keeneticEXTRA", KEENETIC_DES),
        ];
        for (password, hash) in vectors {
            assert_eq!(crypt(password, hash).as_deref(), Some(*hash));
        }
        // Холостой счёт — полноценный `$6$`: 5000 кругов.
        assert_eq!(crypt(b"Hello world!", DUMMY).as_deref(), Some(DUMMY));
    }

    // Соль длиннее предела обрезается; число кругов зажимается, а не отвергается.
    #[test]
    fn crypt_clamps_salt_and_rounds() {
        let cut = "$6$toolongsaltstrin$iGlL7EUUfzNQx59x3ydJZ.zXPMUu1dOynSEl/vcNhLlas77qD0DzRswhhB6LdrXTz250at0syAfUXra.XrxAI1";
        assert_eq!(crypt(b"Hello world!", "$6$toolongsaltstringXX$").as_deref(), Some(cut));
        assert_eq!(crypt(b"password", "$1$saltsaltXX$").as_deref(), Some("$1$saltsalt$qjXMvbEw8oaL.CzflDtaK/"));
        let low = "$5$rounds=1000$roundstoolow$yfvwcWrQ8l/K0DAWyuPMDNHpIVlTQebY9l/gL972bIC";
        assert_eq!(crypt(b"the minimum number is still observed", "$5$rounds=10$roundstoolow$").as_deref(), Some(low));
        // Верхний предел — без счёта: миллиард кругов идёт часами.
        assert_eq!([rounds("999"), rounds("1000"), rounds("999999999"), rounds("9999999990")], [
            Some(1000),
            Some(1000),
            Some(999_999_999),
            Some(999_999_999)
        ]);
    }

    // Чужая схема и негодная запись — `None`, без счёта и без паники.
    #[test]
    fn crypt_unknown_or_malformed_is_none() {
        COUNTED.take();
        for hash in [
            "", "x", "*", "!", "$", "$1$", "$5$saltonly", "$6$saltonly", "$1$saltonly", "$6$", "$5$rounds=5000", "$5$rounds=abc$salt$h",
            "$5$rounds=99999999999999999999$salt$h", "$5$rounds=-5$salt$h", "$y$j9T$salt$hash", "$2b$10$N9qo8uLOickgx2ZMRZoMye",
            "Nrzc8yOSz4kl!", "Nrzc8yOSz4klAA", "$6$xаааааааа$h", "яяяяяя1",
        ] {
            assert_eq!(crypt(b"whatever", hash), None, "{hash}");
        }
        assert_eq!(COUNTED.take(), [""; 0]);
    }

    // B1.
    #[test]
    fn shadow_accepts_each_scheme() {
        let d = TmpDir::new("shadow-schemes");
        let text = format!("one:{HORSE_1}:19000:0:99999:7:::\nfive:{HORSE_5}:19000::::::\nsix:{HORSE_6}:19000::::::\ndes:{DES_12345}:19000::::::\n");
        let f = files(&d, Some(&text), None);
        for (login, password) in [("one", HORSE), ("five", HORSE), ("six", HORSE), ("des", b"12345")] {
            assert_eq!(check(&f, login, password), Checked::Ok, "{login}");
            assert_eq!(check(&f, login, &[password, b"6"].concat()), Checked::Rejected, "{login}");
        }
    }

    // B1. Мутация: порядок файлов → красный.
    #[test]
    fn shadow_falls_back_to_passwd() {
        let d = TmpDir::new("shadow-passwd");
        let passwd = format!("root:{HORSE_5}:0:0::/:/bin/sh\n");
        assert_eq!(check(&files(&d, None, Some(&passwd)), "root", HORSE), Checked::Ok);
        // В shadow другой логин — запись берётся из passwd.
        let other = format!("admin:{DES_12345}:19000::::::\n");
        assert_eq!(check(&files(&d, Some(&other), Some(&passwd)), "root", HORSE), Checked::Ok);
        // В shadow другой хэш того же логина — решает он.
        let f = files(&d, Some(&format!("root:{DES_12345}:19000::::::\n")), Some(&passwd));
        assert_eq!(check(&f, "root", HORSE), Checked::Rejected);
        assert_eq!(check(&f, "root", b"12345"), Checked::Ok);
    }

    // Go: `TestEntwareVerify_ShadowLockWinsOverPasswd`. Мутация: замок в shadow пропускается, как
    // отсутствие записи → красный.
    #[test]
    fn shadow_lock_wins_over_passwd() {
        let d = TmpDir::new("shadow-lock");
        let passwd = format!("root:{HORSE_5}:0:0::/:/bin/sh\n");
        for lock in ["!", "*", "", "x", &format!("!{HORSE_5}")] {
            let f = files(&d, Some(&format!("root:{lock}:19000::::::\n")), Some(&passwd));
            assert_eq!(check(&f, "root", HORSE), Checked::Rejected, "{lock}");
        }
        // Поле не UTF-8 — тоже запись.
        std::fs::write(d.join("shadow"), b"root:\xff:19000::::::\n").unwrap();
        let f = ShadowFiles { shadow: d.join("shadow"), passwd: d.join("passwd") };
        assert_eq!(check(&f, "root", HORSE), Checked::Rejected);
    }

    // B3: по времени ответа не узнать, есть ли логин. Мутация: ранний возврат для `*` → красный.
    #[test]
    fn shadow_every_refusal_costs_one_kdf() {
        let d = TmpDir::new("shadow-kdf");
        let text = format!(
            "star:*:1::::::\nlocked:!{HORSE_6}:1::::::\nempty::1::::::\nx:x:1::::::\nyes:$y$j9T$salt$hash:1::::::\nbroken:$6$:1::::::\nroot:{HORSE_6}:1::::::\n"
        );
        let f = files(&d, Some(&text), None);
        for login in ["ghost", "star", "locked", "empty", "x", "yes", "broken"] {
            assert_eq!(counted(|| check(&f, login, HORSE)), (Checked::Rejected, vec![DUMMY.to_owned()]), "{login}");
        }
        assert_eq!(counted(|| check(&f, "root", b"wrong")), (Checked::Rejected, vec![HORSE_6.to_owned()]));
        // Без shadow отвечает passwd: `x` — хэша нет нигде, это отказ, а не «недоступно».
        let f = files(&d, None, Some("root:x:0:0::/:/bin/sh\n"));
        for login in ["root", "ghost"] {
            assert_eq!(counted(|| check(&f, login, b"x")), (Checked::Rejected, vec![DUMMY.to_owned()]), "{login}");
        }
        // Пароль, к которому подходит DUMMY, войти не помогает.
        assert_eq!(check(&f, "ghost", b"Hello world!"), Checked::Rejected);
    }

    // Чужая схема — строка W: владелец видит, что пароль надо задать заново. Хэша, соли и логина в ней
    // нет; замок и прочие отказы строки не дают. Мутации: строка с хэшем; строка и на замок → красный.
    #[test]
    fn shadow_unsupported_scheme_is_logged_without_secrets() {
        let d = TmpDir::new("shadow-scheme");
        let locked = format!("!{HORSE_6}");
        let want = |scheme: &str| vec![format!("W вход: схема хэша пароля Entware не поддерживается: {scheme}; задайте пароль заново командой passwd")];
        for (hash, lines) in [
            ("$y$j9T$SALTsalt$HASHhash", want("$y$ (yescrypt)")),
            ("$7$CU..../....SALTsalt$HASHhash", want("$7$ (scrypt)")),
            ("$2b$10$SALTsaltHASHhash", want("bcrypt")),
            ("$SALTsalt$HASHhash", want("неизвестная")),
            ("$HASHhash", want("неизвестная")),
            ("$6$SALTsaltHASHhash", want("запись повреждена")),
            (&locked, vec![]),
            ("*", vec![]),
            ("x", vec![]),
            (HORSE_6, vec![]),
        ] {
            let f = files(&d, Some(&format!("somebody:{hash}:1::::::\n")), None);
            crate::log::take_lines();
            assert_eq!(check(&f, "somebody", b"wrong"), Checked::Rejected, "{hash}");
            assert_eq!(crate::log::take_lines(), lines, "{hash}");
        }
    }

    // B4: нет ни одной базы — «недоступно», счёта нет.
    #[test]
    fn shadow_unavailable_when_no_files() {
        let d = TmpDir::new("shadow-none");
        let f = files(&d, None, None);
        assert_eq!(counted(|| check(&f, "root", HORSE)), (Checked::Unavailable, vec![]));
        assert!(!available(&f));
        assert!(available(&files(&d, Some(""), None)));
        assert!(available(&files(&d, None, Some(""))));
    }

    // `shadow` есть, но не читается: замок в нём не виден, `passwd` не спрашивается. Мутация: любая
    // ошибка чтения — как отсутствие файла → красный.
    #[test]
    fn shadow_unreadable_is_unavailable() {
        let d = TmpDir::new("shadow-unreadable");
        let f = files(&d, None, Some(&format!("root:{HORSE_5}:0:0::/:/bin/sh\n")));
        std::fs::create_dir(&f.shadow).unwrap();
        assert_eq!(counted(|| check(&f, "root", HORSE)), (Checked::Unavailable, vec![]));
        assert!(!available(&f));
        // Не читается passwd: shadow отвечает и без него.
        let d = TmpDir::new("passwd-unreadable");
        let f = files(&d, Some(&format!("root:{HORSE_5}:1::::::\n")), None);
        std::fs::create_dir(&f.passwd).unwrap();
        assert_eq!(check(&f, "root", HORSE), Checked::Ok);
        assert_eq!(counted(|| check(&f, "ghost", HORSE)), (Checked::Rejected, vec![DUMMY.to_owned()]));
        assert!(available(&f));
        // Ни одной базы не прочесть.
        std::fs::remove_file(&f.shadow).unwrap();
        assert_eq!(counted(|| check(&f, "root", HORSE)), (Checked::Unavailable, vec![]));
        assert!(!available(&f));
    }

    // B3. Мутации: слабость проверяется до сверки; для DES — точное равенство; первые 8 байт — для
    // любой схемы → красный.
    #[test]
    fn shadow_weak_only_after_match() {
        let d = TmpDir::new("shadow-weak");
        let sha = "$6$saltstring$d7cb/zdQLfbyOOFTlkEXCHtGvb5P/tdWDbTvlZTkKNjpAg2P54ECKdLlTHj70A8z.tHAiEGZvtGsmvE3wBxwP0";
        let longer = "$5$saltstring$UXkXco5SMvOrSVccpi4sLahmgCEI1aylgCJNGlfieJ1";
        let f = files(&d, Some(&format!("root:{KEENETIC_DES}:1::::::\nsix:{sha}:1::::::\nfive:{longer}:1::::::\nadmin:{HORSE_6}:1::::::\n")), None);
        assert_eq!(check(&f, "root", WEAK), Checked::Weak);
        assert_eq!(check(&f, "six", WEAK), Checked::Weak);
        // DES видит 7 бит первых 8 байт: к его хэшу заводского пароля подходят и эти.
        for same in ["keenetic1", "keeneticEXTRA", "keeneti㐀"] {
            assert_eq!(check(&f, "root", same.as_bytes()), Checked::Weak, "{same}");
        }
        assert_eq!(check(&f, "six", b"keenetic1"), Checked::Rejected);
        // Прочие схемы берут пароль целиком: `keenetic1` — другой пароль.
        assert_eq!(check(&f, "five", b"keenetic1"), Checked::Ok);
        assert_eq!(check(&f, "admin", WEAK), Checked::Rejected);
        assert_eq!(check(&f, "ghost", WEAK), Checked::Rejected);
    }

    // Мусорные строки не подходят ни к какому логину и не мешают найти запись ниже.
    #[test]
    fn shadow_malformed_lines_skipped() {
        let d = TmpDir::new("shadow-lines");
        let text = format!(
            "\r\n\nnocolon\nnocolon2\r\n#off:{HORSE_1}:1::::::\ncr:{HORSE_1}\r\nadmin:{HORSE_1}:1::::::\r\nadmin:{DES_12345}:1::::::\nlast:{HORSE_1}"
        );
        let f = files(&d, Some(&text), None);
        for login in ["", "\r", "nocolon", "nocolon2", "nocolon2\r", "#off", "off", "cr", "adm", "admin2", "Admin", "admin:", HORSE_1] {
            assert_eq!(check(&f, login, HORSE), Checked::Rejected, "{login:?}");
        }
        // Первая запись логина решает; последняя строка — и без перевода строки.
        assert_eq!(check(&f, "admin", HORSE), Checked::Ok);
        assert_eq!(check(&f, "last", HORSE), Checked::Ok);
    }
}
