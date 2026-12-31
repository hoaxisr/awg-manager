//! Файл данных модуля (MODULES.md §5): `{"schema":1,"note":"…","demo":null}`, пишет только `awgm-store`.

use serde::{Deserialize, Serialize};

/// Версия схемы файла данных; совпадает с `schema` манифеста.
pub const HELLO_SCHEMA: u32 = 1;
/// Предел заметки, байт UTF-8.
pub const NOTE_MAX: usize = 200;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    /// Сверяет `awgm_store::load`; правке недоступна.
    schema: u32,
    pub note: String,
    /// Id NDMS интерфейса туннеля-образца; есть он — туннель включён.
    pub demo: Option<String>,
}

impl Default for Data {
    fn default() -> Data {
        Data { schema: HELLO_SCHEMA, note: String::new(), demo: None }
    }
}
