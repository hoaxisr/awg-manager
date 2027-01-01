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

mod history;
mod ifaces;
mod rekey;
pub use history::{HISTORY_MAX, Place, SwapLog, SwapRecord, Verdict};
pub(crate) use history::HISTORY_SPARE;
pub(crate) use ifaces::{Ifaces, moved_ifaces};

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
    /// Туннели, получившие новый ключ за обрыв, который ещё не кончился: второго не будет (B68). На диске —
    /// чтобы перезапуск модуля посреди обрыва не дал ещё один; история смен конца обрыва не помнит.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    pub renewed_keys: BTreeSet<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pending_create: Option<PendingCreate>,
    /// Новые ключи туннелей, о которых ядро ещё не сказало, встали ли они; ключ — id туннеля.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub pending_rekeys: BTreeMap<String, WarpAccount>,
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
            renewed_keys: BTreeSet::new(),
            pending_create: None,
            pending_rekeys: BTreeMap::new(),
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

    /// Забывает, что вёл эти туннели (B92). Учётные записи живых остаются: их ключи могут быть в деле.
    pub fn release_tunnels(&mut self, gone: impl Fn(&str) -> bool) {
        self.owned.retain(|id| !gone(id));
        self.places.retain(|id, _| !gone(id));
        self.masks.retain(|id, _| !gone(id));
        self.swaps.retain(|id, _| !gone(id));
        self.autoswap_off.retain(|id| !gone(id));
        self.renewed_keys.retain(|id| !gone(id));
    }

    fn drop_tunnels(&mut self, gone: impl Fn(&str) -> bool) -> bool {
        self.release_tunnels(&gone);
        let (removed, kept): (Vec<_>, Vec<_>) = std::mem::take(&mut self.tunnel_accounts)
            .into_iter()
            .partition(|ta| gone(&ta.tunnel_id));
        self.tunnel_accounts = kept;
        let ids: Vec<String> = self.pending_rekeys.keys().filter(|id| gone(id)).cloned().collect();
        let fresh = ids.iter().filter_map(|id| self.pending_rekeys.remove(id));
        let left: Vec<_> = removed.into_iter().map(|ta| ta.account).chain(fresh).collect();
        let mut added = false;
        for account in left {
            added |= self.push_pending_retire(account);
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
            slow_ms: None,
            moved_to: None,
            old_endpoint: String::new(),
            new_endpoint: format!("s{n}"),
            old_colo: String::new(),
            colo: String::new(),
            ping_ms: 0,
            verdict: None,
            closed: false,
            unsure: false,
            new_key: false,
        }
    }

    // Мутация: признак нового ключа переживает туннель → красный.
    #[test]
    fn deleted_tunnel_takes_its_renewed_key_mark() {
        let mut d = ModuleData::default();
        d.renewed_keys.extend(["t-1".to_owned(), "t-2".to_owned()]);
        d.remove_deleted_tunnel("t-1");
        assert_eq!(d.renewed_keys.into_iter().collect::<Vec<_>>(), ["t-2"]);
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
        for gone in ["autoRename", "swaps", "autoswapOff", "renewedKeys"] {
            assert!(!out.contains(gone), "{gone}: {out}");
        }
    }
}
