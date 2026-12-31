//! Запись `awgm` в индексе репозитория (B26).

use awgm_proto::fetch::is_sha256;
use awgm_proto::opkg::{Blocks, Fields, compare_versions};
use awgm_proto::package;

/// Предел пакета: нынешний — 4 МиБ.
pub const MAX_IPK: u64 = 32 << 20;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub version: String,
    pub filename: String,
    pub size: u64,
    pub installed_size: u64,
    pub sha256: String,
}

/// Самая новая годная запись; `None` — пакета в индексе нет. `Err` — записи есть, но ни одна не годна.
pub fn newest(index: &[u8]) -> Result<Option<Entry>, String> {
    let mut best: Option<Entry> = None;
    let mut refused = None;
    // Чтение из памяти не отказывает.
    for f in Blocks::new(index).map_while(Result::ok).filter(|f| f.get("Package") == Some(package::NAME)) {
        match entry(&f) {
            Ok(e) if best.as_ref().is_none_or(|b| compare_versions(&e.version, &b.version).is_gt()) => best = Some(e),
            Ok(_) => {}
            Err(field) => refused = Some(format!("в записи {} нет годного поля {field}", package::NAME)),
        }
    }
    match (best, refused) {
        (None, Some(why)) => Err(why),
        (best, _) => Ok(best),
    }
}

/// `Err` — поле, которого нет или которое не годится.
fn entry(f: &Fields) -> Result<Entry, &'static str> {
    let text = |key: &'static str, ok: fn(&str) -> bool| f.get(key).filter(|v| ok(v)).map(str::to_owned).ok_or(key);
    let number = |key: &'static str| f.get(key).and_then(|v| v.parse::<u64>().ok()).ok_or(key);
    Ok(Entry {
        version: text("Version", version_ok)?,
        filename: text("Filename", filename_ok)?,
        size: number("Size").ok().filter(|n| (1..=MAX_IPK).contains(n)).ok_or("Size")?,
        installed_size: number("Installed-Size")?,
        sha256: f.get("SHA256sum").map(str::to_ascii_lowercase).filter(|s| is_sha256(s)).ok_or("SHA256sum")?,
    })
}

fn version_ok(v: &str) -> bool {
    (1..=64).contains(&v.len()) && v.bytes().all(|b| b.is_ascii_alphanumeric() || b".+~-".contains(&b))
}

/// Имя файла рядом с индексом, не путь.
fn filename_ok(v: &str) -> bool {
    let ours = v.strip_prefix(package::NAME).is_some_and(|rest| rest.starts_with('_') && rest.ends_with(".ipk"));
    ours && v.len() <= 255 && v.bytes().all(|b| b.is_ascii_graphic() && !b"/\\".contains(&b))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Индекс `/beta/mipsel-k3.4` от 31.12.2026: `awgm` и `firc`.
    const BETA: &str = include_str!("testdata/Packages-beta");
    const SUM: &str = "59a2f584d13618b19643dae0ddb38d4a92dd99962d255a23e2c4c993cebc814f";

    fn version(index: &str) -> Result<Option<String>, String> {
        newest(index.as_bytes()).map(|e| e.map(|e| e.version))
    }

    // Мутация: не смотреть `Package` → чужая запись принята, красный.
    #[test]
    fn b26_real_index() {
        let want = Entry {
            version: "3.0.0~beta2".into(),
            filename: "awgm_3.0.0-beta2_mipsel-3.4-kn.ipk".into(),
            size: 4253792,
            installed_size: 8719616,
            sha256: SUM.into(),
        };
        assert_eq!(newest(BETA.as_bytes()), Ok(Some(want.clone())));
        assert_eq!(newest(BETA.replace(SUM, &SUM.to_uppercase()).as_bytes()), Ok(Some(want)));
        for none in ["", "\n\n", &BETA.replace("Package: awgm\n", "Package: awg-manager\n")] {
            assert_eq!(newest(none.as_bytes()), Ok(None));
        }
    }

    // Мутации: побеждает первая или последняя; сравнение строк → красный.
    #[test]
    fn b26_newest_of_several() {
        let of = |v: &str| BETA.replace("3.0.0~beta2", v);
        for list in [["3.0.0~beta9", "3.0.0~beta10", "3.0.0~beta3"], ["3.0.0", "3.0.1", "3.0.1~beta1"]] {
            assert_eq!(version(&list.map(of).join("\n")), Ok(Some(list[1].to_owned())));
        }
        // Негодная запись не мешает годной.
        assert_eq!(version(&format!("{}\n{BETA}", of("9.0 beta"))), Ok(Some("3.0.0~beta2".into())));
    }

    // Мутации: запись без суммы принята; имя файла не проверено; предел размера не проверен → красный.
    #[test]
    fn b26_bad_entry_is_refused_by_field() {
        let ok = "awgm_3.0.0-beta2_mipsel-3.4-kn.ipk";
        let long = format!("awgm_{}.ipk", "x".repeat(255));
        for (field, from, to) in [
            ("Version", "Version: 3.0.0~beta2\n", ""),
            ("Version", "3.0.0~beta2", "3.0.0 beta2"),
            ("Version", "3.0.0~beta2", &"3".repeat(65)),
            ("Filename", "Filename: awgm", "File: awgm"),
            ("Filename", ok, "../x.ipk"),
            ("Filename", ok, "awgm_/../x.ipk"),
            ("Filename", ok, "awgm_x\\y.ipk"),
            ("Filename", ok, "firc_1.ipk"),
            ("Filename", ok, "awgm_1.tar"),
            ("Filename", ok, &long),
            ("Size", "Size: 4253792", "Size: 0"),
            ("Size", "Size: 4253792", "Size: 33554433"),
            ("Installed-Size", "Size: 8719616", "Size: много"),
            ("SHA256sum", "SHA256sum: 59a2", "MD5Sum: 59a2"),
            ("SHA256sum", SUM, &SUM[1..]),
        ] {
            assert!(BETA.contains(from), "{from}");
            let e = newest(BETA.replacen(from, to, 1).as_bytes()).unwrap_err();
            assert!(e.ends_with(&format!("поля {field}")), "{field}, {to}: {e}");
        }
    }

    // Обрыв в любом месте — не другая версия и не паника. Мутация: поля по умолчанию вместо отказа → красный.
    #[test]
    fn b26_truncated_index() {
        let whole = version(BETA).unwrap();
        let end = BETA.find(SUM).unwrap() + SUM.len();
        for n in 0..BETA.len() {
            let got = newest(&BETA.as_bytes()[..n]);
            assert_eq!(got.clone().ok().flatten().map(|e| e.version), whole.clone().filter(|_| n >= end), "{n}: {got:?}");
        }
        assert_eq!(newest(&[0xff; 300]), Ok(None));
    }
}
