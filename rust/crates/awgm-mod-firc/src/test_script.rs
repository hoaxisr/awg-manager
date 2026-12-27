//! Скрипты вместо `fircd` и `opkg` в тестах модуля.

use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};

use awgm_devkit::TmpDir;

/// Сбой любой команды — выход скрипта с ошибкой, а не тест, прошедший мимо.
pub fn script(dir: &TmpDir, name: &str, body: &str) -> PathBuf {
    dir.script(name, &format!("set -eu\n{body}"))
}

/// Байт синхронизации от скрипта: открытие FIFO и чтение ждут, пока он его напишет.
pub fn read_byte(path: &Path) -> u8 {
    let mut byte = [0u8; 1];
    File::open(path)
        .expect("FIFO открывается")
        .read_exact(&mut byte)
        .expect("байт синхронизации читается");
    byte[0]
}
