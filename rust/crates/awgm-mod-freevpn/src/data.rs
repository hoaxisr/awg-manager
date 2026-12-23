//! Хранилище данных модуля `freevpn` (`AWGM_DATA_FILE`, схема 1, MODULES.md §5).
//!
//! Чтение и атомарная запись выполняются только через `awgm-store`; этот модуль содержит
//! структуру данных, инварианты нормализации и чистые мутации.

use std::collections::BTreeSet;
use std::fmt;
use std::sync::Arc;

use awgm_store::{StoreHandle, UpdateError};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::error::FreeVpnError;
use crate::warp::{FreeVpnConfig, TunnelAccount, WarpAccount, normalize_config};

/// Поддерживаемая версия схемы `AWGM_DATA_FILE`.
pub const DATA_SCHEMA_VERSION: u32 = 1;

/// Неподтверждённая пара ключей при ротации основного слота (`PATCH /reg/{id}`).
///
/// Основной слот `account` обновляется только после HTTP 2xx; при определённом отказе
/// `PendingKey` очищается, при неопределённом сбое или остановке сохраняется на диске,
/// чтобы следующий перевыпуск отправил ту же ключевую пару без потери рабочего аккаунта.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingKey {
    pub account_id: String,
    pub private_key: String,
    pub public_key: String,
}

impl fmt::Debug for PendingKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("PendingKey")
            .field("account_id", &self.account_id)
            .field("private_key", &"<redacted>")
            .field("public_key", &self.public_key)
            .finish()
    }
}

impl Drop for PendingKey {
    fn drop(&mut self) {
        self.private_key.zeroize();
    }
}

/// Незавершённое создание туннеля WARP: пишется на диск сразу после регистрации у Cloudflare
/// (или перед `POST /tunnels` при `reuseAccount=true`), чтобы переживать падение и сбои ядра.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingCreate {
    pub account: WarpAccount,
    #[serde(default)]
    pub temp_created: bool,
}

/// Состояние `AWGM_DATA_FILE` (схема 1). Секреты хранятся только внутри `WarpAccount`
/// и `PendingKey`, скрыты в `Debug` и затираются в `Drop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModuleData {
    pub schema: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<WarpAccount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_key: Option<PendingKey>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_register: Option<WarpAccount>,
    #[serde(default)]
    pub tunnel_accounts: Vec<TunnelAccount>,
    #[serde(default)]
    pub config: FreeVpnConfig,
    #[serde(default)]
    pub owned: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_create: Option<PendingCreate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_retire: Vec<WarpAccount>,
}

impl Default for ModuleData {
    fn default() -> Self {
        Self {
            schema: DATA_SCHEMA_VERSION,
            account: None,
            pending_key: None,
            pending_register: None,
            tunnel_accounts: Vec::new(),
            config: FreeVpnConfig::default(),
            owned: Vec::new(),
            pending_create: None,
            pending_retire: Vec::new(),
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

        if let Some(pk) = &self.pending_key
            && self.account.as_ref().is_none_or(|a| {
                pk.account_id.trim().is_empty() || a.id.trim() != pk.account_id.trim()
            })
        {
            self.pending_key = None;
        }

        let pending_retire = std::mem::take(&mut self.pending_retire);
        for acct in pending_retire {
            self.push_pending_retire(acct);
        }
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

    /// Проверяет, закреплён ли аккаунт за каким-либо известным живым туннелем.
    pub fn uses_tunnel_account(&self, acct: &WarpAccount) -> bool {
        self.tunnel_accounts
            .iter()
            .any(|ta| same_account_identity(&ta.account, acct))
    }

    /// Ставит аккаунт в долговечную очередь снятия на диске, если его можно снять удалённо,
    /// он не относится к рабочему основному слоту или живому туннелю и ещё не в очереди.
    pub fn push_pending_retire(&mut self, acct: WarpAccount) -> bool {
        if !acct.can_retire_remotely()
            || self.is_primary_account(&acct)
            || self.uses_tunnel_account(&acct)
            || self.has_pending_retire(&acct)
        {
            return false;
        }
        self.pending_retire.push(acct);
        true
    }

    /// Проверяет, ждёт ли аккаунт снятия регистрации в `pending_retire`.
    pub fn has_pending_retire(&self, acct: &WarpAccount) -> bool {
        self.pending_retire
            .iter()
            .any(|seen| same_account_identity(seen, acct))
    }

    /// Убирает аккаунт из `pending_retire` после подтверждённого `DELETE` (2xx / 404)
    /// либо если этот же аккаунт снова стал рабочим.
    pub fn remove_pending_retire(&mut self, acct: &WarpAccount) -> bool {
        let before = self.pending_retire.len();
        self.pending_retire
            .retain(|item| !same_account_identity(item, acct));
        self.pending_retire.len() != before
    }

    /// Сверяет `owned` и `tunnel_accounts` со списком живых туннелей ядра.
    /// Переносит снятые выделенные аккаунты в `pending_retire` и возвращает их список.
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
        let retired = self.collect_retirable(removed);
        for acct in &retired {
            self.push_pending_retire(acct.clone());
        }
        retired
    }

    /// Удаляет ссылки на туннель по событию `tunnel.deleted`.
    /// Переносит снятые выделенные аккаунты в `pending_retire` и возвращает
    /// `(изменились_ли_данные, аккаунты_к_снятию_регистрации)`.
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
        let retired = self.collect_retirable(removed);
        for acct in &retired {
            self.push_pending_retire(acct.clone());
        }
        (true, retired)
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

/// Сопоставляет две учётные записи WARP.
///
/// Две реальные регистрации Cloudflare (`can_retire_remotely()`) различаются строго по `id`,
/// чтобы разные регистрации не сливались и не теряли токены. Если хотя бы у одной записи нет
/// удалённого токена/ID (например, импортированный `.conf`), сохраняется защита по `public_key`.
pub(crate) fn same_account_identity(a: &WarpAccount, b: &WarpAccount) -> bool {
    let id_a = a.id.trim();
    let id_b = b.id.trim();
    if a.can_retire_remotely() && b.can_retire_remotely() {
        return !id_a.is_empty() && id_a == id_b;
    }
    if !id_a.is_empty() && id_a == id_b {
        return true;
    }
    let pub_a = a.public_key.trim();
    let pub_b = b.public_key.trim();
    !pub_a.is_empty() && pub_a == pub_b
}
