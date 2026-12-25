//! Исходящие каналы (egress): валидация, сохранение пароля SOCKS5,
//! классификация состояния и каталог/разрешение выходов мастера.
//!
//! Покрывает пункты `B23`, `B32`, `B33`, `B34`, `B36`, `B37`.

use std::collections::{BTreeMap, BTreeSet};
use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::secret::SecretString;

/// Максимальная длина имени Linux-интерфейса в настройках upstream (`B32`).
pub const MAX_UPSTREAM_DEVICE_LEN: usize = 32;

/// Длительность охлаждения отказавшего исходящего канала в секундах (`B35`).
pub const UPSTREAM_COOLDOWN_SECS: i64 = 20;

/// Таймаут одной попытки при единственном активном исходящем канале в секундах (`B35`).
pub const UPSTREAM_SINGLE_ATTEMPT_TIMEOUT_SECS: u64 = 10;

/// Таймаут одной попытки при нескольких активных исходящих каналах в секундах (`B35`).
pub const UPSTREAM_MULTI_ATTEMPT_TIMEOUT_SECS: u64 = 5;

/// Максимальный допустимый вес исходящего канала (`B32`, `B35`).
pub const MAX_UPSTREAM_POOL_WEIGHT: u32 = 65_535;

/// Верхняя граница числа записей в пуле выбора исходящих каналов (`B35`).
pub const MAX_UPSTREAM_POOL_ENTRIES: usize = 64;

/// Сообщение о снятом режиме «по правилам роутера» (`B37`).
pub const FIRC_ROUTER_RETIRED_MESSAGE: &str =
    "Выход по правилам AWGM Route больше не поддерживается";

/// Сообщение об устаревшем режиме Mihomo SOCKS (`B37`).
pub const LEGACY_EGRESS_LABEL: &str = "Устаревший выход — требуется выбор";

/// Ошибка проверки или разрешения исходящего канала (`B32`, `B34`, `B37`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum EgressError {
    /// Некорректный вес канала (допустим диапазон `1..=65535`).
    #[error("вес исходящего канала #{index} должен быть в диапазоне 1..65535")]
    InvalidWeight { index: usize },
    /// Некорректное имя сетевого интерфейса.
    #[error("некорректное имя интерфейса '{device}'")]
    InvalidDeviceName { device: String },
    /// Некорректный адрес SOCKS5 (`host:port` с портом `1..=65535`).
    #[error("некорректный адрес SOCKS5 в канале #{index}: ожидается host:port")]
    InvalidSocks5Address { index: usize },
    /// Неподдерживаемый тип исходящего канала.
    #[error("неподдерживаемый тип исходящего канала '{kind}'")]
    UnsupportedType { kind: String },
    /// Ни один исходящий канал не включён.
    #[error("должен быть включён хотя бы один исходящий канал")]
    NoEnabledUpstream,
    /// Ни один из включённых исходящих каналов не прошёл проверку доступности (`B34`).
    #[error("ни один включённый исходящий канал не доступен: {reason}")]
    AllUpstreamsUnavailable { reason: String },
    /// Выбран снятый режим `firc:router`/`router` (`B37`).
    #[error("{FIRC_ROUTER_RETIRED_MESSAGE}")]
    FircRouterRetired,
    /// Выбран устаревший режим `mihomo:1099`/`socks` (`B37`).
    #[error("{LEGACY_EGRESS_LABEL} ({egress_id}): выберите прямой выход (WAN) или конкретный туннель")]
    LegacyEgressRetired { egress_id: String },
    /// Выбран серверный или служебный интерфейс (`B37`).
    #[error("интерфейс '{egress_id}' является серверным или служебным и не может использоваться как выход")]
    InternalOrServerInterface { egress_id: String },
    /// Системный туннель не имеет разрешённого интерфейса ядра (`B37`).
    #[error("туннель '{tunnel_id}' не имеет разрешённого интерфейса ядра")]
    MissingKernelInterface { tunnel_id: String },
    /// Туннель деградировал или недоступен (`B37`).
    #[error("туннель '{iface}' недоступен (статус: {status})")]
    TunnelDegraded { iface: String, status: String },
    /// Интерфейс туннеля остановлен (`DOWN`, `B37`).
    #[error("интерфейс туннеля '{iface}' остановлен (DOWN)")]
    InterfaceDown { iface: String },
}

/// Тип исходящего канала (`B32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpstreamKind {
    /// Прямой выход через WAN или указанный Linux-интерфейс.
    Direct,
    /// Выход через SOCKS5-прокси.
    Socks5,
}

/// Внутреннее описание исходящего канала (может содержать пароль SOCKS5).
///
/// Пароль хранится в `SecretString` и скрыт в `Debug` (`B23`, `B32`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpstreamSpec {
    /// Идентификатор канала.
    #[serde(default)]
    pub id: String,
    /// Тип канала (`direct` или `socks5`).
    pub kind: UpstreamKind,
    /// Опциональное имя Linux-интерфейса для `direct`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
    /// Адрес `host:port` для `socks5`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
    /// Опциональный логин `socks5`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    /// Опциональный пароль `socks5` (никогда не отдаётся в публичных ответах).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretString>,
    /// Вес канала (`1..=65535`; `0` нормализуется в `1`).
    #[serde(default)]
    pub weight: u32,
    /// Признак активности канала.
    #[serde(default)]
    pub enabled: bool,
}

impl UpstreamSpec {
    /// Строит публичное представление без поля пароля (`B23`).
    pub fn to_public(&self) -> PublicUpstreamSpec {
        PublicUpstreamSpec {
            id: self.id.clone(),
            kind: self.kind,
            device: self.device.clone(),
            address: self.address.clone(),
            username: self.username.clone(),
            password_set: self.password.as_ref().is_some_and(|p| !p.is_empty()),
            weight: self.weight,
            enabled: self.enabled,
        }
    }

    /// Проверяет, задан ли непустой пароль.
    pub fn has_password(&self) -> bool {
        self.password.as_ref().is_some_and(|p| !p.is_empty())
    }
}

/// Публичное представление исходящего канала (`B23`).
///
/// Поле пароля отсутствует на уровне типов — передаётся только булевый признак `passwordSet`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct PublicUpstreamSpec {
    /// Идентификатор канала.
    pub id: String,
    /// Тип канала.
    pub kind: UpstreamKind,
    /// Имя Linux-интерфейса (для `direct`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
    /// Адрес `host:port` (для `socks5`).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
    /// Логин `socks5`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    /// Признак наличия сохранённого пароля SOCKS5.
    pub password_set: bool,
    /// Вес канала.
    pub weight: u32,
    /// Признак активности.
    pub enabled: bool,
}

/// Нормализует список исходящих каналов (`B32`).
///
/// Значение `device == "direct"` приводится к `""`, вес `0` — к `1`, пустой `id` — к `"up-<N>"`.
pub fn normalize_upstreams(list: &[UpstreamSpec]) -> Vec<UpstreamSpec> {
    list.iter()
        .enumerate()
        .map(|(idx, u)| {
            let mut dev = u.device.trim().to_owned();
            if dev == "direct" {
                dev.clear();
            }
            let id = {
                let trimmed = u.id.trim();
                if trimmed.is_empty() {
                    format!("up-{}", idx + 1)
                } else {
                    trimmed.to_owned()
                }
            };
            let weight = if u.weight == 0 { 1 } else { u.weight };
            let password = u.password.clone().filter(|p| !p.is_empty());
            UpstreamSpec {
                id,
                kind: u.kind,
                device: dev,
                address: u.address.trim().to_owned(),
                username: u.username.trim().to_owned(),
                password,
                weight,
                enabled: u.enabled,
            }
        })
        .collect()
}

/// Проверяет список исходящих каналов (`B32`).
///
/// Пустой список допустим (в этом случае используется fallback из `upstream_device`).
pub fn validate_upstreams(list: &[UpstreamSpec]) -> Result<(), EgressError> {
    if list.is_empty() {
        return Ok(());
    }
    let mut enabled_count = 0usize;
    for (idx, u) in list.iter().enumerate() {
        let num = idx + 1;
        let weight = if u.weight == 0 { 1 } else { u.weight };
        if !(1..=65535).contains(&weight) {
            return Err(EgressError::InvalidWeight { index: num });
        }
        match u.kind {
            UpstreamKind::Direct => {
                let dev = u.device.trim();
                if !dev.is_empty() && dev != "direct" && !is_valid_upstream_device_name(dev) {
                    return Err(EgressError::InvalidDeviceName {
                        device: dev.to_owned(),
                    });
                }
            }
            UpstreamKind::Socks5 => {
                if !is_valid_host_port(u.address.trim()) {
                    return Err(EgressError::InvalidSocks5Address { index: num });
                }
            }
        }
        if u.enabled {
            enabled_count += 1;
        }
    }
    if enabled_count == 0 {
        return Err(EgressError::NoEnabledUpstream);
    }
    Ok(())
}

/// Сохраняет прежний пароль SOCKS5 при пустом пароле в запросе ТОЛЬКО при точном совпадении
/// `id`, типа `socks5`, `address` и `username` (`B33`).
///
/// При изменении адреса, логина или `id` прежний пароль не переносится.
pub fn preserve_upstream_passwords(
    mut incoming: Vec<UpstreamSpec>,
    stored: &[UpstreamSpec],
) -> Vec<UpstreamSpec> {
    if incoming.is_empty() || stored.is_empty() {
        return incoming;
    }
    let stored_norm = normalize_upstreams(stored);
    let mut by_id: BTreeMap<String, UpstreamSpec> = BTreeMap::new();
    for item in stored_norm {
        by_id.insert(item.id.clone(), item);
    }

    for item in &mut incoming {
        if item.has_password() || item.kind != UpstreamKind::Socks5 {
            continue;
        }
        if let Some(old) = by_id.get(&item.id)
            && old.kind == UpstreamKind::Socks5
            && old.address == item.address
            && old.username == item.username
        {
            item.password = old.password.clone();
        }
    }

    incoming
}

/// Возвращает, нужно ли проверять доступность исходящих интерфейсов при переходе `old -> next` (`B34`).
///
/// Проверка выполняется только при включении сервиса либо при изменении итогового списка
/// включённых исходящих каналов у включённого сервиса.
pub fn should_validate_egress_on_transition(
    old_enabled: bool,
    next_enabled: bool,
    old_effective: &[UpstreamSpec],
    next_effective: &[UpstreamSpec],
) -> bool {
    if !next_enabled {
        return false;
    }
    if !old_enabled {
        return true;
    }
    upstream_routing_signature(old_effective) != upstream_routing_signature(next_effective)
}

/// Проверяет доступность включённых исходящих каналов через переданную функцию проверки интерфейса (`B34`).
///
/// При нескольких включённых каналах достаточно хотя бы одного исправного.
pub fn validate_enabled_upstreams_reachability<F>(
    enabled: &[UpstreamSpec],
    mut check_device: F,
) -> Result<(), EgressError>
where
    F: FnMut(&str) -> Result<(), String>,
{
    let mut errors = Vec::new();
    let mut enabled_count = 0usize;
    let mut healthy = 0usize;
    for u in enabled {
        if !u.enabled {
            continue;
        }
        enabled_count += 1;
        match u.kind {
            UpstreamKind::Socks5 => {
                // Валидность адреса SOCKS5 проверяется в `validate_upstreams`; доступность
                // проверяется на сетевом уровне отдельно.
                healthy += 1;
            }
            UpstreamKind::Direct => {
                let dev = u.device.trim();
                if dev.is_empty() || dev == "direct" {
                    healthy += 1;
                } else {
                    match check_device(dev) {
                        Ok(()) => healthy += 1,
                        Err(err) => errors.push(format!("{dev}: {err}")),
                    }
                }
            }
        }
    }
    if enabled_count == 0 {
        return Err(EgressError::NoEnabledUpstream);
    }
    if healthy > 0 {
        return Ok(());
    }
    Err(EgressError::AllUpstreamsUnavailable {
        reason: errors.join("; "),
    })
}

/// Запись активного исходящего канала в пуле выбора (`B35`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamPoolEntry {
    spec: UpstreamSpec,
    cooldown_until_secs: Option<i64>,
}

impl UpstreamPoolEntry {
    /// Возвращает нормализованное описание исходящего канала.
    pub fn spec(&self) -> &UpstreamSpec {
        &self.spec
    }

    /// Возвращает момент окончания охлаждения (Unix-секунды), если канал охлаждается.
    pub fn cooldown_until_secs(&self) -> Option<i64> {
        self.cooldown_until_secs
    }

    /// Возвращает ограниченный вес канала в диапазоне `1..=65535`.
    pub fn effective_weight(&self) -> u32 {
        self.spec.weight.clamp(1, MAX_UPSTREAM_POOL_WEIGHT)
    }

    /// Возвращает `true`, если канал находится в режиме ожидания на момент `now_secs`.
    pub fn is_cooling(&self, now_secs: i64) -> bool {
        self.cooldown_until_secs
            .is_some_and(|until| until > now_secs)
    }
}

/// Чистый ограниченный пул взвешенного выбора исходящих каналов без повторений (`B35`).
///
/// Не создаёт сокетов, фоновых таймеров и не обращается к системным часам или ГСЧ:
/// текущее время (`now_secs`) и выбор позиции по суммарному весу передаются вызывающим.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamSelectionPool {
    entries: Vec<UpstreamPoolEntry>,
}

impl UpstreamSelectionPool {
    /// Строит пул из нормализованных включённых каналов (не более `MAX_UPSTREAM_POOL_ENTRIES`).
    ///
    /// Если активных каналов нет, подставляется один прямой канал `"up-1"` по умолчанию (`B35`).
    pub fn new(upstreams: &[UpstreamSpec]) -> Self {
        let mut entries: Vec<UpstreamPoolEntry> = normalize_upstreams(upstreams)
            .into_iter()
            .filter(|u| u.enabled)
            .take(MAX_UPSTREAM_POOL_ENTRIES)
            .map(|mut spec| {
                spec.weight = spec.weight.clamp(1, MAX_UPSTREAM_POOL_WEIGHT);
                UpstreamPoolEntry {
                    spec,
                    cooldown_until_secs: None,
                }
            })
            .collect();

        if entries.is_empty() {
            entries.push(UpstreamPoolEntry {
                spec: UpstreamSpec {
                    id: "up-1".to_owned(),
                    kind: UpstreamKind::Direct,
                    device: String::new(),
                    address: String::new(),
                    username: String::new(),
                    password: None,
                    weight: 1,
                    enabled: true,
                },
                cooldown_until_secs: None,
            });
        }

        Self { entries }
    }

    /// Возвращает все записи пула.
    pub fn entries(&self) -> &[UpstreamPoolEntry] {
        &self.entries
    }

    /// Возвращает число записей в пуле.
    pub fn len(&self) -> usize {
        self.entries.len()
    }

    /// Возвращает `true`, если пул пуст (после `new` всегда `false`).
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// Длительность охлаждения после отказа в секундах (`20 с`, `B35`).
    pub fn cooldown_secs(&self) -> i64 {
        UPSTREAM_COOLDOWN_SECS
    }

    /// Таймаут одной попытки подключения в секундах: `10 с` при одном канале, `5 с` при нескольких (`B35`).
    pub fn per_attempt_timeout_secs(&self) -> u64 {
        if self.entries.len() <= 1 {
            UPSTREAM_SINGLE_ATTEMPT_TIMEOUT_SECS
        } else {
            UPSTREAM_MULTI_ATTEMPT_TIMEOUT_SECS
        }
    }

    /// Переводит канал `index` в режим ожидания на `UPSTREAM_COOLDOWN_SECS` от `now_secs` (`B35`).
    pub fn mark_failure(&mut self, index: usize, now_secs: i64) {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.cooldown_until_secs = Some(now_secs.saturating_add(UPSTREAM_COOLDOWN_SECS));
        }
    }

    /// Сбрасывает режим ожидания канала `index` после успешного подключения (`B35`).
    pub fn mark_success(&mut self, index: usize) {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.cooldown_until_secs = None;
        }
    }

    /// Формирует полный порядок перебора индексов каналов без повторений (`B35`).
    ///
    /// Исправные каналы выбираются взвешенно без возвращения с помощью `pick_weight(total_weight)`,
    /// затем добавляются охлаждающиеся каналы по возрастанию `cooldown_until_secs`.
    pub fn select_order<F>(&self, now_secs: i64, mut pick_weight: F) -> Vec<usize>
    where
        F: FnMut(u64) -> u64,
    {
        if self.entries.len() <= 1 {
            return (0..self.entries.len()).collect();
        }

        let mut healthy: Vec<usize> = Vec::with_capacity(self.entries.len());
        let mut cooling: Vec<usize> = Vec::with_capacity(self.entries.len());
        for (idx, entry) in self.entries.iter().enumerate() {
            if entry.is_cooling(now_secs) {
                cooling.push(idx);
            } else {
                healthy.push(idx);
            }
        }

        let mut ordered: Vec<usize> = Vec::with_capacity(self.entries.len());
        while !healthy.is_empty() {
            let total_weight: u64 = healthy
                .iter()
                .map(|&idx| u64::from(self.entries[idx].effective_weight()))
                .fold(0u64, u64::saturating_add);
            let pick = pick_weight(total_weight) % total_weight;
            let mut acc = 0u64;
            let mut chosen_pos = healthy.len() - 1;
            for (pos, &idx) in healthy.iter().enumerate() {
                acc = acc.saturating_add(u64::from(self.entries[idx].effective_weight()));
                if pick < acc {
                    chosen_pos = pos;
                    break;
                }
            }
            ordered.push(healthy.remove(chosen_pos));
        }

        cooling.sort_by_key(|&idx| self.entries[idx].cooldown_until_secs);
        ordered.extend(cooling);
        ordered
    }

    /// Возвращает ссылки на описания каналов в порядке `select_order` (`B35`).
    pub fn select_specs<F>(&self, now_secs: i64, pick_weight: F) -> Vec<&UpstreamSpec>
    where
        F: FnMut(u64) -> u64,
    {
        self.select_order(now_secs, pick_weight)
            .into_iter()
            .map(|idx| &self.entries[idx].spec)
            .collect()
    }
}

/// Результат диагностики одного исходящего канала (`B36`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UpstreamProbeOutcome {
    /// Доступен ли сам интерфейс (UP + IP) или TCP-порт SOCKS5.
    pub interface_up: bool,
    /// Доступен ли Telegram DC (`149.154.175.50:443`) через этот канал.
    pub dc_reachable: bool,
}

/// Итоговый статус диагностики исходящих каналов (`B36`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum UpstreamHealthStatus {
    /// Все каналы и Telegram DC доступны.
    #[default]
    Ok,
    /// Часть каналов или DC недоступна.
    Degraded,
    /// Ни один интерфейс или SOCKS5-прокси не доступен.
    InterfaceDown,
}

/// Классифицирует итоговое состояние исходящих каналов по результатам проб (`B36`).
pub fn classify_upstream_health(outcomes: &[UpstreamProbeOutcome]) -> UpstreamHealthStatus {
    if outcomes.is_empty() {
        return UpstreamHealthStatus::Ok;
    }
    let iface_up = outcomes.iter().filter(|o| o.interface_up).count();
    let dc_ok = outcomes
        .iter()
        .filter(|o| o.interface_up && o.dc_reachable)
        .count();
    if iface_up == 0 {
        UpstreamHealthStatus::InterfaceDown
    } else if dc_ok < outcomes.len() || iface_up < outcomes.len() {
        UpstreamHealthStatus::Degraded
    } else {
        UpstreamHealthStatus::Ok
    }
}

/// Возвращает `true` для снятого выхода `firc:router`/`router` (`B37`).
pub fn is_firc_router_egress(id_or_mode: &str) -> bool {
    matches!(id_or_mode.trim(), "firc:router" | "router")
}

/// Возвращает `true` для устаревшего выхода `mihomo:1099`/`socks` (`B37`).
pub fn is_legacy_egress(id_or_mode: &str) -> bool {
    matches!(id_or_mode.trim(), "mihomo:1099" | "socks")
}

/// Снимок туннеля из ядра для каталога и разрешения выходов мастера (`B37`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TunnelSnapshot {
    /// Идентификатор туннеля (например, `"t-1"` или `"system:Wireguard0"`).
    pub id: String,
    /// Отображаемое имя туннеля.
    pub name: String,
    /// Тип/владелец туннеля (например, `"kernel"`, `"system"`, `"wan"`).
    pub kind: String,
    /// Исходное имя интерфейса (может быть NDMS-именем до разрешения).
    pub iface: String,
    /// Разрешённое имя интерфейса ядра Linux (если известно).
    pub kernel_iface: Option<String>,
    /// Является ли туннель серверным (исключается из выходов).
    pub is_server: bool,
    /// Доступен ли туннель по данным ядра.
    pub available: bool,
    /// Текстовый статус туннеля (например, `"running"`, `"stopped"`).
    pub status: String,
    /// Состояние линка интерфейса ядра (`Some(true)` — UP, `Some(false)` — DOWN, `None` — не проверялось).
    pub kernel_link_up: Option<bool>,
}

/// Вид варианта исходящего канала в каталоге мастера (`B37`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressOptionKind {
    /// Прямой выход через WAN.
    Direct,
    /// Выход через интерфейс туннеля.
    Interface,
    /// Устаревший SOCKS-выход (сохраняется только как текущий неподдерживаемый).
    Socks,
}

/// Состояние варианта в каталоге выходов мастера (`B37`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EgressOptionState {
    /// Доступен для выбора.
    Available,
    /// Деградировал (остановлен или нет линка).
    Degraded,
    /// Удалён или отсутствует в системе.
    Unavailable,
    /// Неподдерживаемый (серверный/служебный/устаревший).
    Unsupported,
}

/// Элемент каталога исходящих каналов для мастера (`B37`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct EgressOption {
    /// Идентификатор варианта.
    pub id: String,
    /// Человекочитаемое название.
    pub name: String,
    /// Имя интерфейса ядра (или `"direct"`).
    pub iface: String,
    /// Вид варианта.
    pub kind: EgressOptionKind,
    /// Владелец/тип источника.
    pub owner: String,
    /// Состояние доступности.
    pub state: EgressOptionState,
    /// Причина недоступности (если есть).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub unavailable_reason: String,
    /// Является ли текущим настроенным выходом.
    pub current: bool,
    /// Готов ли к использованию.
    pub available: bool,
    /// Поколение каталога.
    pub generation: u64,
}

/// Разрешённый исходящий канал для применения в конфигурации Telegram (`B37`, `B95`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum ResolvedEgress {
    /// Прямой выход через WAN (`upstream_device = ""`).
    Direct,
    /// Выход через конкретный интерфейс ядра Linux.
    Interface(String),
}

/// Строит детерминированный каталог исходящих каналов для мастера (`B37`).
///
/// - Прямой выход (`"direct"`, «Напрямую в интернет») всегда идёт первым.
/// - Серверные и служебные записи скрываются, если они не являются текущим выходом.
/// - Текущие выходы сохраняются в списке даже при деградации, удалении или устаревании.
pub fn list_egress_options(
    tunnels: &[TunnelSnapshot],
    current_ids: &[&str],
    generation: u64,
) -> Vec<EgressOption> {
    let current_set: BTreeSet<&str> = current_ids
        .iter()
        .map(|s| s.trim())
        .filter(|s| !s.is_empty())
        .collect();

    let mut options = Vec::new();
    options.push(EgressOption {
        id: "direct".to_owned(),
        name: "Напрямую в интернет".to_owned(),
        iface: "direct".to_owned(),
        kind: EgressOptionKind::Direct,
        owner: "system".to_owned(),
        state: EgressOptionState::Available,
        unavailable_reason: String::new(),
        current: current_set.contains("direct"),
        available: true,
        generation,
    });

    let mut seen_ids: BTreeSet<String> = BTreeSet::from(["direct".to_owned()]);
    let mut seen_ifaces: BTreeSet<String> = BTreeSet::new();
    let mut seen_current_aliases: BTreeSet<String> = BTreeSet::from(["direct".to_owned()]);
    let mut emitted_firc_ifaces: BTreeSet<String> = BTreeSet::new();

    let unambiguous_current: BTreeSet<&str> = current_set
        .iter()
        .copied()
        .filter(|&cid| !is_ambiguous_egress_alias(cid, tunnels))
        .collect();

    for t in tunnels {
        let raw_iface = t.iface.trim();
        let is_system = t.kind.trim().eq_ignore_ascii_case("system");
        let is_firc = t.kind.trim().eq_ignore_ascii_case("firc");
        let resolved_iface = effective_tunnel_iface(t);
        let effective_avail = if is_system && resolved_iface.is_empty() {
            false
        } else {
            t.available
        };
        let sys_short = if is_system {
            t.id.strip_prefix("system:").unwrap_or("")
        } else {
            ""
        };
        let is_current = unambiguous_current.contains(t.id.as_str())
            || (!raw_iface.is_empty() && unambiguous_current.contains(raw_iface))
            || (!resolved_iface.is_empty() && unambiguous_current.contains(resolved_iface.as_str()))
            || (!sys_short.is_empty() && unambiguous_current.contains(sys_short));

        let internal = is_internal_service_tunnel(t);
        if internal && !is_current {
            continue;
        }
        if seen_ids.contains(&t.id)
            || (!resolved_iface.is_empty() && seen_ifaces.contains(&resolved_iface))
        {
            if is_system && !t.is_server && emitted_firc_ifaces.contains(&resolved_iface) {
                seen_current_aliases.insert(t.id.clone());
                if !raw_iface.is_empty() {
                    seen_current_aliases.insert(raw_iface.to_owned());
                }
                if !sys_short.is_empty() {
                    seen_current_aliases.insert(sys_short.to_owned());
                }
                if is_current
                    && let Some(opt) = options.iter_mut().find(|o| o.iface == resolved_iface)
                {
                    opt.current = true;
                }
            } else if is_firc
                && !internal
                && !resolved_iface.is_empty()
                && let Some(opt) = options
                    .iter_mut()
                    .find(|o| o.iface == resolved_iface && o.owner.eq_ignore_ascii_case("system"))
            {
                seen_current_aliases.insert(t.id.clone());
                if !raw_iface.is_empty() {
                    seen_current_aliases.insert(raw_iface.to_owned());
                }
                opt.id = t.id.clone();
                opt.name = if t.name.trim().is_empty() {
                    t.id.clone()
                } else {
                    t.name.trim().to_owned()
                };
                opt.owner = t.kind.clone();
                if is_current {
                    opt.current = true;
                }
                emitted_firc_ifaces.insert(resolved_iface);
            }
            continue;
        }

        let (state, avail, reason) = if internal {
            (
                EgressOptionState::Unsupported,
                false,
                "Текущий выход недоступен — серверный или служебный интерфейс не может использоваться для выхода в интернет".to_owned(),
            )
        } else if !effective_avail {
            let msg = if is_current {
                format!(
                    "Текущий выход недоступен — выберите другой или восстановите туннель (статус: {})",
                    t.status
                )
            } else {
                format!("Туннель недоступен (статус: {})", t.status)
            };
            (EgressOptionState::Degraded, false, msg)
        } else if t.kernel_link_up == Some(false) {
            let msg = if is_current {
                format!(
                    "Текущий выход недоступен — интерфейс {} остановлен (DOWN)",
                    resolved_iface
                )
            } else {
                format!("Интерфейс {} остановлен (DOWN)", resolved_iface)
            };
            (EgressOptionState::Degraded, false, msg)
        } else {
            (EgressOptionState::Available, true, String::new())
        };

        let name = if t.name.trim().is_empty() {
            t.id.clone()
        } else {
            t.name.trim().to_owned()
        };

        seen_ids.insert(t.id.clone());
        seen_current_aliases.insert(t.id.clone());
        if !resolved_iface.is_empty() {
            seen_ifaces.insert(resolved_iface.clone());
            seen_current_aliases.insert(resolved_iface.clone());
            if is_firc && !internal {
                emitted_firc_ifaces.insert(resolved_iface.clone());
            }
        }
        if !raw_iface.is_empty() {
            seen_current_aliases.insert(raw_iface.to_owned());
        }
        if !sys_short.is_empty() {
            seen_current_aliases.insert(sys_short.to_owned());
        }

        options.push(EgressOption {
            id: t.id.clone(),
            name,
            iface: resolved_iface,
            kind: EgressOptionKind::Interface,
            owner: t.kind.clone(),
            state,
            unavailable_reason: reason,
            current: is_current,
            available: avail,
            generation,
        });
    }

    for &cid in &current_set {
        let ambiguous = is_ambiguous_egress_alias(cid, tunnels);
        if !ambiguous
            && (seen_ids.contains(cid)
                || seen_ifaces.contains(cid)
                || seen_current_aliases.contains(cid))
        {
            continue;
        }
        seen_ids.insert(cid.to_owned());
        if ambiguous {
            options.push(EgressOption {
                id: cid.to_owned(),
                name: cid.to_owned(),
                iface: cid.to_owned(),
                kind: EgressOptionKind::Interface,
                owner: "ambiguous".to_owned(),
                state: EgressOptionState::Unavailable,
                unavailable_reason:
                    "Текущий выход неоднозначен — несколько туннелей используют один и тот же псевдоним, выберите конкретный туннель".to_owned(),
                current: true,
                available: false,
                generation,
            });
        } else if is_legacy_egress(cid) {
            options.push(EgressOption {
                id: cid.to_owned(),
                name: LEGACY_EGRESS_LABEL.to_owned(),
                iface: cid.to_owned(),
                kind: EgressOptionKind::Socks,
                owner: "legacy".to_owned(),
                state: EgressOptionState::Unsupported,
                unavailable_reason: "Текущий выход недоступен — устаревший режим прокси больше не поддерживается, выберите другой выход".to_owned(),
                current: true,
                available: false,
                generation,
            });
        } else {
            options.push(EgressOption {
                id: cid.to_owned(),
                name: cid.to_owned(),
                iface: cid.to_owned(),
                kind: EgressOptionKind::Interface,
                owner: "missing".to_owned(),
                state: EgressOptionState::Unavailable,
                unavailable_reason:
                    "Текущий выход недоступен — выберите другой или восстановите туннель".to_owned(),
                current: true,
                available: false,
                generation,
            });
        }
    }

    options.sort_by(|a, b| {
        let a_direct = a.kind == EgressOptionKind::Direct;
        let b_direct = b.kind == EgressOptionKind::Direct;
        b_direct
            .cmp(&a_direct)
            .then_with(|| a.name.cmp(&b.name))
            .then_with(|| a.id.cmp(&b.id))
    });

    options
}

/// Разрешает идентификатор выхода мастера в конкретный режим и интерфейс ядра (`B37`, `B95`).
///
/// Неизвестные, неоднозначные, служебные, локальные (`lo`, `br[0-9]*`) и синтаксически
/// некорректные идентификаторы отклоняются по принципу fail-closed.
pub fn resolve_egress(
    egress_id: &str,
    tunnels: &[TunnelSnapshot],
) -> Result<ResolvedEgress, EgressError> {
    let trimmed = egress_id.trim();
    if trimmed.is_empty() || trimmed == "direct" {
        return Ok(ResolvedEgress::Direct);
    }
    if is_firc_router_egress(trimmed) {
        return Err(EgressError::FircRouterRetired);
    }
    if is_legacy_egress(trimmed) {
        return Err(EgressError::LegacyEgressRetired {
            egress_id: trimmed.to_owned(),
        });
    }

    let matches: Vec<&TunnelSnapshot> = tunnels
        .iter()
        .filter(|t| tunnel_matches_query(t, trimmed))
        .collect();

    if matches.is_empty() {
        if is_internal_or_unsafe_egress_name(trimmed) {
            return Err(EgressError::InternalOrServerInterface {
                egress_id: trimmed.to_owned(),
            });
        }
        if !is_valid_upstream_device_name(trimmed) {
            return Err(EgressError::InvalidDeviceName {
                device: trimmed.to_owned(),
            });
        }
        return Err(EgressError::TunnelDegraded {
            iface: trimmed.to_owned(),
            status: "unavailable".to_owned(),
        });
    }

    let Some(t) = select_unambiguous_tunnel(&matches) else {
        return Err(EgressError::TunnelDegraded {
            iface: trimmed.to_owned(),
            status: "ambiguous".to_owned(),
        });
    };

    if is_internal_service_tunnel(t) {
        return Err(EgressError::InternalOrServerInterface {
            egress_id: trimmed.to_owned(),
        });
    }

    let is_system = t.kind.trim().eq_ignore_ascii_case("system");
    let resolved_iface = effective_tunnel_iface(t);
    if is_system && resolved_iface.is_empty() {
        return Err(EgressError::MissingKernelInterface {
            tunnel_id: t.id.clone(),
        });
    }
    if !resolved_iface.is_empty() && is_internal_or_unsafe_egress_name(&resolved_iface) {
        return Err(EgressError::InternalOrServerInterface {
            egress_id: trimmed.to_owned(),
        });
    }
    if !t.available {
        return Err(EgressError::TunnelDegraded {
            iface: resolved_iface,
            status: t.status.clone(),
        });
    }
    if resolved_iface.is_empty() {
        return Err(EgressError::MissingKernelInterface {
            tunnel_id: t.id.clone(),
        });
    }
    if !is_valid_upstream_device_name(&resolved_iface) {
        return Err(EgressError::InvalidDeviceName {
            device: resolved_iface,
        });
    }
    if t.kernel_link_up == Some(false) {
        return Err(EgressError::InterfaceDown {
            iface: resolved_iface,
        });
    }
    Ok(ResolvedEgress::Interface(resolved_iface))
}

pub(crate) fn effective_tunnel_iface(t: &TunnelSnapshot) -> String {
    let raw_iface = t.iface.trim();
    let kind = t.kind.trim();
    let kernel_iface = t
        .kernel_iface
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    if kind.eq_ignore_ascii_case("system") {
        kernel_iface.unwrap_or("").to_owned()
    } else if kind.eq_ignore_ascii_case("firc") {
        if !raw_iface.is_empty() {
            raw_iface.to_owned()
        } else {
            kernel_iface.unwrap_or("").to_owned()
        }
    } else {
        kernel_iface.unwrap_or(raw_iface).to_owned()
    }
}

fn tunnel_matches_query(t: &TunnelSnapshot, query: &str) -> bool {
    let raw_iface = t.iface.trim();
    let is_system = t.kind.trim().eq_ignore_ascii_case("system");
    let kernel_iface = t
        .kernel_iface
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty());
    let matches_system_short = is_system && t.id.strip_prefix("system:") == Some(query);
    t.id == query
        || (!raw_iface.is_empty() && raw_iface == query)
        || kernel_iface == Some(query)
        || matches_system_short
}

fn select_unambiguous_tunnel<'a>(matches: &[&'a TunnelSnapshot]) -> Option<&'a TunnelSnapshot> {
    if matches.len() == 1 {
        return Some(matches[0]);
    }
    if matches.is_empty() {
        return None;
    }

    // Допускается единственный канонический случай перекрытия: ровно один клиентский
    // `firc`-туннель и системный туннель (`system`, не серверный) на одном и том же
    // непустом разрешённом интерфейсе. Все остальные совпадения считаются неоднозначными.
    let mut firc_candidates = matches.iter().copied().filter(|t| {
        t.kind.trim().eq_ignore_ascii_case("firc") && !is_internal_service_tunnel(t)
    });
    let firc = firc_candidates.next()?;
    if firc_candidates.next().is_some() {
        return None;
    }
    let firc_iface = effective_tunnel_iface(firc);
    if firc_iface.is_empty() {
        return None;
    }
    let all_others_shadowed_system = matches.iter().copied().all(|t| {
        std::ptr::eq(t, firc)
            || (t.kind.trim().eq_ignore_ascii_case("system")
                && !t.is_server
                && effective_tunnel_iface(t) == firc_iface)
    });
    if all_others_shadowed_system {
        Some(firc)
    } else {
        None
    }
}

fn is_ambiguous_egress_alias(query: &str, tunnels: &[TunnelSnapshot]) -> bool {
    let matches: Vec<&TunnelSnapshot> = tunnels
        .iter()
        .filter(|t| tunnel_matches_query(t, query))
        .collect();
    matches.len() > 1 && select_unambiguous_tunnel(&matches).is_none()
}

fn is_lan_bridge_iface(ifc: &str) -> bool {
    let lower = ifc.trim().to_ascii_lowercase();
    lower
        .strip_prefix("br")
        .is_some_and(|rest| !rest.is_empty() && rest.bytes().all(|b| b.is_ascii_digit()))
}

fn is_loopback_or_lan_iface(ifc: &str) -> bool {
    let lower = ifc.trim().to_ascii_lowercase();
    lower == "lo" || is_lan_bridge_iface(&lower)
}

pub(crate) fn is_internal_or_unsafe_egress_name(raw: &str) -> bool {
    let lower = raw.trim().to_ascii_lowercase();
    if lower.is_empty() || is_loopback_or_lan_iface(&lower) {
        return true;
    }
    if matches!(
        lower.as_str(),
        "block"
            | "reject"
            | "dns"
            | "dns-out"
            | "global"
            | "auto"
            | "mihomo"
            | "wan"
            | "selector"
            | "urltest"
            | "fallback"
    ) {
        return true;
    }
    lower.starts_with("wan:")
        || lower.starts_with("dns:")
        || lower.starts_with("selector:")
        || lower.starts_with("internal:")
}

pub(crate) fn is_valid_upstream_device_name(dev: &str) -> bool {
    !dev.is_empty()
        && dev.len() <= MAX_UPSTREAM_DEVICE_LEN
        && !dev
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\r' | '\n' | '/'))
}

fn is_internal_service_tunnel(t: &TunnelSnapshot) -> bool {
    if t.is_server {
        return true;
    }
    let kind = t.kind.trim().to_ascii_lowercase();
    if matches!(
        kind.as_str(),
        "wan" | "direct" | "block" | "dns" | "selector" | "urltest" | "fallback" | "mihomo"
    ) {
        return true;
    }
    let id = t.id.trim().to_ascii_lowercase();
    if matches!(
        id.as_str(),
        "" | "direct"
            | "block"
            | "reject"
            | "dns"
            | "dns-out"
            | "global"
            | "auto"
            | "mihomo:1099"
            | "firc:router"
            | "router"
    ) {
        return true;
    }
    if id.starts_with("wan:")
        || id.starts_with("dns:")
        || id.starts_with("selector:")
        || id.starts_with("internal:")
    {
        return true;
    }
    let raw_iface = t.iface.trim();
    if !raw_iface.is_empty() && is_loopback_or_lan_iface(raw_iface) {
        return true;
    }
    t.kernel_iface
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .is_some_and(is_loopback_or_lan_iface)
}

#[derive(PartialEq, Eq)]
struct UpstreamRoutingKey {
    kind: UpstreamKind,
    device: String,
    address: String,
    username: String,
    weight: u32,
    enabled: bool,
}

/// Строит детерминированную нормализованную подпись списка выходов без включения паролей.
fn upstream_routing_signature(list: &[UpstreamSpec]) -> Vec<UpstreamRoutingKey> {
    list.iter()
        .map(|u| {
            let trimmed_dev = u.device.trim();
            let device = if trimmed_dev == "direct" {
                String::new()
            } else {
                trimmed_dev.to_owned()
            };
            let weight = if u.weight == 0 { 1 } else { u.weight };
            UpstreamRoutingKey {
                kind: u.kind,
                device,
                address: u.address.trim().to_owned(),
                username: u.username.trim().to_owned(),
                weight,
                enabled: u.enabled,
            }
        })
        .collect()
}

/// Проверяет формат `host:port` (IPv4, `[IPv6]` или домен) с портом `1..=65535` (`B32`).
fn is_valid_host_port(raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }
    let (host, port_str) = if let Some(rest) = raw.strip_prefix('[') {
        let Some((ipv6, after)) = rest.split_once(']') else {
            return false;
        };
        let Some(port) = after.strip_prefix(':') else {
            return false;
        };
        if ipv6.parse::<IpAddr>().is_err() {
            return false;
        }
        (ipv6, port)
    } else {
        let Some((h, p)) = raw.rsplit_once(':') else {
            return false;
        };
        if h.contains(':') || h.contains('[') || h.contains(']') {
            return false;
        }
        (h, p)
    };
    let host = host.trim();
    if host.is_empty() || host.chars().any(char::is_whitespace) {
        return false;
    }
    matches!(port_str.parse::<u16>(), Ok(1..=65535))
}
