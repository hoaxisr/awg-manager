//! Состояние группы взаимоисключения (MODULES.md §2): `GET /exclusive` и `GET /api/modules`.

use serde::{Deserialize, Serialize};

use crate::name::ModuleName;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ExclusiveState {
    pub group: String,
    /// У кого право; ключа нет — ни у кого.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub holder: Option<ModuleName>,
    /// Название службы, занявшей замок держателя: движок не включён. Только в `GET /api/modules`,
    /// держателю `GET /exclusive` в этом случае отвечает 409.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lock: Option<String>,
    /// Замок держателя не открылся (текст ошибки): движок не включён. Там же, где `lock`;
    /// `GET /exclusive` отвечает 500.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error: Option<String>,
}
