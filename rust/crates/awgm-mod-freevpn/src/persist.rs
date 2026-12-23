//! Формат `AWGM_DATA_FILE` для `awgm-store`: обязательное поле `"schema": 1` (MODULES.md §5).
//!
//! Доменный [`ModuleData`] сохраняет собственный строгий кодек (`schemaVersion`) для
//! библиотечных тестов; на диск бинарь пишет [`DiskData`] с контрактным полем `schema`.

use std::collections::BTreeMap;

use serde::{Deserialize, Serialize};

use crate::proton::ProtonAccount;
use crate::store::{DATA_SCHEMA_VERSION, ModuleData, PendingCreateAccount, PendingTunnelOp};
use crate::warp::{FreeVpnConfig, ProfileStats, SwapEvent, TunnelAccount, WarpAccount};

/// Состояние модуля на диске (схема 1). Поля совпадают с [`ModuleData`], кроме имени `schema`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct DiskData {
    pub schema: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<WarpAccount>,
    #[serde(default)]
    pub tunnel_accounts: Vec<TunnelAccount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proton: Option<ProtonAccount>,
    #[serde(default)]
    pub config: FreeVpnConfig,
    #[serde(default)]
    pub owned: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_ops: Vec<PendingTunnelOp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_create_accounts: Vec<PendingCreateAccount>,
    #[serde(default)]
    pub history: Vec<SwapEvent>,
    #[serde(default)]
    pub stats: BTreeMap<String, ProfileStats>,
}

impl Default for DiskData {
    fn default() -> Self {
        Self {
            schema: DATA_SCHEMA_VERSION,
            account: None,
            tunnel_accounts: Vec::new(),
            proton: None,
            config: FreeVpnConfig::default(),
            owned: Vec::new(),
            pending_ops: Vec::new(),
            pending_create_accounts: Vec::new(),
            history: Vec::new(),
            stats: BTreeMap::new(),
        }
    }
}

impl DiskData {
    /// Переносит нормализованное доменное состояние на диск.
    pub fn from_module(mut data: ModuleData) -> Self {
        data.normalize_in_place();
        Self {
            schema: DATA_SCHEMA_VERSION,
            account: data.account,
            tunnel_accounts: data.tunnel_accounts,
            proton: data.proton,
            config: data.config,
            owned: data.owned,
            pending_ops: data.pending_ops,
            pending_create_accounts: data.pending_create_accounts,
            history: data.history,
            stats: data.stats,
        }
    }

    /// Восстанавливает нормализованное доменное состояние из файла.
    pub fn to_module(&self) -> ModuleData {
        let mut data = ModuleData {
            schema_version: DATA_SCHEMA_VERSION,
            account: self.account.clone(),
            tunnel_accounts: self.tunnel_accounts.clone(),
            proton: self.proton.clone(),
            config: self.config.clone(),
            owned: self.owned.clone(),
            pending_ops: self.pending_ops.clone(),
            pending_create_accounts: self.pending_create_accounts.clone(),
            history: self.history.clone(),
            stats: self.stats.clone(),
        };
        data.normalize_in_place();
        data
    }
}
