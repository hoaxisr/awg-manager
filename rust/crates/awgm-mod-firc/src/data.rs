//! Файл данных модуля FIRC (MODULES.md §5): `{"schema":1}`, владелец FIRC (B32)
//! и незавершённая передача владения (B40).
//!
//! Служебные данные AWGM; конфигурации и секретов FIRC здесь нет (B2, B13).

use serde::{Deserialize, Serialize};

/// Версия схемы файла данных; совпадает с `schema` манифеста.
pub const FIRC_SCHEMA: u32 = 1;

/// Кто управляет FIRC (B32): пользователь через `S99firc` или AWGM.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "lowercase")]
pub enum Owner {
    #[default]
    User,
    Awgm,
}

impl Owner {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::User => "user",
            Self::Awgm => "awgm",
        }
    }
}

/// Незавершённая смена владельца: восстанавливается на старте модуля и в хуке удаления (B40).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Pending {
    /// Начата передача пользователю → AWGM; принадлежащий `fircd` ещё не запускался.
    Adopt,
    /// Передача пользователю → AWGM дошла до запуска принадлежащего `fircd`
    /// (он мог изменить маршрутизацию — освобождение права только после `--release`).
    AdoptStarted,
    /// Начат возврат AWGM → пользователю; завершается, а не откатывается.
    Return,
    /// Начата установка пакета из панели: встал — владелец AWGM, нет — всё прежнее.
    Install,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Data {
    /// Сверяет `awgm_store::load`; правке недоступна.
    schema: u32,
    /// Отсутствие записи в старом файле означает владельца-пользователя (B32).
    #[serde(default)]
    pub owner: Owner,
    /// Маркер незавершённой смены владельца; пишется до первого побочного эффекта.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending: Option<Pending>,
    /// Была ли метка `disabled` до начала `adopt`/`adopt_started`/`install`.
    /// Отсутствие в старом файле означает `false`; у `return` поля нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_disabled: Option<bool>,
}

impl Default for Data {
    fn default() -> Data {
        Data {
            schema: FIRC_SCHEMA,
            owner: Owner::User,
            pending: None,
            pending_disabled: None,
        }
    }
}
