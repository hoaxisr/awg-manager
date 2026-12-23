//! Хранилище данных модуля `freevpn` (`AWGM_DATA_FILE`, схема 1, MODULES.md §5).
//!
//! Чтение и атомарная запись выполняются только через `awgm-store`; этот модуль содержит
//! структуру данных, инварианты нормализации и чистые мутации.

use std::collections::BTreeSet;
use std::sync::Arc;

use awgm_store::{StoreHandle, UpdateError};
use serde::{Deserialize, Serialize};

use crate::error::FreeVpnError;
use crate::warp::{FreeVpnConfig, TargetMode, TunnelAccount, WarpAccount, normalize_config};

/// Поддерживаемая версия схемы `AWGM_DATA_FILE`.
pub const DATA_SCHEMA_VERSION: u32 = 1;

/// Незавершённое создание туннеля WARP: пишется на диск сразу после регистрации у Cloudflare
/// (или перед `POST /tunnels` при `reuseAccount=true`), чтобы переживать падение и сбои ядра.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingCreate {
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_create: Option<PendingCreate>,
}

impl Default for ModuleData {
    fn default() -> Self {
        Self {
            schema: DATA_SCHEMA_VERSION,
            account: None,
            tunnel_accounts: Vec::new(),
            config: FreeVpnConfig::default(),
            owned: Vec::new(),
            pending_create: None,
        }
    }
}

/// Читает нормализованный снимок состояния из `awgm-store`.
pub fn read_store(store: &StoreHandle<ModuleData>) -> ModuleData {
    let mut data = (*store.get()).clone();
    data.normalize_in_place();
    data
}

/// Чистая атомарная мутация через `awgm-store::update`: при ошибке файл и состояние не меняются.
pub async fn update_store<T, F>(store: &StoreHandle<ModuleData>, f: F) -> Result<T, FreeVpnError>
where
    T: Send + 'static,
    F: FnOnce(&mut ModuleData) -> Result<T, FreeVpnError> + Send + 'static,
{
    let slot: Arc<std::sync::Mutex<Option<T>>> = Arc::new(std::sync::Mutex::new(None));
    let slot_in = slot.clone();
    let res = store
        .update(move |disk| {
            let mut data = disk.clone();
            data.normalize_in_place();
            let out = f(&mut data)?;
            data.normalize_in_place();
            *disk = data;
            if let Ok(mut guard) = slot_in.lock() {
                *guard = Some(out);
            }
            Ok(())
        })
        .await;
    match res {
        Ok(_) => slot
            .lock()
            .ok()
            .and_then(|mut g| g.take())
            .ok_or_else(|| FreeVpnError::Storage("результат мутации потерян".to_owned())),
        Err(UpdateError::Rejected(e)) => Err(e),
        Err(UpdateError::Io(e)) => Err(FreeVpnError::Storage(e.to_string())),
        Err(UpdateError::Closed) => Err(FreeVpnError::Storage("хранилище закрыто".to_owned())),
    }
}

impl ModuleData {
    /// Приводит схему, настройки и `owned` к каноническому виду.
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

    /// Проверяет, совпадает ли аккаунт с текущим основным слотом (защищает от снятия регистрации
    /// основного аккаунта при удалении туннеля, созданного с `reuseAccount=true`).
    pub fn is_primary_account(&self, acct: &WarpAccount) -> bool {
        let Some(primary) = &self.account else {
            return false;
        };
        same_account_identity(primary, acct)
    }

    /// Сверяет `owned` и `tunnel_accounts` со списком живых туннелей ядра.
    /// Возвращает аккаунты удалённых туннелей, регистрацию которых нужно снять у Cloudflare.
    pub fn reconcile_owned(&mut self, alive_tunnel_ids: &BTreeSet<String>) -> Vec<WarpAccount> {
        let has_stale_owned = self.owned.iter().any(|id| !alive_tunnel_ids.contains(id));
        let has_stale_ta = self
            .tunnel_accounts
            .iter()
            .any(|ta| !alive_tunnel_ids.contains(&ta.tunnel_id));
        if !has_stale_owned && !has_stale_ta {
            return Vec::new();
        }

        self.owned.retain(|id| alive_tunnel_ids.contains(id));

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
        let had_ta = self.tunnel_accounts.iter().any(|ta| ta.tunnel_id == id);
        if !had_owned && !had_ta {
            return (false, Vec::new());
        }

        self.owned.retain(|item| item != id);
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
