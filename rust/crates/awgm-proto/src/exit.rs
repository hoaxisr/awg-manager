//! Коды выхода модуля (MODULES.md §4).

/// Штатно: ядро не перезапускает.
pub const OK: u8 = 0;
/// Ошибка настроек или версии; текст — последняя строка `E `.
pub const CONFIG: u8 = 78;
/// Нет зависимости; перед выходом — `POST /blocked`.
pub const BLOCKED: u8 = 69;
/// Ядро пропало: поток событий не восстановился.
pub const CORE_GONE: u8 = 75;

/// Чем кончился процесс, кроме кода 0: текст причины.
pub fn ended(status: Option<std::process::ExitStatus>) -> String {
    use std::os::unix::process::ExitStatusExt;
    match (status.and_then(|s| s.code()), status.and_then(|s| s.signal())) {
        (Some(c), _) => format!("код {c}"),
        (None, Some(s)) => format!("сигнал {s}"),
        (None, None) => "статус выхода не получен".to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::process::ExitStatusExt;
    use std::process::ExitStatus;

    // R137. Мутации: код и сигнал перепутаны или выведены как `ExitStatus` → красный.
    #[test]
    fn ended_names_the_code_or_the_signal() {
        let of = |raw| super::ended(Some(ExitStatus::from_raw(raw)));
        assert_eq!((of(14 << 8), of(9)), ("код 14".to_owned(), "сигнал 9".to_owned()));
        assert_eq!(super::ended(None), "статус выхода не получен");
    }
}
