//! Файл данных модуля в тесте: записать затравку и прочитать, что осталось на диске.

// Не каждый тестовый бинарь и пишет, и читает.
#![allow(dead_code)]

use std::path::Path;

use serde::Serialize;
use serde::de::DeserializeOwned;

pub fn write_data(path: &Path, data: &impl Serialize) {
    std::fs::write(path, serde_json::to_vec_pretty(data).unwrap()).unwrap();
}

pub fn read_data<T: DeserializeOwned>(path: &Path) -> T {
    let raw = std::fs::read(path).expect("файл данных должен существовать на диске");
    serde_json::from_slice(&raw).expect("валидный JSON файла данных")
}
