//! Скрипты вместо `fircd` и `opkg` в тестах модуля.

use std::path::PathBuf;

use awgm_devkit::TmpDir;

/// Сбой любой команды — выход скрипта с ошибкой, а не тест, прошедший мимо.
pub fn script(dir: &TmpDir, name: &str, body: &str) -> PathBuf {
    dir.script(name, &format!("set -eu\n{body}"))
}
