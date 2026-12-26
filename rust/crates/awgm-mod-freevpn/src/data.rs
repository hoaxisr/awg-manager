//! Хранилище данных модуля `freevpn` (`AWGM_DATA_FILE`, схема 1, MODULES.md §5).
//!
//! Чтение и атомарная запись выполняются только через `awgm-store`; этот модуль содержит
//! структуру данных, инварианты нормализации и чистые мутации.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::sync::Arc;

use awgm_proto::check::CheckCause;
use awgm_store::{StoreHandle, UpdateError};
use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::error::FreeVpnError;
use crate::proton::ProtonAccount;
use crate::scanner::{is_false, is_zero_u32};
use crate::warp::{
    AwgParams, FreeVpnConfig, TunnelAccount, WarpAccount, normalize_awg_params, normalize_code,
    normalize_config,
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

/// Место сервера `endpoint`, который поставил модуль: код площадки Cloudflare, пусто — неизвестна.
// Без `deny_unknown_fields`: в файле прежних сборок рядом лежит `loc`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Place {
    pub colo: String,
    /// Адрес, к которому место относится: у туннеля с другим сервером оно не показывается.
    pub endpoint: String,
    /// Когда сервер поставлен, секунды Unix; 0 — неизвестно (файл прежних сборок).
    #[serde(default)]
    pub since: u64,
}

impl Place {
    /// `None` — сервер поставил не модуль: он не из поиска (`found`), и площадку никто не назвал.
    pub fn new(colo: &str, endpoint: &str, since: u64, found: bool) -> Option<Self> {
        let colo = normalize_code(colo).or_else(|| found.then(String::new))?;
        Some(Self { colo, endpoint: endpoint.trim().to_owned(), since })
    }

    /// Место сервера ProtonVPN: город (в поле `colo`, сохраняя читаемое название без
    /// 7-символьного усечения кода площадки WARP).
    /// `None` — если адрес или город пусты.
    pub fn for_proton(city: &str, endpoint: &str, since: u64) -> Option<Self> {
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
        (!colo.is_empty()).then_some(Self { colo, endpoint, since })
    }
}

/// Сколько последних смен сервера показывает история туннеля.
pub const HISTORY_MAX: usize = 20;

/// Сколько записей файл держит сверх [`HISTORY_MAX`]: столько смен одной операции могут оказаться
/// отменёнными — неподтверждённая и та, вместо которой вернули прежний сервер.
pub(crate) const HISTORY_SPARE: usize = 2;

/// Итог автоподмены: говорит проверка туннеля в ядре, а не ответ на запись.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Works,
    NotWorking,
}

/// Одна смена сервера. Страны нет: `loc` движка и ядра — страна клиента, а не сервера (B41).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwapRecord {
    /// Секунды Unix.
    pub at: u64,
    pub auto: bool,
    /// Почему сервер сменила автоподмена.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cause: Option<CheckCause>,
    /// Код города, где проверка застала «переехавший» сервер; при других причинах пусто.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub moved_to: Option<String>,
    pub old_endpoint: String,
    pub new_endpoint: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub old_colo: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub colo: String,
    /// Из поиска; 0 — сервер поставлен без него.
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub ping_ms: u32,
    /// Только у автоподмены: пусто — итога ещё нет.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub verdict: Option<Verdict>,
    /// Сервер сменили раньше, чем проверка о нём сказала: итога не будет.
    #[serde(default, skip_serializing_if = "is_false")]
    pub closed: bool,
    /// Ядро не сказало, принят ли сервер. Скажет следующее чтение туннеля ([`ModuleData::settle_swap`]).
    #[serde(default, skip_serializing_if = "is_false")]
    pub unsure: bool,
}

impl SwapRecord {
    /// Поставила автоподмена, а итога ещё нет.
    fn awaits_verdict(&self) -> bool {
        self.auto && self.verdict.is_none() && !self.closed
    }

    /// Сервер этой записи не ответил, и та же операция поставила следующий: смена одна.
    fn moved_on(&mut self, next: SwapRecord) {
        let old_endpoint = std::mem::take(&mut self.old_endpoint);
        let old_colo = std::mem::take(&mut self.old_colo);
        *self = SwapRecord { old_endpoint, old_colo, ..next };
    }
}

/// Смены сервера одного туннеля.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct SwapLog {
    /// За всё время, а не только в `items`.
    pub total: u32,
    /// Новые — в конце.
    pub items: Vec<SwapRecord>,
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
    /// Отпечатки маскировок, которые модуль собрал сам; ключ — id туннеля.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub masks: BTreeMap<String, String>,
    /// История смен сервера своих туннелей; ключ — id туннеля.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub swaps: BTreeMap<String, SwapLog>,
    /// Туннели, у которых автоподмена выключена.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub autoswap_off: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_create: Option<PendingCreate>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub pending_retire: Vec<WarpAccount>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proton: Option<ProtonAccount>,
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
            masks: BTreeMap::new(),
            swaps: BTreeMap::new(),
            autoswap_off: BTreeSet::new(),
            pending_create: None,
            pending_retire: Vec::new(),
            proton: None,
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

    /// Запоминает место сервера своего туннеля. `None` — неизвестно: прежняя запись остаётся,
    /// к другому адресу она не относится. Сервер тот же — `since` прежний.
    pub fn set_place(&mut self, tunnel_id: &str, place: Option<Place>) {
        if let Some(mut place) = place
            && self.is_owned(tunnel_id)
        {
            if let Some(old) = self.place_of(tunnel_id, &place.endpoint)
                && old.since != 0
            {
                place.since = old.since;
            }
            self.places.insert(tunnel_id.to_owned(), place);
        }
    }

    /// Дописывает смену сервера своего туннеля в историю. `again` — прежний сервер той же операции не
    /// ответил, и она поставила следующий: смена одна, в записи остаётся последний. Встал ли он,
    /// неизвестно (`unsure`) — запись о прежнем ждёт рядом.
    pub fn record_swap(&mut self, tunnel_id: &str, record: SwapRecord, again: bool) {
        if !self.is_owned(tunnel_id) {
            return;
        }
        self.settle_swap(tunnel_id, &record.old_endpoint);
        let log = self.swaps.entry(tunnel_id.to_owned()).or_default();
        if let Some(last) = log.items.last_mut() {
            if !again || last.new_endpoint != record.old_endpoint {
                last.closed |= last.awaits_verdict();
            } else if !record.unsure {
                last.moved_on(record);
                return;
            }
        }
        log.total = log.total.saturating_add(1);
        log.items.push(record);
        let extra = log.items.len().saturating_sub(HISTORY_MAX + HISTORY_SPARE);
        log.items.drain(..extra);
    }

    /// Отменяет смену, последним сервером которой был `from`: туннелю вернули прежний, с его местом и
    /// отпечатком маскировки.
    pub fn undo_swap(&mut self, id: &str, from: &str, place: Option<Place>, mask: Option<String>) {
        match place {
            Some(place) => self.places.insert(id.to_owned(), place),
            None => self.places.remove(id),
        };
        self.set_mask(id, mask);
        if let Some(log) = self.swaps.get_mut(id)
            && log.items.last().is_some_and(|r| r.auto && r.new_endpoint == from)
        {
            log.items.pop();
            log.total = log.total.saturating_sub(1);
        }
    }

    /// Когда туннелю поставлен сервер `endpoint`; `None` — неизвестно. Место есть не у каждого
    /// сервера: без площадки говорит последняя смена.
    pub fn server_since(&self, tunnel_id: &str, endpoint: &str) -> Option<u64> {
        let place = self.place_of(tunnel_id, endpoint).map(|p| p.since).filter(|at| *at != 0);
        let swap = || {
            let last = self.swaps.get(tunnel_id)?.items.last()?;
            (last.new_endpoint == endpoint).then_some(last.at)
        };
        place.or_else(swap)
    }

    /// Ждёт ли итога хоть одна автоподмена.
    pub fn awaits_verdict(&self) -> bool {
        self.swaps
            .values()
            .any(|log| log.items.last().is_some_and(SwapRecord::awaits_verdict))
    }

    /// Ждёт ли итога автоподмена, которая поставила туннелю его нынешний сервер `endpoint`.
    pub fn awaits_verdict_of(&self, tunnel_id: &str, endpoint: &str) -> bool {
        self.swaps
            .get(tunnel_id)
            .and_then(|log| log.items.last())
            .is_some_and(|r| r.awaits_verdict() && r.new_endpoint == endpoint)
    }

    /// Пишет итог автоподмены, которая поставила `endpoint`. Сервер с тех пор сменили — итог уже не
    /// о нём, писать нечего.
    pub fn set_verdict(&mut self, tunnel_id: &str, endpoint: &str, verdict: Verdict) {
        if self.awaits_verdict_of(tunnel_id, endpoint)
            && let Some(last) = self.swaps.get_mut(tunnel_id).and_then(|l| l.items.last_mut())
        {
            last.verdict = Some(verdict);
        }
    }

    /// Итога автоподмены, поставившей `endpoint`, не будет: туннель выключен либо проверка не идёт.
    pub fn close_swap(&mut self, tunnel_id: &str, endpoint: &str) {
        if self.awaits_verdict_of(tunnel_id, endpoint)
            && let Some(last) = self.swaps.get_mut(tunnel_id).and_then(|l| l.items.last_mut())
        {
            last.closed = true;
        }
    }

    /// Сводит последнюю запись с тем, что у туннеля стоит `endpoint`; `true` — запись изменилась.
    /// Сервера, о котором ждали итога, больше нет — она закрыта. Если же неизвестно было, встал ли он,
    /// а стоит прежний, смены не было: записи нет, и снова ждёт итога та, что была до неё.
    pub fn settle_swap(&mut self, tunnel_id: &str, endpoint: &str) -> bool {
        let Some(log) = self.swaps.get_mut(tunnel_id) else {
            return false;
        };
        let Some(mut last) = log.items.pop_if(|r| r.unsure) else {
            let stale = |r: &&mut SwapRecord| r.awaits_verdict() && r.new_endpoint != endpoint;
            return log.items.last_mut().filter(stale).map(|r| r.closed = true).is_some();
        };
        if endpoint == last.old_endpoint {
            log.total = log.total.saturating_sub(1);
            return true;
        }
        last.unsure = false;
        last.closed = endpoint != last.new_endpoint;
        // Открытая предыдущая — той же операции: чужую закрыла бы `record_swap`.
        match log.items.last_mut().filter(|r| r.awaits_verdict()) {
            Some(first) => {
                first.moved_on(last);
                log.total = log.total.saturating_sub(1);
            }
            None => log.items.push(last),
        }
        true
    }

    /// Запоминает отпечаток собранной модулем маскировки туннеля; `None` — маскировка дана
    /// пользователем, восстановить её модуль не сможет.
    pub fn set_mask(&mut self, tunnel_id: &str, print: Option<String>) {
        match print {
            Some(print) if self.is_owned(tunnel_id) => {
                self.masks.insert(tunnel_id.to_owned(), print);
            }
            _ => {
                self.masks.remove(tunnel_id);
            }
        }
    }

    /// Место сервера `endpoint` туннеля, если оно известно.
    pub fn place_of(&self, tunnel_id: &str, endpoint: &str) -> Option<&Place> {
        self.places
            .get(tunnel_id)
            .filter(|p| p.endpoint == endpoint)
    }

    /// Площадка сервера `endpoint`: `Some("")` — неизвестна, `None` — сервер поставил не модуль. Если об
    /// исходе `PUT` ядро не сказало, места нет, а запись истории есть.
    pub fn colo_of(&self, tunnel_id: &str, endpoint: &str) -> Option<&str> {
        let swap = || {
            let last = self.swaps.get(tunnel_id)?.items.last()?;
            (last.auto && last.new_endpoint == endpoint).then_some(last.colo.as_str())
        };
        self.place_of(tunnel_id, endpoint).map(|p| p.colo.as_str()).or_else(swap)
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

    /// Сверяет `owned` и всё, что хранится по id туннеля, со списком живых туннелей ядра; `true` —
    /// в `pending_retire` появились аккаунты исчезнувших туннелей.
    pub fn reconcile_owned(&mut self, alive_tunnel_ids: &BTreeSet<String>) -> bool {
        self.drop_tunnels(|id| !alive_tunnel_ids.contains(id))
    }

    /// Удаляет ссылки на туннель по событию `tunnel.deleted`.
    pub fn remove_deleted_tunnel(&mut self, tunnel_id: &str) {
        self.drop_tunnels(|id| id == tunnel_id);
    }

    fn drop_tunnels(&mut self, gone: impl Fn(&str) -> bool) -> bool {
        self.owned.retain(|id| !gone(id));
        self.places.retain(|id, _| !gone(id));
        self.masks.retain(|id, _| !gone(id));
        self.swaps.retain(|id, _| !gone(id));
        self.autoswap_off.retain(|id| !gone(id));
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
}

/// Города, выход в которых проверка ядра считает провалом: пропускаемые, кроме `colo` — города, с
/// которым сервер поставлен. Поиск пропускаемых не выдаёт, такой город там — выбор пользователя. `None` —
/// сервер поставил не модуль: города никто не выбирал, судить по нему нельзя.
/// По алфавиту: список сверяется с тем, что стоит в ядре.
pub fn exclusions_for(config: &FreeVpnConfig, colo: Option<&str>) -> Vec<String> {
    let Some(colo) = colo else {
        return Vec::new();
    };
    let mut out: Vec<String> =
        config.exclude_colos.iter().filter(|c| *c != colo).cloned().collect();
    out.sort_unstable();
    out
}

/// [`exclusions_for`] своего туннеля с сервером `endpoint`.
pub fn check_exclusions(d: &ModuleData, tunnel_id: &str, endpoint: &str) -> Vec<String> {
    exclusions_for(&d.config, d.colo_of(tunnel_id, endpoint))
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

#[cfg(test)]
mod tests {
    use super::*;

    fn record(n: u32) -> SwapRecord {
        SwapRecord {
            at: u64::from(n),
            auto: false,
            cause: None,
            moved_to: None,
            old_endpoint: String::new(),
            new_endpoint: format!("s{n}"),
            old_colo: String::new(),
            colo: String::new(),
            ping_ms: 0,
            verdict: None,
            closed: false,
            unsure: false,
        }
    }

    // B69: счётчик — за всё время, записей — 20 последних. Мутация: чистить с конца / `total` по
    // длине списка → красный.
    #[test]
    fn history_keeps_20_and_total() {
        let mut d = ModuleData::default();
        d.record_swap("t-1", record(0), false);
        assert!(d.swaps.is_empty(), "туннель не свой");
        d.mark_owned("t-1".to_owned());
        for n in 1..=25 {
            d.record_swap("t-1", record(n), false);
        }
        let log = &d.swaps["t-1"];
        assert_eq!((log.total, log.items.len()), (25, HISTORY_MAX + HISTORY_SPARE));
        assert_eq!((log.items[0].at, log.items[21].at), (4, 25));
    }

    // B69: снятые смены (не вставший сервер, затем возврат прежнего) не стоят полной истории старых записей.
    // Мутация: запас 1 / без запаса → красный.
    #[test]
    fn undone_swaps_keep_old_records() {
        let mut d = ModuleData::default();
        d.mark_owned("t-1".to_owned());
        for n in 1..=20 {
            d.record_swap("t-1", record(n), false);
        }
        let before = d.swaps.clone();
        let swap = |n, unsure| SwapRecord {
            auto: true,
            unsure,
            old_endpoint: format!("s{}", n - 1),
            ..record(n)
        };
        d.record_swap("t-1", swap(21, false), false);
        d.record_swap("t-1", swap(22, true), true);
        assert!(d.settle_swap("t-1", "s21"));
        d.undo_swap("t-1", "s21", None, None);
        assert_eq!(d.swaps, before);
    }

    // B69: следующая смена закрывает запись, чей итог так и не пришёл. Мутация: не закрывать → красный.
    #[test]
    fn next_swap_closes_the_last_one() {
        let mut d = ModuleData::default();
        d.mark_owned("t-1".to_owned());
        for (n, auto) in [(1, true), (2, true), (3, false), (4, false)] {
            let old_endpoint = format!("s{}", n - 1);
            d.record_swap("t-1", SwapRecord { auto, old_endpoint, ..record(n) }, false);
        }
        let closed: Vec<bool> = d.swaps["t-1"].items.iter().map(|r| r.closed).collect();
        assert_eq!(closed, [true, true, false, false]);
        assert!(!d.awaits_verdict());
    }

    // B69: исход `PUT` неизвестен (`unsure`), решает следующее чтение. Прежний адрес — смены не было, и запись
    // до неё не тронута; новый или третий — смена одна на операцию. Человек, вернувший прежний сервер после
    // подтверждённой смены, её не стирает. Мутация: снимать и подтверждённую / оставлять предыдущую
    // открытой → красный.
    #[test]
    fn unsure_swap_is_settled_by_the_next_read() {
        let swap = |old: &str, new: &str, unsure| SwapRecord {
            auto: true,
            unsure,
            old_endpoint: old.to_owned(),
            new_endpoint: new.to_owned(),
            ..record(1)
        };
        let begun = || {
            let mut d = ModuleData::default();
            d.mark_owned("t-1".to_owned());
            d.record_swap("t-1", swap("a", "b", false), false);
            d.record_swap("t-1", swap("b", "c", true), true);
            d
        };
        let seen = |d: &ModuleData| {
            let log = &d.swaps["t-1"];
            let rows = log.items.iter();
            let rows = rows.map(|r| (r.old_endpoint.clone(), r.new_endpoint.clone(), r.closed));
            (log.total, rows.collect::<Vec<_>>())
        };
        let one = |new: &str, closed| (1, vec![("a".to_owned(), new.to_owned(), closed)]);
        for (endpoint, want) in [("b", one("b", false)), ("c", one("c", false)), ("x", one("c", true))] {
            let mut d = begun();
            assert!(d.settle_swap("t-1", endpoint));
            assert_eq!(seen(&d), want, "{endpoint}");
            assert!(!d.settle_swap("t-1", endpoint), "второй раз сводить нечего: {endpoint}");
        }
        let mut d = begun();
        d.settle_swap("t-1", "c");
        assert!(d.settle_swap("t-1", "a"));
        assert_eq!(seen(&d), one("c", true));

        // Следующую смену пишут раньше, чем туннель прочли: сводит она сама.
        let mut d = begun();
        d.record_swap("t-1", swap("b", "d", false), false);
        let rows = [("a", "b", true), ("b", "d", false)];
        assert_eq!(seen(&d), (2, rows.map(|(o, n, c)| (o.to_owned(), n.to_owned(), c)).to_vec()));
    }

    // Файл прежней сборки: ни одного нового поля, `loc` у места, `autoRename` в настройках.
    // Мутация: снять `default` у нового поля / вернуть `deny_unknown_fields` настройкам → красный.
    #[test]
    fn old_data_file_loads() {
        let d: ModuleData = serde_json::from_str(
            r#"{"schema":1,"tunnelAccounts":[],"config":{"autoRename":true,"awg":{}},"owned":["t-1"],
                "places":{"t-1":{"colo":"HEL","loc":"FI","endpoint":"a"}}}"#,
        )
        .unwrap();
        assert_eq!((d.places["t-1"].colo.as_str(), d.places["t-1"].since), ("HEL", 0));
        assert!(d.swaps.is_empty() && d.autoswap_off.is_empty());
        let out = serde_json::to_string(&d).unwrap();
        for gone in ["autoRename", "swaps", "autoswapOff"] {
            assert!(!out.contains(gone), "{gone}: {out}");
        }
    }
}
