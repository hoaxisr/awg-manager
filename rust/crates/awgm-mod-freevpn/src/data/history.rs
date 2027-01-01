//! Место туннеля и история смен серверов.

use super::*;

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
    /// Туннель работал, но отвечал за столько мс (B87); `cause` тогда пуста.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub slow_ms: Option<u32>,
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
    /// Вместе с сервером туннель получил новый ключ: прежний Cloudflare не принял.
    #[serde(default, skip_serializing_if = "is_false")]
    pub new_key: bool,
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
        let new_key = self.new_key || next.new_key;
        *self = SwapRecord { old_endpoint, old_colo, new_key, ..next };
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
impl ModuleData {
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
            && log.items.last().is_some_and(|r| r.new_endpoint == from)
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

    /// Автоподмена, которая поставила туннелю его нынешний сервер `endpoint` и ждёт итога.
    pub fn awaiting_swap(&self, tunnel_id: &str, endpoint: &str) -> Option<&SwapRecord> {
        let last = self.swaps.get(tunnel_id)?.items.last()?;
        (last.awaits_verdict() && last.new_endpoint == endpoint).then_some(last)
    }

    /// Пишет итог автоподмены, которая поставила `endpoint`. Сервер с тех пор сменили — итог уже не
    /// о нём, писать нечего.
    pub fn set_verdict(&mut self, tunnel_id: &str, endpoint: &str, verdict: Verdict) {
        if self.awaiting_swap(tunnel_id, endpoint).is_some()
            && let Some(last) = self.swaps.get_mut(tunnel_id).and_then(|l| l.items.last_mut())
        {
            last.verdict = Some(verdict);
        }
    }

    /// Итога автоподмены, поставившей `endpoint`, не будет: туннель выключен либо проверка не идёт.
    pub fn close_swap(&mut self, tunnel_id: &str, endpoint: &str) {
        if self.awaiting_swap(tunnel_id, endpoint).is_some()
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
}
