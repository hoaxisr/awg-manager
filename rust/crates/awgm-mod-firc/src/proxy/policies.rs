//! Открытое соседям: политики доступа, названные группами (`firc.policies`, MODULES.md §1). Адреса и MAC из тех же
//! списков не уходят. `Debug` у типов нет.

use std::collections::BTreeSet;

use axum::response::Response;
use serde::{Deserialize, Serialize};

use super::Proxy;

#[derive(Deserialize)]
struct Groups {
    groups: Vec<Group>,
}

#[derive(Deserialize)]
struct Group {
    devices: Option<Devices>,
}

#[derive(Deserialize)]
struct Devices {
    allow: Option<Vec<String>>,
    deny: Option<Vec<String>>,
}

/// Как названы в правилах: видимым именем или `Policy<N>`, без повторов.
#[derive(Serialize)]
pub struct Policies {
    policies: BTreeSet<String>,
}

impl Proxy {
    /// Как [`Proxy::groups`]; выключенная группа — тоже.
    pub async fn policies(&self) -> Result<Policies, Response> {
        let all: Groups = self.read("/api/v1/groups").await?;
        let named = all.groups.into_iter().filter_map(|g| g.devices).flat_map(|d| [d.allow, d.deny]).flatten().flatten();
        Ok(Policies { policies: named.filter_map(|e| e.strip_prefix("policy:").map(str::to_owned)).collect() })
    }
}
