//! Хранилище данных модуля `freevpn` (`AWGM_DATA_FILE`, схема 1, MODULES.md §5).
//!
//! Чтение и атомарная запись выполняются только через `awgm-store`; этот модуль содержит
//! структуру данных, инварианты нормализации и чистые мутации.

use std::collections::BTreeSet;

use serde::{Deserialize, Serialize};

use crate::error::FreeVpnError;
use crate::warp::{FreeVpnConfig, TargetMode, TunnelAccount, WarpAccount, normalize_config};

/// Поддерживаемая версия схемы `AWGM_DATA_FILE`.
pub const DATA_SCHEMA_VERSION: u32 = 1;

/// Префикс синтетического `target_id` для незавершённого `POST /tunnels` до получения id ядра.
pub const PENDING_CREATE_PREFIX: &str = "pending-create:";

/// Тип незавершённой операции изменения туннеля WARP.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingOpKind {
    WarpCreate,
    WarpSwap,
}

/// Незавершённая или неподтверждённая операция создания/обновления туннеля (без секретов).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingTunnelOp {
    pub kind: PendingOpKind,
    pub target_mode: TargetMode,
    pub target_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub old_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_peer_public_key: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub target_name: String,
    #[serde(default)]
    pub started_at_unix: i64,
    #[serde(default)]
    pub tunnel_applied: bool,
}

/// Временный аккаунт WARP, ожидающий подтверждения `POST /tunnels` (только на диске).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingCreateAccount {
    pub pending_id: String,
    pub tunnel_mode: TargetMode,
    pub account: WarpAccount,
    #[serde(default)]
    pub temp_created: bool,
}

/// Состояние `AWGM_DATA_FILE` (схема 1). Секреты хранятся только внутри `WarpAccount`,
/// скрыты в `Debug` и затираются в `Drop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModuleData {
    pub schema: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<WarpAccount>,
    #[serde(default)]
    pub tunnel_accounts: Vec<TunnelAccount>,
    #[serde(default)]
    pub config: FreeVpnConfig,
    #[serde(default)]
    pub owned: Vec<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_ops: Vec<PendingTunnelOp>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_create_accounts: Vec<PendingCreateAccount>,
}

impl Default for ModuleData {
    fn default() -> Self {
        Self {
            schema: DATA_SCHEMA_VERSION,
            account: None,
            tunnel_accounts: Vec::new(),
            config: FreeVpnConfig::default(),
            owned: Vec::new(),
            pending_ops: Vec::new(),
            pending_create_accounts: Vec::new(),
        }
    }
}

impl ModuleData {
    /// Приводит схему, настройки, `owned` и `pending_ops` к каноническому виду.
    pub fn normalize_in_place(&mut self) {
        self.schema = DATA_SCHEMA_VERSION;
        let cfg = std::mem::take(&mut self.config);
        self.config = normalize_config(cfg);

        let mut seen = BTreeSet::new();
        let mut owned = Vec::with_capacity(self.owned.len());
        for raw in self.owned.drain(..) {
            let trimmed = raw.trim().to_owned();
            if !trimmed.is_empty() && seen.insert(trimmed.clone()) {
                owned.push(trimmed);
            }
        }
        self.owned = owned;

        let mut deduped: Vec<PendingTunnelOp> = Vec::with_capacity(self.pending_ops.len());
        for mut op in self.pending_ops.drain(..) {
            op.target_id = op.target_id.trim().to_owned();
            if op.target_id.is_empty() {
                continue;
            }
            if let Some(slot) = deduped
                .iter_mut()
                .find(|p| p.target_mode == op.target_mode && p.target_id == op.target_id)
            {
                *slot = op;
            } else {
                deduped.push(op);
            }
        }
        self.pending_ops = deduped;
    }

    pub fn is_owned(&self, tunnel_id: &str) -> bool {
        let id = tunnel_id.trim();
        !id.is_empty() && self.owned.iter().any(|item| item == id)
    }

    pub fn mark_owned(&mut self, tunnel_id: String) {
        let id = tunnel_id.trim().to_owned();
        if !id.is_empty() && !self.owned.iter().any(|item| item == &id) {
            self.owned.push(id);
        }
    }

    pub fn pending_op_for(&self, mode: TargetMode, tunnel_id: &str) -> Option<&PendingTunnelOp> {
        let id = tunnel_id.trim();
        self.pending_ops
            .iter()
            .find(|op| op.target_mode == mode && op.target_id == id)
    }

    pub fn has_pending_op(&self, mode: TargetMode, tunnel_id: &str) -> bool {
        self.pending_op_for(mode, tunnel_id).is_some()
    }

    pub fn has_pending_op_by_id(&self, tunnel_id: &str) -> bool {
        let id = tunnel_id.trim();
        !id.is_empty() && self.pending_ops.iter().any(|op| op.target_id == id)
    }

    pub fn has_pending_create(&self) -> bool {
        self.pending_ops
            .iter()
            .any(|op| op.kind == PendingOpKind::WarpCreate && op.target_id.starts_with(PENDING_CREATE_PREFIX))
    }

    pub fn upsert_pending_create_account(&mut self, entry: PendingCreateAccount) {
        if let Some(existing) = self
            .pending_create_accounts
            .iter_mut()
            .find(|item| item.pending_id == entry.pending_id)
        {
            *existing = entry;
        } else {
            self.pending_create_accounts.push(entry);
        }
    }

    pub fn take_pending_create_account(&mut self, pending_id: &str) -> Option<PendingCreateAccount> {
        let pos = self
            .pending_create_accounts
            .iter()
            .position(|item| item.pending_id == pending_id)?;
        Some(self.pending_create_accounts.remove(pos))
    }

    pub fn try_insert_pending_op(&mut self, mut op: PendingTunnelOp) -> Result<(), FreeVpnError> {
        op.target_id = op.target_id.trim().to_owned();
        if op.target_id.is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "не указан идентификатор туннеля для операции".to_owned(),
            ));
        }
        if self.has_pending_op(op.target_mode, &op.target_id) {
            return Err(FreeVpnError::Conflict(format!(
                "для туннеля {:?} уже выполняется операция обновления",
                op.target_id
            )));
        }
        self.pending_ops.push(op);
        Ok(())
    }

    pub fn clear_matching_pending_op(&mut self, expected: &PendingTunnelOp) -> bool {
        let id = expected.target_id.trim();
        let Some(pos) = self.pending_ops.iter().position(|op| {
            op.kind == expected.kind
                && op.target_mode == expected.target_mode
                && op.target_id == id
                && op.old_endpoint == expected.old_endpoint
                && op.target_endpoint == expected.target_endpoint
                && op.target_peer_public_key == expected.target_peer_public_key
                && op.started_at_unix == expected.started_at_unix
        }) else {
            return false;
        };
        self.pending_ops.remove(pos);
        true
    }

    /// Проверяет, совпадает ли аккаунт с текущим основным слотом (защищает от снятия регистрации
    /// основного аккаунта при удалении туннеля, созданного с `reuseAccount=true`).
    pub fn is_primary_account(&self, acct: &WarpAccount) -> bool {
        let Some(primary) = &self.account else {
            return false;
        };
        same_account_identity(primary, acct)
    }

    /// Сверяет `owned`, `tunnel_accounts` и `pending_ops` со списком живых туннелей ядра.
    /// Возвращает аккаунты удалённых туннелей, регистрацию которых нужно снять у Cloudflare.
    pub fn reconcile_owned(&mut self, alive_tunnel_ids: &BTreeSet<String>) -> Vec<WarpAccount> {
        let has_stale_owned = self.owned.iter().any(|id| !alive_tunnel_ids.contains(id));
        let has_stale_ta = self
            .tunnel_accounts
            .iter()
            .any(|ta| !alive_tunnel_ids.contains(&ta.tunnel_id));
        let has_stale_pending = self.pending_ops.iter().any(|op| {
            !op.target_id.starts_with(PENDING_CREATE_PREFIX)
                && !alive_tunnel_ids.contains(&op.target_id)
        });
        if !has_stale_owned && !has_stale_ta && !has_stale_pending {
            return Vec::new();
        }

        self.owned.retain(|id| alive_tunnel_ids.contains(id));
        self.pending_ops.retain(|op| {
            op.target_id.starts_with(PENDING_CREATE_PREFIX)
                || alive_tunnel_ids.contains(&op.target_id)
        });

        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.tunnel_accounts.len());
        for ta in self.tunnel_accounts.drain(..) {
            if alive_tunnel_ids.contains(&ta.tunnel_id) {
                kept.push(ta);
            } else {
                removed.push(ta.account);
            }
        }
        self.tunnel_accounts = kept;
        self.collect_retirable(removed)
    }

    /// Удаляет ссылки на туннель по событию `tunnel.deleted`.
    /// Возвращает `(изменились_ли_данные, аккаунты_к_снятию_регистрации)`.
    pub fn remove_deleted_tunnel(&mut self, tunnel_id: &str) -> (bool, Vec<WarpAccount>) {
        let id = tunnel_id.trim();
        if id.is_empty() {
            return (false, Vec::new());
        }
        let had_owned = self.owned.iter().any(|item| item == id);
        let had_pending = self.pending_ops.iter().any(|op| op.target_id == id);
        let had_ta = self.tunnel_accounts.iter().any(|ta| ta.tunnel_id == id);
        if !had_owned && !had_pending && !had_ta {
            return (false, Vec::new());
        }

        self.owned.retain(|item| item != id);
        self.pending_ops.retain(|op| op.target_id != id);
        let mut removed = Vec::new();
        let mut kept = Vec::with_capacity(self.tunnel_accounts.len());
        for ta in self.tunnel_accounts.drain(..) {
            if ta.tunnel_id == id {
                removed.push(ta.account);
            } else {
                kept.push(ta);
            }
        }
        self.tunnel_accounts = kept;
        (true, self.collect_retirable(removed))
    }

    fn collect_retirable(&self, candidates: Vec<WarpAccount>) -> Vec<WarpAccount> {
        let mut out: Vec<WarpAccount> = Vec::new();
        for acct in candidates {
            if !acct.can_retire_remotely() {
                continue;
            }
            if self.is_primary_account(&acct) {
                continue;
            }
            if self
                .tunnel_accounts
                .iter()
                .any(|ta| same_account_identity(&ta.account, &acct))
            {
                continue;
            }
            if out.iter().any(|seen| same_account_identity(seen, &acct)) {
                continue;
            }
            out.push(acct);
        }
        out
    }
}

fn same_account_identity(a: &WarpAccount, b: &WarpAccount) -> bool {
    let pub_a = a.public_key.trim();
    let pub_b = b.public_key.trim();
    if !pub_a.is_empty() && pub_a == pub_b {
        return true;
    }
    let id_a = a.id.trim();
    let id_b = b.id.trim();
    !id_a.is_empty() && id_a == id_b
}
