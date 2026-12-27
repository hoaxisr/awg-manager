//! Какой `amneziawg.ko` берёт модель роутера (B6, B9). Модули собраны под каждую модель, но
//! внутри группы совпадают, поэтому в `prebuilt/kmod` по файлу на группу. Перенос
//! `modelAlias` из Go (`internal/sys/kmod/loader.go`) — там же, чем группы различаются.

/// `version=` в `.modinfo` всех файлов `prebuilt/kmod` (B8).
pub const KMOD_VERSION: &str = "3.1.20260906";

/// Архитектура файла группы.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Arch {
    Mipsel,
    Mips,
    Aarch64,
}

/// Группы — модели, под которые есть свой файл.
pub const GROUPS: &[(&str, Arch)] = &[
    ("KN-1011", Arch::Mipsel),
    ("KN-1212", Arch::Mipsel),
    ("KN-1710", Arch::Mipsel),
    ("KN-1810", Arch::Mipsel),
    ("KN-1912", Arch::Mipsel),
    ("KN-2010", Arch::Mips),
    ("KN-2112", Arch::Mips),
    ("KN-1811", Arch::Aarch64),
    ("KN-1812", Arch::Aarch64),
    ("KN-3811", Arch::Aarch64),
];

/// Модель → группа, чей файл ей подходит.
const ALIASES: &[(&str, &str)] = &[
    // aarch64: mt7981, mt7987 (KN-1013), mt7622, mt7988
    ("KN-1012", "KN-3811"),
    ("KN-2312", "KN-3811"),
    ("KN-3812", "KN-3811"),
    ("KN-3611", "KN-3811"),
    ("KN-4110", "KN-3811"),
    ("KN-1013", "KN-3811"),
    ("KN-2710", "KN-1811"),
    ("KN-4210", "KN-1812"),
    // mipsel: mt7621 SMP
    ("KN-1010", "KN-1810"),
    ("KN-1910", "KN-1810"),
    ("KN-1913", "KN-1810"),
    ("KN-2310", "KN-1810"),
    ("KN-2311", "KN-1810"),
    ("KN-2610", "KN-1810"),
    ("KN-2910", "KN-1810"),
    ("kng_re", "KN-1810"), // Giga III
    ("ku_rd", "KN-1810"),  // Ultra II
    // mipsel: mt7628
    ("KN-1711", "KN-1710"),
    ("KN-1713", "KN-1710"),
    ("ki_rb", "KN-1710"), // Extra II
    ("KN-1410", "KN-1212"),
    // mipsel: en7528
    ("KN-3810", "KN-1912"),
    // mips: en7512, en7516
    ("KN-2110", "KN-2010"),
    ("KN-2410", "KN-2112"),
    ("KN-2510", "KN-2112"),
    ("KN-3610", "KN-2112"),
];

/// Группа модели; `None` — модуля под неё нет. `NC-xxxx` — то же железо, что `KN-xxxx`.
pub fn group(model: &str) -> Option<&'static str> {
    let kn;
    let model = match model.strip_prefix("NC-") {
        Some(n) => {
            kn = format!("KN-{n}");
            &kn
        }
        None => model,
    };
    GROUPS.iter().map(|g| (g.0, g.0)).chain(ALIASES.iter().copied()).find(|(m, _)| *m == model).map(|(_, g)| g)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sys::vermagic;

    fn file(group: &str) -> Vec<u8> {
        let p = format!("{}/../../../prebuilt/kmod/amneziawg-{group}.ko", env!("CARGO_MANIFEST_DIR"));
        std::fs::read(&p).unwrap_or_else(|e| panic!("{p}: {e}"))
    }

    // Мутация: другая константа → красный.
    #[test]
    fn kmod_b8_version_matches_prebuilt() {
        let dir = concat!(env!("CARGO_MANIFEST_DIR"), "/../../../prebuilt/kmod");
        let mut seen = 0;
        for e in std::fs::read_dir(dir).unwrap() {
            let p = e.unwrap().path();
            if p.extension().is_some_and(|x| x == "ko") {
                let ko = std::fs::read(&p).unwrap();
                assert_eq!(vermagic::module_version(&ko), Some(KMOD_VERSION), "{}", p.display());
                assert!(vermagic::kernel_of(&ko).is_some(), "{}", p.display());
                seen += 1;
            }
        }
        assert_eq!(seen, GROUPS.len(), "файл без группы или группа без файла");
    }

    // Мутации: цель алиаса — другой алиас; чужая архитектура у группы → красный.
    #[test]
    fn kmod_b9_every_group_has_file_of_its_arch() {
        for &(g, arch) in GROUPS {
            let ko = file(g);
            // Класс, порядок байт, e_machine (в порядке байт файла).
            let want: (u8, u8, [u8; 2]) = match arch {
                Arch::Mipsel => (1, 1, [8, 0]),
                Arch::Mips => (1, 2, [0, 8]),
                Arch::Aarch64 => (2, 1, [183, 0]),
            };
            assert_eq!((&ko[..4], ko[4], ko[5], [ko[18], ko[19]]), (&b"\x7fELF"[..], want.0, want.1, want.2), "{g}");
        }
        for &(m, g) in ALIASES {
            assert!(GROUPS.iter().any(|x| x.0 == g), "{m} → {g}: не группа");
            assert!(GROUPS.iter().all(|x| x.0 != m), "{m} и группа, и ссылка");
        }
    }
}
