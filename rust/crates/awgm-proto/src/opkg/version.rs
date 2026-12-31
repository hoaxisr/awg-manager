//! Старшинство версий пакетов.

use std::cmp::Ordering;

/// Сравнивает версии по правилам opkg/dpkg.
///
/// Учитываются ревизия после последнего `-`, `~` младше конца строки, буквы
/// младше прочих нецифровых символов и числовые группы без переполнения.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    let (left_upstream, left_revision) = split_revision(left);
    let (right_upstream, right_revision) = split_revision(right);

    verrevcmp(left_upstream, right_upstream).then_with(|| verrevcmp(left_revision, right_revision))
}

fn split_revision(version: &str) -> (&str, &str) {
    match version.rsplit_once('-') {
        Some((upstream, revision)) => (upstream, revision),
        None => (version, ""),
    }
}

fn is_digit(byte: u8) -> bool {
    byte.is_ascii_digit()
}

fn is_letter(byte: u8) -> bool {
    byte.is_ascii_alphabetic()
}

fn order(byte: u8) -> i32 {
    match byte {
        0 => 0,
        b if is_digit(b) => 0,
        b if is_letter(b) => i32::from(b),
        b'~' => -1,
        b => i32::from(b) + 256,
    }
}

fn at(bytes: &[u8], index: usize) -> u8 {
    bytes.get(index).copied().unwrap_or(0)
}

fn verrevcmp(left: &str, right: &str) -> Ordering {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut i = 0;
    let mut j = 0;

    while i < left.len() || j < right.len() {
        while (i < left.len() && !is_digit(left[i])) || (j < right.len() && !is_digit(right[j])) {
            match order(at(left, i)).cmp(&order(at(right, j))) {
                Ordering::Equal => {}
                other => return other,
            }
            i += 1;
            j += 1;
        }

        while i < left.len() && left[i] == b'0' {
            i += 1;
        }
        while j < right.len() && right[j] == b'0' {
            j += 1;
        }

        let mut first_difference = 0i32;
        while i < left.len() && j < right.len() && is_digit(left[i]) && is_digit(right[j]) {
            if first_difference == 0 {
                first_difference = i32::from(left[i]) - i32::from(right[j]);
            }
            i += 1;
            j += 1;
        }

        if i < left.len() && is_digit(left[i]) {
            return Ordering::Greater;
        }
        if j < right.len() && is_digit(right[j]) {
            return Ordering::Less;
        }
        if first_difference != 0 {
            return first_difference.cmp(&0);
        }
    }

    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;

    // Числовые группы сравниваются без переполнения.
    #[test]
    fn compare_versions_numeric_groups_and_leading_zeroes() {
        assert_eq!(compare_versions("1.001", "1.1"), Ordering::Equal);
        assert_eq!(compare_versions("1.0002", "1.2"), Ordering::Equal);
        assert_eq!(compare_versions("1.10", "1.9"), Ordering::Greater);
        assert_eq!(
            compare_versions("1.9999999999999999999999999999", "1.2"),
            Ordering::Greater
        );
        assert_eq!(compare_versions("000", ""), Ordering::Equal);
    }

    // Ревизия сравнивается только после последнего дефиса.
    #[test]
    fn compare_versions_revision_semantics() {
        assert_eq!(compare_versions("1.0-2", "1.0-10"), Ordering::Less);
        assert_eq!(compare_versions("1.0", "1.0-0"), Ordering::Equal);
        assert_eq!(compare_versions("1.0-1", "1.0-1"), Ordering::Equal);
        assert_eq!(compare_versions("1.0-1", "1.0"), Ordering::Greater);
    }

    // Тильда младше конца строки, буквы младше прочих знаков.
    #[test]
    fn compare_versions_tilde_letters_and_punctuation() {
        assert_eq!(compare_versions("1.0~rc1", "1.0"), Ordering::Less);
        assert_eq!(compare_versions("1.0~~", "1.0~"), Ordering::Less);
        assert_eq!(compare_versions("1.0a", "1.0+"), Ordering::Less);
        assert_eq!(compare_versions("1.0a", "1.0A"), Ordering::Greater);
        assert_eq!(compare_versions("1.0", "1.0~rc1"), Ordering::Greater);
    }

    // Выпуски и сборки ядра по старшинству. Форму тега сравнивать нельзя: у opkg `-beta2` — ревизия, и
    // `3.0.0-beta2` новее `3.0.0`. Мутация: `~` в `order` — 0 → красный.
    #[test]
    fn compare_versions_core_releases() {
        for list in [["3.0.0~beta2", "3.0.0~beta3", "3.0.0", "3.0.1"], ["3.0.1", "3.0.1+r1", "3.0.1+r5", "3.0.1+r10"]] {
            for pair in list.windows(2) {
                assert_eq!(compare_versions(pair[0], pair[1]), Ordering::Less, "{pair:?}");
            }
        }
        assert_eq!(compare_versions("3.0.0-beta2", "3.0.0"), Ordering::Greater);
    }
}
