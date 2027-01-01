//! Открытое соседям: состояние групп (`firc.groups`, MODULES.md §1). Только названные здесь поля: чего в
//! типе нет, то не уйдёт, а в ответе `fircd` есть адреса списков и проверки, устройства дома и правила.
//! `Debug` у типов нет.

use axum::response::Response;
use serde::{Deserialize, Serialize};

use super::Proxy;

#[derive(Deserialize, Serialize)]
pub struct Groups {
    groups: Vec<Group>,
}

/// Значения `liveReason`, `state`, `check` задаёт `fircd` и обновляется без нас — строки, а не перечисления.
#[derive(Deserialize, Serialize)]
#[serde(rename_all = "camelCase")]
struct Group {
    id: String,
    name: String,
    enable: bool,
    live: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    live_reason: Option<String>,
    interface: Interface,
    #[serde(skip_serializing_if = "Option::is_none")]
    active: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    interfaces: Option<Vec<Entry>>,
    /// Метка соединений группы; 0 — своей метки нет.
    #[serde(default)]
    mark: u32,
}

#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum Interface {
    One(String),
    Many(Vec<String>),
}

/// Без `error`: это свободный текст `fircd`, в нём может быть адрес проверки или узла.
#[derive(Deserialize, Serialize)]
struct Entry {
    name: String,
    state: String,
    since: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    check: Option<String>,
}

impl Proxy {
    /// Пакет и владельца не проверяет, как `handle`. Отказ — готовым ответом.
    pub async fn groups(&self) -> Result<Groups, Response> {
        self.read("/api/v1/groups").await
    }
}
