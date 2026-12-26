//! Разбор текстов `/proc`. Чтение файла — у вызывающего.

/// Значение строки `<key>: N kB` (`meminfo`, `status`), КиБ; без `kB` строка усечена.
pub fn kb(text: &str, key: &str) -> Option<u32> {
    let rest = text.lines().find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))?;
    rest.trim().strip_suffix("kB")?.trim_end().parse().ok()
}

/// `/proc/uptime`, первое поле, секунды.
pub fn parse_uptime(text: &str) -> Option<f64> {
    text.split_ascii_whitespace().next()?.parse().ok().filter(|s: &f64| s.is_finite() && *s >= 0.0)
}

/// Первая строка `/proc/stat` → `(total, idle + iowait)`; guest уже входит в user.
pub fn parse_stat(text: &str) -> Option<(u64, u64)> {
    let mut words = text.lines().next()?.split_ascii_whitespace();
    if words.next()? != "cpu" {
        return None;
    }
    let v = words.take(8).map(|w| w.parse().ok()).collect::<Option<Vec<u64>>>()?;
    let idle = v.get(3)?.checked_add(v.get(4).copied().unwrap_or(0))?;
    Some((v.iter().try_fold(0u64, |a, &b| a.checked_add(b))?, idle))
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутации: `unwrap` на разборе; ноль вместо `None`; значение без `kB` принято.
    #[test]
    fn stats_procfs_survives_garbage() {
        for t in ["", "cpu", "cpu  1 2", "cpu  1 2 x 4 5", "cpu0 1 2 3 4 5", "intr 1 2 3 4", "cpu  18446744073709551615 1 1 1"] {
            assert_eq!(parse_stat(t), None, "{t:?}");
        }
        for t in ["", "MemTotal: 25", "MemTotal: x kB", "MemTotal:", "MemTotal:\t-1 kB"] {
            assert_eq!(kb(t, "MemTotal"), None, "{t:?}");
        }
        for t in ["", "x 2", "-1 2", "inf 2"] {
            assert_eq!(parse_uptime(t), None, "{t:?}");
        }
    }

    #[test]
    fn stats_procfs_reads_real_shapes() {
        let sample = "MemTotal:         255000 kB\nMemFree:          9000 kB\nMemAvailable:     101244 kB\n";
        assert_eq!((kb(sample, "MemTotal"), kb(sample, "MemAvailable")), (Some(255_000), Some(101_244)));
        assert!(kb(&std::fs::read_to_string("/proc/meminfo").unwrap(), "MemAvailable").is_some());
        assert_eq!(parse_uptime("1052000.12 2000.00\n"), Some(1_052_000.12));
        assert_eq!(parse_stat("cpu  10 1 5 800 20 0 0 0 7 0\ncpu0 1 2 3 4\n"), Some((836, 820)));
    }
}
