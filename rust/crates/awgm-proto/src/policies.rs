//! Типы ручек политик доступа на `core.sock` (MODULES.md §1 «Политики доступа»).

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::manifest::L10n;
use crate::name::ModuleName;
use crate::tunnel::TunnelId;

/// Политика веб-интерфейса роутера — `Policy<N>`; прочие завела командная строка или чужая программа.
pub fn standard(name: &str) -> bool {
    name.strip_prefix("Policy").is_some_and(|n| !n.is_empty() && n.bytes().all(|b| b.is_ascii_digit()))
}

/// Ответ `GET /policies`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policies {
    pub policies: Vec<Policy>,
    /// Все интерфейсы с `ip global`: их роутер и даёт поставить выходом.
    pub connections: Vec<Connection>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Policy {
    pub name: String,
    /// Описание; его нет — имя.
    pub title: String,
    /// `false` — только чтение.
    pub standard: bool,
    /// Политика не берёт маршруты роутера.
    pub standalone: bool,
    /// Меняется от правки человека, но не от падения и возврата туннеля.
    pub rev: String,
    /// Выходы по порядку.
    pub exits: Vec<Exit>,
    /// MAC устройств.
    pub devices: Vec<String>,
    /// Интерфейсы, чьи клиенты идут по этой политике.
    pub segments: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Exit {
    pub interface: String,
    /// Туннель без связи: ядро убрало его и вернёт на это же место.
    pub held: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Connection {
    pub interface: String,
    pub title: String,
    pub owner: Owner,
    pub up: bool,
}

/// Кто завёл подключение.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "lowercase")]
pub enum Owner {
    Tunnel { id: TunnelId },
    Module { name: ModuleName, title: L10n },
    Router,
}

/// Тело `POST /policies`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct CreatePolicy {
    pub description: String,
}

/// Ответ 201 на `POST /policies`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct CreatedPolicy {
    pub name: String,
}

/// Тело `PUT /policies/{name}`: чего нет, то не меняется.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyEdit {
    pub rev: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub standalone: Option<bool>,
    /// Все выходы по порядку, удержанные — на своих местах.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub exits: Option<Vec<String>>,
    /// Согласие оставить без выходов политику, по которой кто-то ходит.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub empty: bool,
}

/// Тело `DELETE /policies/{name}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct PolicyRev {
    pub rev: String,
}

/// Тело `PUT /policies/devices`: MAC и политика; `null` — «по умолчанию».
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct DevicesSet {
    pub set: BTreeMap<String, Option<String>>,
}

/// Ответ `PUT /policies/devices`: чему роутер отказал; остальное применено.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DevicesSaid {
    pub failed: Vec<DeviceFailed>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct DeviceFailed {
    pub mac: String,
    pub message: String,
}
