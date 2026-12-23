//! Доменные типы, строгий кодек и чистые мутации `AWGM_DATA_FILE` схемы v1.
//!
//! Библиотека не выполняет файловый I/O и не содержит подмены `awgm-store`:
//! фактическое чтение и атомарная запись файла данных на устройстве выполняются
//! исключительно через `awgm-store` (`MODULES.md` §5).
//!
//! Реализует правила B35, B36, B38, B46–B48, B62–B63:
//! - неизвестные поля, битый JSON и неподдерживаемая версия схемы дают
//!   неисправимую ошибку декодирования с кодом выхода `78`;
//! - все мутации чистые и работают на [`ModuleData`], что позволяет `awgm-store`
//!   выполнять транзакционную запись с откатом состояния в памяти при сбое;
//! - каноническое кодирование [`encode_module_data`] позволяет пропускать запись
//!   при побайтовом совпадении с последним сохранённым снимком.

use std::collections::{BTreeMap, BTreeSet};

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::error::{FreeVpnError, exit_code};
use crate::proton::ProtonAccount;
use crate::warp::{
    AwgParams, FreeVpnConfig, ProfileStats, SwapEvent, TargetMode, TunnelAccount, WarpAccount,
    normalize_awg_params, normalize_config,
};

/// Поддерживаемая версия схемы `AWGM_DATA_FILE`.
pub const DATA_SCHEMA_VERSION: u32 = 1;

/// Максимальная длина кольцевого буфера истории переключений (`internal/warpscout/store.go`).
pub const MAX_HISTORY: usize = 50;

/// Максимальное число точек живых проверок в памяти на профиль.
pub const MAX_CHECK_SAMPLES: usize = 40;

/// Семантический контракт владельца `AWGM_DATA_FILE` (`MODULES.md` §5, без файлового I/O).
///
/// Реализация на стороне рантайма (`awgm-store`) обеспечивает атомарную запись
/// и откат состояния в памяти при доменной ошибке или отказе записи диска.
pub trait ModuleStore {
    /// Текущий подтверждённый снимок [`ModuleData`].
    fn data(&self) -> &ModuleData;

    /// Транзакционная чистая мутация [`ModuleData`] с возможной доменной ошибкой.
    ///
    /// При возврате `Err` (от мутатора или при сбое сохранения) состояние в памяти
    /// и на диске остаётся неизменным.
    fn try_update<R, F>(&mut self, mutator: F) -> Result<R, FreeVpnError>
    where
        F: FnOnce(&mut ModuleData) -> Result<R, FreeVpnError>;

    /// Безусловная чистая мутация [`ModuleData`] с атомарным сохранением.
    fn update<R, F>(&mut self, mutator: F) -> Result<R, FreeVpnError>
    where
        F: FnOnce(&mut ModuleData) -> R,
    {
        self.try_update(|d| Ok(mutator(d)))
    }
}

/// Ошибка строгого декодирования данных модуля при старте (B63).
#[derive(Debug, Error)]
pub enum StoreLoadError {
    #[error("повреждённый файл данных ({detail})")]
    CorruptJson { detail: String },

    #[error("неподдерживаемая версия схемы данных: {found} (ожидается {expected})")]
    UnsupportedSchema { found: u32, expected: u32 },
}

impl StoreLoadError {
    /// Код выхода процесса модуля при данной ошибке загрузки.
    pub fn exit_code(&self) -> u8 {
        exit_code::CONFIG_ERROR
    }
}

/// Тип незавершённой (pending) операции создания или обновления туннеля.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PendingOpKind {
    WarpCreate,
    WarpSwap,
    ProtonCreate,
    ProtonSwap,
}

/// Незавершённая или неподтверждённая операция изменения туннеля (B41, B42, B52, B62).
///
/// Не содержит секретных полей (`B66`). Хранится в `AWGM_DATA_FILE` только пока
/// операция не подтверждена или ожидает восстановления после сбоя связи с ядром
/// либо ошибки записи диска.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingTunnelOp {
    pub kind: PendingOpKind,
    pub target_mode: TargetMode,
    pub target_id: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub profile_id: String,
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
    /// `true`, если вызов ядра (`create_tunnel` / `swap_endpoint`) уже завершился
    /// успехом, но сохранение данных модуля не успело завершиться.
    #[serde(default)]
    pub tunnel_applied: bool,
}

/// Префикс синтетического `target_id` для незавершённого `POST /tunnels` до получения id ядра.
pub const PENDING_CREATE_PREFIX: &str = "pending-create:";

/// Временный аккаунт WARP, ожидающий подтверждения `POST /tunnels` (хранится только на диске,
/// никогда не попадает в публичные ответы API и события, B66).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PendingCreateAccount {
    pub pending_id: String,
    pub tunnel_mode: TargetMode,
    pub account: WarpAccount,
    #[serde(default)]
    pub temp_created: bool,
}

/// Доменное состояние файла данных `AWGM_DATA_FILE` (схема v1).
///
/// Все вложенные типы с секретами (`WarpAccount`, `TunnelAccount`, `ProtonAccount`)
/// скрывают секретные поля в `Debug` и затирают их в `Drop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModuleData {
    pub schema_version: u32,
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

impl Default for ModuleData {
    fn default() -> Self {
        Self {
            schema_version: DATA_SCHEMA_VERSION,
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

/// Строго декодирует JSON файла `AWGM_DATA_FILE` схемы v1 без карантина (B62, B63).
///
/// Неизвестные поля, синтаксические ошибки и несовпадение `schema_version`
/// отклоняются с ошибкой [`StoreLoadError`] (код выхода `78`).
pub fn decode_module_data(bytes: &[u8]) -> Result<ModuleData, StoreLoadError> {
    let mut parsed: ModuleData =
        serde_json::from_slice(bytes).map_err(|e| StoreLoadError::CorruptJson {
            detail: format!("строка {}, колонка {}: {}", e.line(), e.column(), e),
        })?;

    if parsed.schema_version != DATA_SCHEMA_VERSION {
        return Err(StoreLoadError::UnsupportedSchema {
            found: parsed.schema_version,
            expected: DATA_SCHEMA_VERSION,
        });
    }

    parsed.normalize_in_place();
    Ok(parsed)
}

/// Нормализует [`ModuleData`] и кодирует в канонический JSON для передачи в `awgm-store`.
///
/// Возвращает нормализованную копию и сериализованные байты.
pub fn encode_module_data(data: &ModuleData) -> Result<(ModuleData, Vec<u8>), FreeVpnError> {
    let mut normalized = data.clone();
    normalized.normalize_in_place();
    let bytes = serde_json::to_vec_pretty(&normalized)
        .map_err(|e| FreeVpnError::Storage(format!("сериализация данных: {e}")))?;
    Ok((normalized, bytes))
}

impl ModuleData {
    /// Приводит схему, конфигурацию, владение, pending-операции и историю к инвариантам.
    pub fn normalize_in_place(&mut self) {
        self.schema_version = DATA_SCHEMA_VERSION;
        let cfg = std::mem::take(&mut self.config);
        self.config = normalize_config(cfg);

        // Дедупликация и очистка owned с сохранением порядка.
        let mut seen_owned = BTreeSet::new();
        let mut norm_owned = Vec::with_capacity(self.owned.len());
        for raw in self.owned.drain(..) {
            let trimmed = raw.trim().to_owned();
            if !trimmed.is_empty() && seen_owned.insert(trimmed.clone()) {
                norm_owned.push(trimmed);
            }
        }
        self.owned = norm_owned;

        // Не более одной pending-операции на туннель (target_mode, target_id).
        let mut deduped_pending: Vec<PendingTunnelOp> = Vec::with_capacity(self.pending_ops.len());
        for mut op in self.pending_ops.drain(..) {
            op.target_id = op.target_id.trim().to_owned();
            if op.target_id.is_empty() {
                continue;
            }
            if let Some(slot) = deduped_pending
                .iter_mut()
                .find(|p| p.target_mode == op.target_mode && p.target_id == op.target_id)
            {
                *slot = op;
            } else {
                deduped_pending.push(op);
            }
        }
        self.pending_ops = deduped_pending;

        if self.history.len() > MAX_HISTORY {
            self.history.truncate(MAX_HISTORY);
        }
    }

    /// Проверяет, создан ли туннель модулем `freevpn`.
    pub fn is_owned(&self, tunnel_id: &str) -> bool {
        let id = tunnel_id.trim();
        !id.is_empty() && self.owned.iter().any(|item| item == id)
    }

    /// Идемпотентно добавляет `tunnel_id` в список собственных туннелей (`owned`).
    pub fn mark_owned(&mut self, tunnel_id: String) {
        let id = tunnel_id.trim().to_owned();
        if !id.is_empty() && !self.owned.iter().any(|item| item == &id) {
            self.owned.push(id);
        }
    }

    /// Возвращает активную незавершённую операцию для `(mode, tunnel_id)`.
    pub fn pending_op_for(&self, mode: TargetMode, tunnel_id: &str) -> Option<&PendingTunnelOp> {
        let id = tunnel_id.trim();
        self.pending_ops
            .iter()
            .find(|op| op.target_mode == mode && op.target_id == id)
    }

    /// Проверяет наличие незавершённой операции для `(mode, tunnel_id)`.
    pub fn has_pending_op(&self, mode: TargetMode, tunnel_id: &str) -> bool {
        self.pending_op_for(mode, tunnel_id).is_some()
    }

    /// Проверяет наличие незавершённой операции создания туннеля указанного вида.
    pub fn has_pending_create(&self, kind: PendingOpKind) -> bool {
        self.pending_ops
            .iter()
            .any(|op| op.kind == kind && op.target_id.starts_with(PENDING_CREATE_PREFIX))
    }

    /// Сохраняет временный аккаунт незавершённого создания туннеля.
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

    /// Извлекает временный аккаунт незавершённого создания по `pending_id`.
    pub fn take_pending_create_account(&mut self, pending_id: &str) -> Option<PendingCreateAccount> {
        let pos = self
            .pending_create_accounts
            .iter()
            .position(|item| item.pending_id == pending_id)?;
        Some(self.pending_create_accounts.remove(pos))
    }

    /// Проверяет наличие незавершённой операции для любого режима с данным `tunnel_id`.
    pub fn has_pending_op_by_id(&self, tunnel_id: &str) -> bool {
        let id = tunnel_id.trim();
        !id.is_empty() && self.pending_ops.iter().any(|op| op.target_id == id)
    }

    /// Добавляет или обновляет незавершённую операцию для `(target_mode, target_id)`.
    pub fn upsert_pending_op(&mut self, mut op: PendingTunnelOp) {
        op.target_id = op.target_id.trim().to_owned();
        if op.target_id.is_empty() {
            return;
        }
        if let Some(existing) = self
            .pending_ops
            .iter_mut()
            .find(|p| p.target_mode == op.target_mode && p.target_id == op.target_id)
        {
            *existing = op;
        } else {
            self.pending_ops.push(op);
        }
    }

    /// Атомарно вставляет незавершённую операцию без перезаписи уже существующей (`409 Conflict`).
    pub fn try_insert_pending_op(&mut self, op: PendingTunnelOp) -> Result<(), FreeVpnError> {
        self.try_insert_pending_ops(std::slice::from_ref(&op))
    }

    /// Атомарно вставляет пакет незавершённых операций без частичных вставок при конфликте
    /// (`409 Conflict`) или невалидном `target_id` (`400 InvalidInput`).
    pub fn try_insert_pending_ops(&mut self, ops: &[PendingTunnelOp]) -> Result<(), FreeVpnError> {
        let mut batch_keys = BTreeSet::new();
        let mut normalized = Vec::with_capacity(ops.len());
        for raw in ops {
            let mut op = raw.clone();
            op.target_id = op.target_id.trim().to_owned();
            if op.target_id.is_empty() {
                return Err(FreeVpnError::InvalidInput(
                    "не указан target_id для незавершённой операции".to_owned(),
                ));
            }
            let key = (op.target_mode, op.target_id.clone());
            if self.has_pending_op(op.target_mode, &op.target_id) || !batch_keys.insert(key) {
                return Err(FreeVpnError::Conflict(format!(
                    "для туннеля {:?} уже есть незавершённая операция обновления",
                    op.target_id
                )));
            }
            normalized.push(op);
        }
        self.pending_ops.extend(normalized);
        Ok(())
    }

    /// Удаляет незавершённую операцию для `(mode, tunnel_id)`, возвращая её при наличии.
    pub fn clear_pending_op(&mut self, mode: TargetMode, tunnel_id: &str) -> Option<PendingTunnelOp> {
        let id = tunnel_id.trim();
        let pos = self
            .pending_ops
            .iter()
            .position(|op| op.target_mode == mode && op.target_id == id)?;
        Some(self.pending_ops.remove(pos))
    }

    /// Удаляет незавершённую операцию только если она совпадает с указанной записью
    /// (защита от снятия чужой конкурентной `pending`-операции при `abort_pending` или завершении).
    pub fn clear_matching_pending_op(&mut self, expected: &PendingTunnelOp) -> bool {
        let id = expected.target_id.trim();
        let Some(pos) = self.pending_ops.iter().position(|op| {
            op.kind == expected.kind
                && op.target_mode == expected.target_mode
                && op.target_id == id
                && op.profile_id == expected.profile_id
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

    /// Синхронизирует имя профиля автопилота после переименования туннеля (`auto_rename`, B41).
    pub fn sync_profile_target_name(
        &mut self,
        mode: TargetMode,
        tunnel_id: &str,
        old_name: &str,
        new_name: &str,
    ) -> bool {
        if old_name.is_empty() || new_name.trim().is_empty() || old_name == new_name {
            return false;
        }
        let mut changed = false;
        for p in &mut self.config.profiles {
            if p.target_mode == mode && p.target_id == tunnel_id && p.name == old_name {
                p.name = new_name.to_owned();
                changed = true;
            }
        }
        changed
    }

    /// Узкое обновление только раздела `config.awg` (B35, B36).
    pub fn set_awg(&mut self, awg: AwgParams) -> AwgParams {
        let normalized = normalize_awg_params(awg);
        self.config.awg = normalized.clone();
        normalized
    }

    /// Добавляет событие в начало кольцевого буфера истории (лимит `MAX_HISTORY`).
    pub fn append_history(&mut self, event: SwapEvent) {
        self.history.insert(0, event);
        if self.history.len() > MAX_HISTORY {
            self.history.truncate(MAX_HISTORY);
        }
    }

    /// Очищает историю; возвращает `true`, если история не была пустой (B47, B48).
    pub fn clear_history(&mut self) -> bool {
        if self.history.is_empty() {
            return false;
        }
        self.history.clear();
        true
    }

    /// Сохраняет агрегированную статистику без оперативных точек `samples` (B46).
    pub fn save_stats(&mut self, stats: &BTreeMap<String, ProfileStats>) {
        self.stats = stats
            .iter()
            .filter(|(k, _)| !k.is_empty())
            .map(|(k, v)| (k.clone(), v.without_samples()))
            .collect();
    }

    /// Сбрасывает статистику выбранного профиля или всех профилей (B47, B48).
    pub fn reset_stats(&mut self, profile_id: Option<&str>, now_unix: i64) {
        match profile_id.map(str::trim).filter(|s| !s.is_empty()) {
            None => {
                for (id, ps) in self.stats.iter_mut() {
                    let ep = ps.current_endpoint.clone();
                    *ps = ProfileStats::fresh(id.clone(), ep, now_unix);
                }
            }
            Some(id) => {
                let ep = self
                    .stats
                    .get(id)
                    .map(|old| old.current_endpoint.clone())
                    .unwrap_or_default();
                self.stats
                    .insert(id.to_owned(), ProfileStats::fresh(id.to_owned(), ep, now_unix));
            }
        }
    }

    /// Сверяет `owned`, `tunnel_accounts` и `pending_ops` со списком живых туннелей ядра,
    /// удаляя ссылки на туннели, удалённые пользователем (B16, B62).
    ///
    /// Возвращает список удалённых записей `TunnelAccount`.
    pub fn reconcile_owned(&mut self, alive_tunnel_ids: &BTreeSet<String>) -> Vec<TunnelAccount> {
        let mut removed = Vec::new();
        let has_stale_owned = self.owned.iter().any(|id| !alive_tunnel_ids.contains(id));
        let has_stale_ta = self
            .tunnel_accounts
            .iter()
            .any(|ta| !alive_tunnel_ids.contains(&ta.tunnel_id));
        let has_stale_pending = self
            .pending_ops
            .iter()
            .any(|op| !alive_tunnel_ids.contains(&op.target_id));

        if !has_stale_owned && !has_stale_ta && !has_stale_pending {
            return removed;
        }

        self.owned.retain(|id| alive_tunnel_ids.contains(id));
        self.pending_ops
            .retain(|op| alive_tunnel_ids.contains(&op.target_id));
        let mut kept = Vec::with_capacity(self.tunnel_accounts.len());
        for ta in self.tunnel_accounts.drain(..) {
            if alive_tunnel_ids.contains(&ta.tunnel_id) {
                kept.push(ta);
            } else {
                removed.push(ta);
            }
        }
        self.tunnel_accounts = kept;
        removed
    }

    /// Удаляет ссылки на один конкретный туннель, удалённый пользователем (`tunnel.deleted`, B16, B62).
    ///
    /// Возвращает признак изменения `ModuleData` и список снятых `TunnelAccount`.
    pub fn remove_deleted_tunnel(&mut self, tunnel_id: &str) -> (bool, Vec<TunnelAccount>) {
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
                removed.push(ta);
            } else {
                kept.push(ta);
            }
        }
        self.tunnel_accounts = kept;
        (true, removed)
    }
}
