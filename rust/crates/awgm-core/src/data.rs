use serde::{Deserialize, Serialize};

/// Версия схемы `core.json`. Смена формата без миграции = отказ загрузки (storage B6).
pub const CORE_SCHEMA: u32 = 1;

/// Содержимое `core.json`. Туннели и настройки добавляют P3/P4.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreData {
    // Приватное и без сеттера: мутатор `update` не может сменить схему — держит компилятор.
    schema: u32,
}

impl Default for CoreData {
    fn default() -> Self {
        Self { schema: CORE_SCHEMA }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn core_data_default_carries_schema() {
        let v = serde_json::to_value(CoreData::default()).unwrap();
        assert_eq!(v["schema"], CORE_SCHEMA);
    }
}
