//! `.modinfo` файла `.ko`: строки `ключ=значение`, каждая кончается нулём.

fn modinfo<'a>(ko: &'a [u8], key: &[u8]) -> Option<&'a str> {
    let value = ko.split(|&b| b == 0).find_map(|s| s.strip_prefix(key))?;
    std::str::from_utf8(value).ok()
}

/// Ядро, под которое собран модуль: первое поле `vermagic=` (B7).
pub fn kernel_of(ko: &[u8]) -> Option<&str> {
    modinfo(ko, b"vermagic=")?.split_ascii_whitespace().next()
}

/// Только для стража сборки (B8): в работе версия — константа.
#[cfg(test)]
pub fn module_version(ko: &[u8]) -> Option<&str> {
    modinfo(ko, b"version=")
}

#[cfg(test)]
mod tests {
    use super::*;

    // Мутация: поиск подстрокой вместо начала строки → `srcversion` принят за версию, красный.
    #[test]
    fn kmod_b7_modinfo_reads_whole_keys() {
        let ko = b"\x7fELF\0srcversion=AB\0version=1.2\0vermagic=4.9-ndm-5 SMP mod_unload\0";
        assert_eq!(module_version(ko), Some("1.2"));
        assert_eq!(kernel_of(ko), Some("4.9-ndm-5"));
        assert_eq!((module_version(b"\x7fELF"), kernel_of(b"\0vermagic=\0")), (None, None));
    }
}
