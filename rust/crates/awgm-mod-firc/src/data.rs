//! Файл данных модуля FIRC (MODULES.md §5): `{"schema":1}`.
//!
//! Служебные данные AWGM; конфигурации и секретов FIRC здесь нет (B2, B13).

use serde::{Deserialize, Serialize};

/// Версия схемы файла данных; совпадает с `schema` манифеста.
pub const FIRC_SCHEMA: u32 = 1;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    /// Сверяет `awgm_store::load`; правке недоступна.
    schema: u32,
}

impl Default for Data {
    fn default() -> Data {
        Data { schema: FIRC_SCHEMA }
    }
}
