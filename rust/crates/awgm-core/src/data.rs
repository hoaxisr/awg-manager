use std::collections::BTreeMap;

use awgm_proto::name::ModuleName;
use serde::{Deserialize, Serialize};

use crate::tunnel::record::Records;

/// Версия схемы `core.json`. Смена формата без миграции = отказ загрузки (storage B6).
pub const CORE_SCHEMA: u32 = 1;

/// Содержимое `core.json`. Настройки добавляет P4.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CoreData {
    // Приватное и без сеттера: мутатор `update` не может сменить схему — держит компилятор.
    schema: u32,
    #[serde(default)]
    pub tunnels: Records,
    /// Группа взаимоисключения → модуль с правом (`module/exclusive.rs`).
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub exclusive: BTreeMap<String, ModuleName>,
}

impl Default for CoreData {
    fn default() -> Self {
        Self { schema: CORE_SCHEMA, tunnels: Records::default(), exclusive: BTreeMap::new() }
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
