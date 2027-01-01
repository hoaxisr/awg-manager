//! Группы FIRC: соединение несёт метку, группу по ней называет ключ соседа `firc.groups`.

use std::collections::HashMap;

use awgm_proto::core::{Core, CoreError};
use serde::Deserialize;

pub const GROUPS: &str = "firc.groups";

/// Биты метки FIRC: «обработано» и номер группы.
const MASK: u32 = 0x40ff_0000;

/// Метка группы из метки соединения.
pub fn part(mark: u32) -> u32 {
    mark & MASK
}

#[derive(Deserialize)]
struct Groups {
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    name: String,
    /// 0 — своей метки у группы нет, соединения её не назовут.
    #[serde(default)]
    mark: u32,
}

pub async fn names(core: &Core) -> Result<HashMap<u32, String>, CoreError> {
    let all = core.shared::<Groups>(GROUPS).await?.groups;
    Ok(all.into_iter().filter(|g| part(g.mark) != 0).map(|g| (part(g.mark), g.name)).collect())
}
