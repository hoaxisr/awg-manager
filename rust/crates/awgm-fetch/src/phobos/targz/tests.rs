use std::io::Write;

use awgm_proto::fetch::exit::ARCHIVE;
use flate2::Compression;
use flate2::write::GzEncoder;

use super::*;
use crate::unpack::tests::{Ent, file, tar_bytes};

pub(crate) const CLIENT: &str = "[Interface]\nPrivateKey = SECRET\n";
pub(crate) const INSTANCE: &str = "[instance]\nkey = SECRET\n";

pub(crate) fn gz(data: &[u8]) -> Vec<u8> {
    let mut e = GzEncoder::new(Vec::new(), Compression::fast());
    e.write_all(data).unwrap();
    e.finish().unwrap()
}

/// Клиентский `.conf`, `wg-obfuscator.conf` и `more` после них.
fn with(more: Vec<Ent>) -> Vec<u8> {
    let mut all = vec![file("phobos-a/a.conf", CLIENT.as_bytes()), file("phobos-a/wg-obfuscator.conf", INSTANCE.as_bytes())];
    all.extend(more);
    gz(&tar_bytes(&all))
}

/// Состав пакета панели 1.5.0.
pub(crate) fn package() -> Vec<u8> {
    with(vec![file("phobos-a/install-router.sh", b"#!/bin/sh\n"), file("phobos-a/bin/wg-obfuscator-mipsel", &[0x7f; 5000]), file("phobos-a/README.txt", b"x")])
}

fn code(packed: &[u8]) -> u8 {
    let e = read(packed).unwrap_err();
    let why = e.to_string();
    // Ни имён записей, ни содержимого.
    assert!(!why.contains("phobos-a") && !why.contains("SECRET"), "{why}");
    e.code()
}

fn link(name: &'static str, kind: u8) -> Ent<'static> {
    Ent { name, kind, mode: 0o777, data: b"", link: "/etc/passwd" }
}

// B33: взятая лишняя запись была бы вторым `.conf`, а это отказ. Мутации: не смотреть на тип; брать и третий
// уровень; в `rel_path` пропускать `..` и корень вместо отказа → красный.
#[test]
fn targz_b33_takes_only_plain_files_of_second_level() {
    let want = PhobosPackage { name: "phobos-a".into(), client: CLIENT.into(), instance: INSTANCE.into() };
    assert!(read(&package()).unwrap() == want);
    let odd = with(vec![
        link("phobos-a/x.conf", b'2'),
        link("phobos-a/y.conf", b'1'),
        link("phobos-a/z.conf", b'3'),
        Ent { name: "phobos-a/d.conf", kind: b'5', mode: 0o755, data: b"", link: "" },
        file("../p/x.conf", b"x"),
        file("p/../x.conf", b"x"),
        file("/p/x.conf", b"x"),
        file("x.conf", b"x"),
        file("phobos-a/bin/x.conf", b"x"),
        file("phobos-a/bin/socks5-credentials.env", b"x"),
    ]);
    assert!(read(&odd).unwrap() == want);
}

// B32. Мутации: `take` вместо отказа по размеру; снять счёт записей; снять предел распакованного → красный.
#[test]
fn targz_b32_limits_refuse_instead_of_cutting() {
    let many = |n: usize| with((0..n).map(|_| file("phobos-a/f", b"")).collect());
    assert!(read(&many(ENTRIES_MAX - 2)).is_ok());
    assert_eq!(code(&many(ENTRIES_MAX - 1)), ARCHIVE);

    let text = vec![b'x'; TEXT_MAX as usize + 1];
    let pair = |c: &[u8], i: &[u8]| gz(&tar_bytes(&[file("p/a.conf", c), file("p/wg-obfuscator.conf", i)]));
    let full = &text[1..];
    assert_eq!(read(&pair(full, full)).unwrap().client.len(), full.len());
    assert_eq!([code(&pair(&text, full)), code(&pair(full, &text))], [ARCHIVE; 2]);

    // Заголовки четырёх записей, тела первых трёх и два нулевых блока конца.
    let service = 512 * (4 + 3 + 2);
    let bomb = |n: usize| with(vec![file("phobos-a/s", b"x"), file("phobos-a/bin/b", &vec![0; n])]);
    assert!(read(&bomb(UNPACKED_MAX as usize - service)).is_ok());
    let over = bomb(UNPACKED_MAX as usize - service + 1);
    assert!((over.len() as u64) < 1 << 20);
    assert_eq!(code(&over), ARCHIVE);
}

// B34. Мутации: второй `.conf` молча заменяет первый; нет `wg-obfuscator.conf` → пустая строка → красный.
#[test]
fn targz_b34_package_composition() {
    let conf = file("phobos-a/a.conf", CLIENT.as_bytes());
    let inst = || file("phobos-a/wg-obfuscator.conf", INSTANCE.as_bytes());
    assert_eq!(code(&with(vec![file("phobos-a/b.conf", b"x")])), ARCHIVE);
    assert_eq!(code(&with(vec![inst()])), ARCHIVE);
    assert_eq!(code(&gz(&tar_bytes(&[conf]))), ARCHIVE);
    assert_eq!(code(&gz(&tar_bytes(&[inst()]))), ARCHIVE);
    assert_eq!(code(&gz(&tar_bytes(&[inst(), file("phobos-a/a.conf", b"\xff")]))), ARCHIVE);
}

// B34. Мутации: не дочитывать поток (сумма gzip); ошибку перехода к записи считать концом → красный.
#[test]
fn targz_b34_broken_package() {
    let whole = with(vec![]);
    let mut sum = whole.clone();
    let at = sum.len() - 8;
    sum[at] ^= 1;
    // Архив оборван внутри второго текста, а gzip вокруг него цел.
    let plain = tar_bytes(&[file("phobos-a/a.conf", CLIENT.as_bytes()), file("phobos-a/wg-obfuscator.conf", INSTANCE.as_bytes())]);
    let short = gz(&plain[..512 * 3 + 5]);
    for broken in [&whole[..whole.len() / 2], &sum, &short, b"nope", b""] {
        assert_eq!(code(broken), ARCHIVE);
    }
}

// B35. Мутация: убрать одно из имён → красный.
#[test]
fn targz_b35_socks5_package() {
    for name in ["phobos-a/wg-socks5-obfuscator.conf", "phobos-a/socks5-credentials.env"] {
        assert_eq!(code(&gz(&tar_bytes(&[file(name, b"SECRET")]))), exit::SOCKS5, "{name}");
    }
}
