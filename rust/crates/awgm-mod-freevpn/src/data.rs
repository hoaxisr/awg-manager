//! Хранилище данных модуля `freevpn` (`AWGM_DATA_FILE`, схема 1, MODULES.md §5).
//!
//! Чтение и атомарная запись выполняются только через `awgm-store`; этот модуль содержит
//! структуру данных, инварианты нормализации и чистые мутации.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use awgm_store::{StoreHandle, UpdateError};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::error::FreeVpnError;
use crate::proton::{ProtonAccount, ProtonTunnel};
use crate::warp::{
    AwgParams, FreeVpnConfig, TargetMode, TunnelAccount, WarpAccount, normalize_awg_params,
    normalize_code, normalize_config,
};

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

/// Место сервера `endpoint`: код площадки Cloudflare и код страны; пустая строка — неизвестно.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct Place {
    pub colo: String,
    pub loc: String,
    /// Адрес, к которому место относится: у туннеля с другим сервером оно не показывается.
    pub endpoint: String,
}

impl Place {
    /// `None` — о месте не известно ничего.
    pub fn new(colo: &str, loc: &str, endpoint: &str) -> Option<Self> {
        let place = Self {
            colo: normalize_code(colo).unwrap_or_default(),
            loc: normalize_code(loc).unwrap_or_default(),
            endpoint: endpoint.trim().to_owned(),
        };
        (!place.colo.is_empty() || !place.loc.is_empty()).then_some(place)
    }

    /// Место сервера ProtonVPN: город (в поле `colo`, сохраняя читаемое название без
    /// 7-символьного усечения кода площадки WARP) и код страны (`loc`).
    /// `None` — если адрес пуст либо о месте ничего не известно.
    pub fn for_proton(city: &str, country: &str, endpoint: &str) -> Option<Self> {
        let endpoint = endpoint.trim().to_owned();
        if endpoint.is_empty() {
            return None;
        }
        let colo: String = city
            .chars()
            .map(|c| if c.is_control() { ' ' } else { c })
            .collect::<String>()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ")
            .chars()
            .take(64)
            .collect();
        let loc = normalize_code(country).unwrap_or_default();
        (!colo.is_empty() || !loc.is_empty()).then_some(Self {
            colo,
            loc,
            endpoint,
        })
    }
}

/// Состояние `AWGM_DATA_FILE` (схема 1). Секреты хранятся только внутри `WarpAccount`
/// и `PendingKey`, скрыты в `Debug` и затираются в `Drop`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ModuleData {
    pub schema: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub account: Option<WarpAccount>,
    /// Дополнительная учётная запись WARP для сканера, чтобы не прерывать связь туннелей.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub scan_account: Option<WarpAccount>,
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
    /// Место сервера своих туннелей; ключ — id туннеля.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub places: BTreeMap<String, Place>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_create: Option<PendingCreate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_retire: Vec<WarpAccount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proton: Option<ProtonAccount>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub proton_tunnels: Vec<ProtonTunnel>,
}

impl Default for ModuleData {
    fn default() -> Self {
        Self {
            schema: DATA_SCHEMA_VERSION,
            account: None,
            scan_account: None,
            pending_key: None,
            pending_register: None,
            tunnel_accounts: Vec::new(),
            config: FreeVpnConfig::default(),
            owned: Vec::new(),
            places: BTreeMap::new(),
            pending_create: None,
            pending_retire: Vec::new(),
            proton: None,
            proton_tunnels: Vec::new(),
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

        let mut seen_pt = BTreeSet::new();
        let mut clean_pt = Vec::with_capacity(self.proton_tunnels.len());
        for mut pt in std::mem::take(&mut self.proton_tunnels) {
            pt.tunnel_id = pt.tunnel_id.trim().to_owned();
            pt.public_key = pt.public_key.trim().to_owned();
            if !pt.tunnel_id.is_empty()
                && !pt.public_key.is_empty()
                && seen_pt.insert((pt.tunnel_mode, pt.tunnel_id.clone()))
            {
                clean_pt.push(pt);
            }
        }
        self.proton_tunnels = clean_pt;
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

    /// Запоминает место сервера своего туннеля. `None` — неизвестно: прежняя запись остаётся,
    /// к другому адресу она не относится.
    pub fn set_place(&mut self, tunnel_id: &str, place: Option<Place>) {
        if let Some(place) = place
            && self.is_owned(tunnel_id)
        {
            self.places.insert(tunnel_id.to_owned(), place);
        }
    }

    /// Место сервера `endpoint` туннеля, если оно известно.
    pub fn place_of(&self, tunnel_id: &str, endpoint: &str) -> Option<&Place> {
        self.places
            .get(tunnel_id)
            .filter(|p| p.endpoint == endpoint)
    }

    /// Проверяет, совпадает ли аккаунт с текущим основным слотом (защищает от снятия регистрации
    /// основного аккаунта при удалении туннеля, созданного с `reuseAccount=true`).
    pub fn is_primary_account(&self, acct: &WarpAccount) -> bool {
        let Some(primary) = &self.account else {
            return false;
        };
        same_account_identity(primary, acct)
    }

    /// Проверяет, принадлежит ли аккаунт основному или выделенному слоту сканера.
    pub fn is_stored_slot_account(&self, acct: &WarpAccount) -> bool {
        if self.is_primary_account(acct) {
            return true;
        }
        self.scan_account
            .as_ref()
            .is_some_and(|scan| same_account_identity(scan, acct))
    }

    /// Сохраняет нормализованные параметры маскировки AWG в конфигурации.
    pub fn set_awg(&mut self, awg: AwgParams) -> AwgParams {
        let norm = normalize_awg_params(awg);
        self.config.awg = norm.clone();
        norm
    }

    /// Проверяет, закреплён ли аккаунт за каким-либо известным живым туннелем.
    pub fn uses_tunnel_account(&self, acct: &WarpAccount) -> bool {
        self.tunnel_accounts
            .iter()
            .any(|ta| same_account_identity(&ta.account, acct))
    }

    /// Ставит аккаунт в долговечную очередь снятия на диске, если его можно снять удалённо,
    /// он не относится к рабочему основному слоту, слоту сканера или живому туннелю и ещё не в очереди.
    pub fn push_pending_retire(&mut self, acct: WarpAccount) -> bool {
        if !acct.can_retire_remotely()
            || self.is_stored_slot_account(&acct)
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

    /// Сверяет `owned`, `places`, `proton_tunnels` и `tunnel_accounts` со списком живых туннелей
    /// ядра; `true` — в `pending_retire` появились аккаунты исчезнувших туннелей.
    pub fn reconcile_owned(&mut self, alive_tunnel_ids: &BTreeSet<String>) -> bool {
        self.drop_tunnels(|id| !alive_tunnel_ids.contains(id))
    }

    /// Удаляет ссылки на туннель по событию `tunnel.deleted`.
    pub fn remove_deleted_tunnel(&mut self, tunnel_id: &str) {
        self.drop_tunnels(|id| id == tunnel_id);
    }

    fn drop_tunnels(&mut self, gone: impl Fn(&str) -> bool) -> bool {
        self.owned.retain(|id| !gone(id));
        self.proton_tunnels.retain(|pt| !gone(&pt.tunnel_id));
        self.places.retain(|id, _| !gone(id));
        let (removed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.tunnel_accounts)
            .into_iter()
            .partition(|ta| gone(&ta.tunnel_id));
        self.tunnel_accounts = kept;
        let mut added = false;
        for ta in removed {
            added |= self.push_pending_retire(ta.account);
        }
        added
    }

    /// Все открытые ключи текущей учётной записи ProtonVPN (действующий + непереведённые прежние).
    pub fn proton_keys(&self) -> Vec<String> {
        self.proton
            .as_ref()
            .map(ProtonAccount::all_keys)
            .unwrap_or_default()
    }

    /// Проверяет, привязан ли туннель к ProtonVPN по сохранённой карте `proton_tunnels`.
    pub fn is_proton_tunnel(&self, mode: TargetMode, tunnel_id: &str) -> bool {
        let id = tunnel_id.trim();
        !id.is_empty()
            && self
                .proton_tunnels
                .iter()
                .any(|pt| pt.tunnel_mode == mode && pt.tunnel_id == id)
    }

    /// Сохраняет или обновляет устойчивую связь «туннель ProtonVPN → открытый ключ».
    pub fn bind_proton_tunnel(&mut self, mode: TargetMode, tunnel_id: String, public_key: String) {
        let id = tunnel_id.trim().to_owned();
        let key = public_key.trim().to_owned();
        if id.is_empty() || key.is_empty() {
            return;
        }
        self.proton_tunnels
            .retain(|pt| !(pt.tunnel_mode == mode && pt.tunnel_id == id));
        self.proton_tunnels.push(ProtonTunnel {
            tunnel_mode: mode,
            tunnel_id: id,
            public_key: key,
        });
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
