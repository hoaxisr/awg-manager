//! Домен сканера WARP (`awgm-warpscout`), адаптивный подбор маскировки и `find-junk`.
//!
//! - валидация параметров и сборка `ScanParams` (секретный ключ только в stdin JSON);
//! - разбор JSONL `stdout` (до 1 MiB) и ограничение `stderr` (2 KiB);
//! - привязка к `run_id`, отмена и отбрасывание устаревших ответов чужих запусков;
//! - дедупликация, сортировка (`ping_ms == 0` в конец) и обрезка до `max_hits`;
//! - сопоставление интерфейса по `link.kernel` и учёт маршрута по умолчанию (`defaultRoute`);
//! - планирование отдельной учётной записи сканера до любого прерывания одиночного туннеля;
//! - адаптивный подбор маскировки (по одной попытке на профиль-генератор) и `find-junk` (`none`/`custom`).

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Deserializer, Serialize};
use zeroize::Zeroize;

use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::signature::{GENERATED_PROFILES, ensure_signature};
use crate::warp::{
    AwgParams, DEFAULT_TUNNEL_IPV4, Filters, MAX_SCAN_SIGNATURE_RAW_BYTES, NESTED_SIGNATURE_MAX,
    Protocol, TunnelRef, WARP_JUNK, WARP_PEER_PUBLIC_KEY, WarpAccount, adaptive_search_seconds,
    bare_ip_host, fit_signature_runtime, key_owners_in_list, may_interrupt_owners,
    normalize_content_padding, normalize_filters, pick_non_colliding_ipv4, sanitize_iface_name, signature_hex_runtime,
    valid_ipv4_endpoint, validate_awg_params, validate_scan_iface_name,
};

/// Подсети Cloudflare WARP по умолчанию.
///
/// `162.159.193.0/24` нет намеренно: движку она отвечает, а туннелю на свежем ключе — нет. Стенд
/// KN-1810, рукопожатий из 40 (ключ туннеля / другой аккаунт): 193 — 7–21 / 37–40; 192 —
/// 36–37 / 38–40; 195 — 39/39; 188.114.97 — 19/20; 8.34.70 — 37/40.
pub const DEFAULT_PREFIXES: &[&str] = &[
    "162.159.192.0/24",
    "162.159.195.0/24",
    "188.114.96.0/24",
    "188.114.97.0/24",
    "188.114.98.0/24",
    "188.114.99.0/24",
    "8.6.112.0/24",
    "8.34.70.0/24",
    "8.34.146.0/24",
    "8.35.211.0/24",
    "8.39.125.0/24",
    "8.39.204.0/24",
    "8.39.214.0/24",
    "8.47.69.0/24",
];

/// Штатные UDP-порты WARP (54 порта).
pub const DEFAULT_PORTS: &[u16] = &[
    2408, 500, 1701, 4500, 854, 859, 864, 878, 880, 890, 891, 894, 903, 908, 928, 934, 939, 942,
    943, 945, 946, 955, 968, 987, 988, 1002, 1010, 1014, 1018, 1070, 1074, 1180, 1387, 1843, 2371,
    2506, 3138, 3476, 3581, 3854, 4177, 4198, 4233, 5279, 5956, 7103, 7152, 7156, 7281, 7559,
    8319, 8742, 8854, 8886,
];

/// Относительный путь исполнителя внутри `AWGM_MODULE_DIR` (`MODULES.md` §3 и `manifest.json`).
pub const SCANNER_BIN_REL: &str = "bin/awgm-warpscout";

/// Максимальная длина имени интерфейса для `SO_BINDTODEVICE` (`IFNAMSIZ - 1`).
pub const MAX_SCAN_IFNAME_LEN: usize = 15;

/// Максимальная длина кода colo/country в `c-core/warpscout`.
const MAX_ENGINE_CODE_LEN: usize = 7;

/// Максимальная длина текстового сообщения ошибки в статусах сканера.
pub const MAX_SCAN_ERROR_BYTES: usize = 1024;

/// Потолок числа кандидатов ручного скана.
pub const MAX_SCAN_CANDIDATES: usize = 20_000;

/// Потолок одной строки JSONL из `stdout` сканера (1 MiB, B22).
pub const MAX_ENGINE_LINE_BYTES: usize = 1024 * 1024;

/// Потолок буфера `stderr` сканера (2 KiB, B22).
pub const MAX_ENGINE_STDERR_BYTES: usize = 2048;

/// Сообщение об отсутствии исполнителя сканера (без технических имён).
pub(crate) const ERR_SCANNER_UNAVAILABLE: &str = "сканер WARP недоступен";

pub(crate) const ADAPTIVE_MIN_TRIAL_MS: u32 = 2500;
pub(crate) const ADAPTIVE_CANDIDATES_PER_SEC: u32 = 20;
pub(crate) const ADAPTIVE_MIN_CANDIDATES: u32 = 50;

const FIND_JUNK_DEFAULT_ATTEMPTS: u32 = 10;
const FIND_JUNK_MAX_ATTEMPTS: u32 = 30;
const FIND_JUNK_DEFAULT_THRESHOLD: u32 = 95;
const FIND_JUNK_DEFAULT_PER_SUBNET: usize = 2;
const FIND_JUNK_MAX_PER_SUBNET: usize = 5;

/// Проверяет наличие исполняемого обычного файла `AWGM_MODULE_DIR/bin/awgm-warpscout`
/// без подмены через переменные окружения и без перехода по симлинкам.
pub fn scanner_binary_path(module_dir: &Path) -> Option<PathBuf> {
    if module_dir.as_os_str().is_empty() {
        return None;
    }
    let bin_dir = module_dir.join("bin");
    let bin_meta = bin_dir.symlink_metadata().ok()?;
    if bin_meta.file_type().is_symlink() || !bin_meta.is_dir() {
        return None;
    }
    let path = bin_dir.join("awgm-warpscout");
    let meta = path.symlink_metadata().ok()?;
    if meta.file_type().is_symlink() || !meta.is_file() {
        return None;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        (meta.permissions().mode() & 0o111 != 0).then_some(path)
    }
    #[cfg(not(unix))]
    {
        Some(path)
    }
}

/// Ограничивает текст ошибки сканера по байтам без разрыва UTF-8.
pub fn bound_scan_error(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.len() <= MAX_SCAN_ERROR_BYTES {
        return trimmed.to_owned();
    }
    let mut end = MAX_SCAN_ERROR_BYTES;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_owned()
}

/// Блок параметров обфускации во входе `stdin` сканера `awgm-warpscout`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineAwg {
    pub jc: u16,
    pub jmin: u16,
    pub jmax: u16,
    pub i: [String; 5],
}

pub(crate) fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

/// Неизмеренное время движок пишет как `-1` — это 0, а не повод потерять событие.
fn ms_or_zero<'de, D: Deserializer<'de>>(d: D) -> Result<u32, D::Error> {
    i64::deserialize(d).map(|ms| ms.clamp(0, i64::from(u32::MAX)) as u32)
}

pub(crate) fn is_false(v: &bool) -> bool {
    !*v
}

/// Входной JSON для `stdin` процесса `awgm-warpscout` (B22).
///
/// `private_key` и `preshared_key` передаются только через `stdin`, скрыты в [`fmt::Debug`]
/// и затираются в [`Drop`].
#[derive(Clone, PartialEq, Eq, Serialize)]
pub struct ScanParams {
    pub private_key: String,
    pub peer_public_key: String,
    pub preshared_key: String,
    pub tunnel_ip: String,
    pub reserved: [u8; 3],
    pub endpoints: Vec<String>,
    pub prefixes: Vec<String>,
    pub ports: Vec<u16>,
    pub exclude_endpoints: Vec<String>,
    pub max_candidates: u32,
    pub concurrency: u32,
    pub pps: u32,
    pub timeout_ms: u32,
    pub deadline_ms: u32,
    pub max_hits: u32,
    pub seed: i64,
    pub ifname: String,
    pub fwmark: u32,
    pub awg: EngineAwg,
    pub ping_ip: String,
    pub probe_trace: bool,
    pub trace_ip: String,
    pub trace_host: String,
    pub probe_tg: bool,
    pub exclude_colos: Vec<String>,
    pub allowed_countries: Vec<String>,
    pub max_rtt_ms: u32,
    pub require_trace: bool,
    pub require_tg: bool,
    pub emit_rejects: bool,
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub durability_pings: u32,
    #[serde(skip_serializing_if = "is_zero_u32")]
    pub durability_interval_ms: u32,
}

impl fmt::Debug for ScanParams {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ScanParams")
            .field("private_key", &"<redacted>")
            .field("peer_public_key", &self.peer_public_key)
            .field("tunnel_ip", &self.tunnel_ip)
            .field("ifname", &self.ifname)
            .field("max_candidates", &self.max_candidates)
            .field("max_hits", &self.max_hits)
            .field("deadline_ms", &self.deadline_ms)
            .finish()
    }
}

impl Drop for ScanParams {
    fn drop(&mut self) {
        self.private_key.zeroize();
        self.preshared_key.zeroize();
    }
}

/// Ограниченный накопитель `stderr` (не более 2 KiB, B22).
#[derive(Debug, Default, Clone)]
pub struct LimitedStderr {
    buf: Vec<u8>,
}

impl LimitedStderr {
    pub fn push(&mut self, chunk: &[u8]) {
        let room = MAX_ENGINE_STDERR_BYTES.saturating_sub(self.buf.len());
        if room > 0 {
            let take = chunk.len().min(room);
            self.buf.extend_from_slice(&chunk[..take]);
        }
    }

    pub fn as_str_lossy(&self) -> String {
        String::from_utf8_lossy(&self.buf).trim().to_owned()
    }

    pub fn len(&self) -> usize {
        self.buf.len()
    }

    pub fn is_empty(&self) -> bool {
        self.buf.is_empty()
    }
}

/// Событие JSONL из `stdout` процесса `awgm-warpscout` (B22).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineEvent {
    #[serde(rename = "type", default)]
    pub kind: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub version: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub total: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub done: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub hits: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub endpoint: String,
    #[serde(default, skip_serializing_if = "is_zero_u32", deserialize_with = "ms_or_zero")]
    pub handshake_ms: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32", deserialize_with = "ms_or_zero")]
    pub ping_ms: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub colo: String,
    /// Страна выходного адреса клиента, а не сервера: Cloudflare так отвечает на `cdn-cgi/trace`.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub loc: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub warp: String,
    #[serde(default, skip_serializing_if = "is_false")]
    pub tg_ok: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub reason: String,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub scanned: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub elapsed_ms: u32,
    #[serde(default, skip_serializing_if = "is_false")]
    pub aborted: bool,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub message: String,
}

fn bound_field(s: &str, max_bytes: usize) -> String {
    let trimmed = s.trim();
    if trimmed.len() <= max_bytes {
        return trimmed.to_owned();
    }
    let mut end = max_bytes;
    while end > 0 && !trimmed.is_char_boundary(end) {
        end -= 1;
    }
    trimmed[..end].to_owned()
}

impl EngineEvent {
    pub fn to_hit(&self) -> Hit {
        Hit {
            endpoint: bound_field(&self.endpoint, 64),
            handshake_ms: self.handshake_ms,
            ping_ms: self.ping_ms,
            colo: bound_field(&self.colo, 32),
            warp: bound_field(&self.warp, 32),
            tg_ok: self.tg_ok,
        }
    }
}

/// Разбирает одну строку JSONL `stdout` сканера с контролем лимита 1 MiB (B22).
pub fn parse_engine_event_line(line: &str) -> Result<Option<EngineEvent>, FreeVpnError> {
    if line.len() > MAX_ENGINE_LINE_BYTES {
        return Err(FreeVpnError::Upstream(format!(
            "строка вывода сканера превышает предел {MAX_ENGINE_LINE_BYTES} байт"
        )));
    }
    let trimmed = line.trim();
    if trimmed.is_empty() || !trimmed.starts_with('{') {
        return Ok(None);
    }
    let ev: EngineEvent = match serde_json::from_str(trimmed) {
        Ok(v) => v,
        Err(_) => return Ok(None),
    };
    Ok(Some(ev))
}

/// Найденный рабочий узел WARP (B24, B29).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hit {
    pub endpoint: String,
    pub handshake_ms: u32,
    pub ping_ms: u32,
    pub colo: String,
    pub warp: String,
    pub tg_ok: bool,
}

/// Сортирует находки по возрастанию `ping_ms`; записи с `ping_ms == 0` уходят в конец (B24).
pub fn sort_hits(hits: &mut [Hit]) {
    let rank = |ms: u32| if ms == 0 { u32::MAX } else { ms };
    hits.sort_by(|a, b| {
        rank(a.ping_ms)
            .cmp(&rank(b.ping_ms))
            .then_with(|| a.handshake_ms.cmp(&b.handshake_ms))
    });
}

/// Добавляет или обновляет находку по адресу (выбирая меньший ненулевой `ping_ms`,
/// затем меньший `handshake_ms`), сортирует и ограничивает список до `max_hits`.
pub fn upsert_hit(hits: &mut Vec<Hit>, hit: Hit, max_hits: usize) {
    let rank = |h: &Hit| (if h.ping_ms == 0 { u32::MAX } else { h.ping_ms }, h.handshake_ms);
    if let Some(existing) = hits.iter_mut().find(|h| h.endpoint == hit.endpoint) {
        if rank(&hit) < rank(existing) {
            *existing = hit;
        }
    } else {
        hits.push(hit);
    }
    sort_hits(hits);
    if hits.len() > max_hits {
        hits.truncate(max_hits);
    }
}

/// Один прогон сканера с одной маскировкой.
#[derive(Debug, Default)]
pub struct MaskRun {
    pub awg: Option<AwgParams>,
    pub hits: Vec<Hit>,
    /// Лучший сервер из отброшенных только за площадку.
    pub fallback: Option<Hit>,
    /// Серверы, ответившие на рукопожатие: находки и всё отброшенное после него.
    answered: u32,
    scanned: u32,
}

impl MaskRun {
    fn on_event(&mut self, ev: &EngineEvent, params: &ScanParams) {
        match ev.kind.as_str() {
            "progress" => self.scanned = ev.done,
            "done" => self.scanned = ev.scanned,
            "hit" if !ev.endpoint.trim().is_empty() => {
                self.answered += 1;
                upsert_hit(&mut self.hits, ev.to_hit(), params.max_hits as usize);
            }
            // `socket_error` — пакет не ушёл; остальные причины движок называет после рукопожатия.
            "reject" if ev.reason != "socket_error" => {
                self.answered += 1;
                self.keep_reject(ev, params);
            }
            _ => {}
        }
    }

    /// Запасной сервер — ответивший на ping и отброшенный только за площадку; остаётся самый
    /// быстрый. Площадку движок проверяет раньше страны и Telegram: страну сверяем здесь, а о
    /// Telegram у отброшенного ничего не известно — при `requireTelegram` запасного нет.
    fn keep_reject(&mut self, ev: &EngineEvent, params: &ScanParams) {
        let country_ok = params.allowed_countries.is_empty()
            || params
                .allowed_countries
                .iter()
                .any(|c| c.eq_ignore_ascii_case(&ev.loc));
        if ev.reason == "colo_excluded"
            && ev.ping_ms > 0
            && country_ok
            && !params.require_tg
            && self.fallback.as_ref().is_none_or(|h| ev.ping_ms < h.ping_ms)
        {
            self.fallback = Some(ev.to_hit());
        }
    }

    /// Маскировка работает: ответила хотя бы пятая часть проверенных и серверу есть что
    /// предложить. Единичные ответы — рукопожатия, которые провайдер пропустил случайно.
    pub fn is_convincing(&self) -> bool {
        self.answered > 0
            && self.answered.saturating_mul(5) >= self.scanned
            && (!self.hits.is_empty() || self.fallback.is_some())
    }

    /// Прогон лучше `other`: убедительный, с находками, с запасным сервером, с большей долей
    /// ответивших — в этом порядке.
    fn beats(&self, other: &Self) -> bool {
        let rank = |r: &Self| (r.is_convincing(), !r.hits.is_empty(), r.fallback.is_some());
        let share = |a: &Self, b: &Self| {
            u64::from(a.answered) * u64::from(b.scanned.max(b.answered))
        };
        (rank(self), share(self, other)) > (rank(other), share(other, self))
    }
}

/// Прогоны одного поиска. Находки разных маскировок не смешиваются: сервер, найденный с одной,
/// с другой может не ответить.
#[derive(Debug, Default)]
pub struct MaskSearch {
    /// Маскировка первого прогона — с которой подбор начинали.
    base: Option<AwgParams>,
    best: MaskRun,
    current: MaskRun,
}

impl MaskSearch {
    /// Начинает прогон с маскировкой `awg`.
    pub fn begin(&mut self, awg: Option<AwgParams>) {
        if self.base.is_none() {
            self.base.clone_from(&awg);
        }
        let run = MaskRun {
            awg,
            ..MaskRun::default()
        };
        let done = std::mem::replace(&mut self.current, run);
        if done.beats(&self.best) {
            self.best = done;
        }
    }

    pub fn on_event(&mut self, ev: &EngineEvent, params: &ScanParams) {
        self.current.on_event(ev, params);
    }

    pub fn current(&self) -> &MaskRun {
        &self.current
    }

    /// Маскировка лучшего прогона, если её нашёл подбор, а не дал первый прогон.
    pub fn picked(&self) -> Option<&AwgParams> {
        let won = self.winner().awg.as_ref();
        won.filter(|_| won != self.base.as_ref())
    }

    /// Лучший прогон на этот момент.
    pub fn winner(&self) -> &MaskRun {
        if self.current.beats(&self.best) {
            &self.current
        } else {
            &self.best
        }
    }
}

/// Общая проверка списка серверов, таймаута и интерфейса сканирования.
pub(crate) fn validate_scan_common_inputs(
    endpoints: &[String],
    timeout_ms: u32,
    ifname: &str,
) -> Result<String, FreeVpnError> {
    if endpoints.len() > MAX_SCAN_CANDIDATES {
        return Err(FreeVpnError::InvalidInput(format!(
            "в списке серверов больше {MAX_SCAN_CANDIDATES} адресов"
        )));
    }
    for ep in endpoints {
        valid_ipv4_endpoint(ep)?;
    }
    if timeout_ms != 0 && !(100..=30_000).contains(&timeout_ms) {
        return Err(FreeVpnError::InvalidInput(
            "таймаут сканирования вне допустимого диапазона (100..=30000 мс)".to_owned(),
        ));
    }
    validate_scan_iface_name(ifname)
}

/// Стадия выполнения ручного сканирования или подбора маскировки.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ScanStage {
    #[default]
    Idle,
    Preparing,
    Scanning,
    Masking,
    Done,
    Cancelled,
    Failed,
}

/// Запрос ручного сканирования `POST /api/m/freevpn/scan/start` (B20, B21).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct ScanRequest {
    #[serde(default)]
    pub filters: Filters,
    #[serde(default)]
    pub max_hits: u32,
    #[serde(default)]
    pub max_candidates: u32,
    #[serde(default)]
    pub timeout_ms: u32,
    #[serde(default)]
    pub endpoints: Vec<String>,
    #[serde(default)]
    pub ifname: String,
    #[serde(default)]
    pub override_awg: Option<AwgParams>,
}

/// Снимок состояния сканера без секретов (B24, B25).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatus {
    pub run_id: u64,
    pub running: bool,
    pub stage: ScanStage,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub owner: String,
    pub started_at_unix: i64,
    pub finished_at_unix: i64,
    pub total: u32,
    pub done: u32,
    pub hits: Vec<Hit>,
    /// Находок нет, но ответил сервер пропускаемой площадки: лучший из них.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fallback_hit: Option<Hit>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awg: Option<AwgParams>,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error_code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub aborted: bool,
    pub elapsed_ms: u32,
}

/// Результат разрешения маршрута сканирования по `link.kernel`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedScanRoute {
    /// Имя интерфейса ядра для `SO_BINDTODEVICE` (пусто — маршрут по умолчанию).
    pub ifname: String,
    /// Внешний туннель ядра, через который пойдёт трафик сканера (по совпадению `link.kernel`).
    pub outer_tunnel: Option<TunnelRef>,
}

/// Определяет исходящий интерфейс ядра и возможный внешний туннель.
///
/// Приоритет выбора интерфейса (как в 2.x): выбор в запросе (`override_iface`) ->
/// настройка (`config_iface`) -> WAN (`default_wan`). Туннель с `defaultRoute: true`
/// без явного выбора не берётся, чтобы поиск нового сервера не шёл через сломанный WARP.
pub fn resolve_scan_route(
    override_iface: &str,
    config_iface: &str,
    tunnels: &[TunnelRef],
    default_wan: &str,
) -> Result<ResolvedScanRoute, FreeVpnError> {
    let ovr = validate_scan_iface_name(override_iface)?;
    let cfg = validate_scan_iface_name(config_iface)?;
    let explicit = if !ovr.is_empty() { ovr } else { cfg };
    let ifname = if !explicit.is_empty() {
        explicit
    } else {
        sanitize_iface_name(default_wan)
    };
    let outer_tunnel = if !ifname.is_empty() {
        tunnels.iter().find(|t| t.iface == ifname).cloned()
    } else {
        None
    };
    Ok(ResolvedScanRoute {
        ifname,
        outer_tunnel,
    })
}

/// Контекст сборки `ScanParams` (внешний маршрут, исключения, занятые IPv4).
pub struct ScanBuildContext<'a> {
    pub ifname: &'a str,
    pub outer_warp: Option<&'a TunnelRef>,
    pub exclude_endpoints: &'a [String],
    pub used_ipv4: &'a [String],
    pub salt: u64,
    /// Просить движок сообщать и об отброшенных серверах (событие `reject`).
    pub emit_rejects: bool,
}

/// Проверяет `ScanRequest`, параметры маскировки (B26) и собирает `ScanParams` (B20–B22).
/// `awg` — маскировка прогона; `req.override_awg` учитывает тот, кто её выбирал.
pub fn build_scan_params_for_route(
    req: &ScanRequest,
    account: &WarpAccount,
    awg: &AwgParams,
    ctx: &ScanBuildContext<'_>,
) -> Result<ScanParams, FreeVpnError> {
    let ifname = validate_scan_common_inputs(&req.endpoints, req.timeout_ms, ctx.ifname)?;

    let filters = normalize_filters(req.filters.clone());
    let outer_is_warp = ctx.outer_warp.is_some_and(|t| t.is_warp);
    let max_hits = if !(1..=100).contains(&req.max_hits) {
        20
    } else {
        req.max_hits
    };
    let mut max_candidates = if req.max_candidates > 0 {
        req.max_candidates.min(MAX_SCAN_CANDIDATES as u32)
    } else if filters.max_candidates > 0 {
        filters.max_candidates.min(MAX_SCAN_CANDIDATES as u32)
    } else if outer_is_warp {
        120
    } else {
        1500
    };
    if outer_is_warp {
        max_candidates = max_candidates.min(120);
    }
    let timeout_ms = if req.timeout_ms == 0 {
        1500
    } else {
        req.timeout_ms
    };

    let mut awg = validate_awg_params(awg.clone())?;
    let engine_awg = if filters.protocol == Protocol::Awg {
        if outer_is_warp {
            awg = fit_signature_runtime(awg, NESTED_SIGNATURE_MAX)?;
        }
        let sig = signature_hex_runtime(&awg, MAX_SCAN_SIGNATURE_RAW_BYTES)?;
        EngineAwg {
            jc: awg.jc,
            jmin: awg.jmin,
            jmax: awg.jmax,
            i: sig,
        }
    } else {
        EngineAwg::default()
    };

    let mut tun_ip =
        bare_ip_host(&account.address_v4).unwrap_or_else(|| DEFAULT_TUNNEL_IPV4.to_owned());
    let mut excludes = ctx.exclude_endpoints.to_vec();
    if let Some(outer) = ctx.outer_warp
        && outer.is_warp
    {
        if let Some((host, _)) = outer.endpoint.trim().split_once(':')
            && host.parse::<std::net::Ipv4Addr>().is_ok()
            && !excludes.iter().any(|e| e == host)
        {
            excludes.push(host.to_owned());
        }
        if let Some(outer_ip) = bare_ip_host(&outer.address_v4)
            && outer_ip == tun_ip
        {
            tun_ip = pick_non_colliding_ipv4("172.16.0.3", ctx.used_ipv4, &[&outer_ip]);
        }
    }

    let ports = if filters.ports.is_empty() {
        DEFAULT_PORTS.to_vec()
    } else {
        filters.ports.clone()
    };

    let exclude_colos: Vec<String> = filters
        .exclude_colos
        .into_iter()
        .filter(|c| !c.is_empty() && c.len() <= MAX_ENGINE_CODE_LEN)
        .collect();
    let allowed_countries: Vec<String> = filters
        .allowed_countries
        .into_iter()
        .filter(|c| !c.is_empty() && c.len() <= MAX_ENGINE_CODE_LEN)
        .collect();

    let (concurrency, pps, durability_pings, durability_interval_ms) = if outer_is_warp {
        (1, 20, 2, 120)
    } else {
        (48, 200, 8, 180)
    };
    // IEEE-754 double в JSON-парсере c-core/warpscout требует 0 <= seed < 2^53.
    let safe_seed = (ctx.salt & 0x001f_ffff_ffff_ffff) as i64;

    Ok(ScanParams {
        private_key: account.private_key.clone(),
        peer_public_key: if account.peer_public_key.is_empty() {
            WARP_PEER_PUBLIC_KEY.to_owned()
        } else {
            account.peer_public_key.clone()
        },
        preshared_key: String::new(),
        tunnel_ip: tun_ip,
        reserved: [0, 0, 0],
        endpoints: req.endpoints.clone(),
        prefixes: DEFAULT_PREFIXES.iter().map(|s| (*s).to_owned()).collect(),
        ports,
        exclude_endpoints: excludes,
        max_candidates,
        concurrency,
        pps,
        timeout_ms,
        deadline_ms: 180_000,
        max_hits,
        seed: safe_seed,
        ifname,
        fwmark: 0,
        awg: engine_awg,
        ping_ip: "1.1.1.1".to_owned(),
        probe_trace: true,
        trace_ip: "104.16.132.229".to_owned(),
        trace_host: "cp.cloudflare.com".to_owned(),
        probe_tg: filters.require_telegram,
        exclude_colos,
        allowed_countries,
        max_rtt_ms: filters.max_rtt_ms,
        require_trace: true,
        require_tg: filters.require_telegram,
        emit_rejects: ctx.emit_rejects,
        durability_pings,
        durability_interval_ms,
    })
}

/// План выбора учётной записи WARP для сканера с приоритетом отдельной регистрации.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ScanAccountPlan {
    /// Готовый свободный аккаунт (основной слот или существующий `scan_account`) — связь туннелей не прерывается.
    Ready(WarpAccount),
    /// Основной ключ занят (или скан идёт через внешний WARP его же ключом):
    /// сначала нужно зарегистрировать отдельную запись `scan_account`.
    /// `fallback_interrupt` задаётся только если регистрация не удастся, скан идёт не через
    /// этот же WARP-туннель и ключ занят ровно одним незащищённым собственным туннелем.
    NeedDedicated {
        avoid_pub_key: String,
        fallback_interrupt: Option<(WarpAccount, String)>,
    },
}

/// Вычисляет план выбора учётной записи для скана / `find-junk` (B18–B20).
///
/// Порядок выбора:
/// 1. Основной слот, если его ключ не занят ни одним туннелем (своим или чужим по `publicKey`)
///    и не совпадает с внешним WARP.
/// 2. Существующий отдельный слот `data.scan_account`, если его ключ свободен и не совпадает с внешним WARP.
/// 3. Если `data.scan_account` ещё не заведён — `NeedDedicated` (сначала заводится отдельная запись).
/// 4. Если отдельный слот уже заведён, но его ключ занят или совпадает с внешним WARP — отказ `KeyInUse`.
pub fn plan_scan_account_for_route(
    data: &ModuleData,
    tunnels: &[TunnelRef],
    outer_warp: Option<&TunnelRef>,
) -> Result<ScanAccountPlan, FreeVpnError> {
    let primary = data.account.as_ref().ok_or_else(|| {
        FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned())
    })?;
    if primary.private_key.trim().is_empty() || primary.public_key.trim().is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "учётная запись WARP не содержит ключевой пары".to_owned(),
        ));
    }

    let via_warp = outer_warp.is_some_and(|t| t.is_warp);
    let avoid_pub_key = if let Some(outer) = outer_warp
        && outer.is_warp
    {
        if !outer.running {
            return Err(FreeVpnError::Conflict(
                "внешний туннель WARP выключен — сначала запустите его".to_owned(),
            ));
        }
        let outer_pub = outer.local_public_key.trim();
        if outer_pub.is_empty() {
            return Err(FreeVpnError::KeyInUse {
                message:
                    "неизвестен публичный ключ внешнего туннеля WARP — скан через него запрещён"
                        .to_owned(),
                tunnels: vec![outer.name.clone()],
            });
        }
        outer_pub.to_owned()
    } else {
        String::new()
    };

    let primary_pub = primary.public_key.trim();
    let primary_matches_outer = via_warp && primary_pub == avoid_pub_key;
    let primary_owners = key_owners_in_list(tunnels, &data.tunnel_accounts, primary_pub);

    // 1. Основной слот свободен и не совпадает с внешним WARP.
    if !primary_matches_outer && primary_owners.is_empty() {
        return Ok(ScanAccountPlan::Ready(primary.clone()));
    }

    // 2. Существующий отдельный слот сканера (`scan_account`).
    if let Some(scan_acct) = &data.scan_account
        && !scan_acct.private_key.trim().is_empty()
        && !scan_acct.public_key.trim().is_empty()
    {
        let scan_pub = scan_acct.public_key.trim();
        let scan_matches_outer = via_warp && scan_pub == avoid_pub_key;
        let scan_owners = key_owners_in_list(tunnels, &data.tunnel_accounts, scan_pub);
        if !scan_matches_outer && scan_owners.is_empty() {
            return Ok(ScanAccountPlan::Ready(scan_acct.clone()));
        }
        if via_warp && scan_matches_outer {
            let outer_names = outer_warp
                .map(|o| vec![o.name.clone()])
                .unwrap_or_default();
            return Err(FreeVpnError::KeyInUse {
                message: "обе учётные записи WARP совпадают с ключом внешнего туннеля".to_owned(),
                tunnels: outer_names,
            });
        }
        if !scan_owners.is_empty() {
            let names: Vec<String> = scan_owners.iter().map(|t| t.name.clone()).collect();
            return Err(FreeVpnError::KeyInUse {
                message: format!(
                    "ключ дополнительной учётной записи сканера уже используется туннелями: {}",
                    names.join(", ")
                ),
                tunnels: names,
            });
        }
    }

    // 3. Отдельного слота ещё нет: сначала нужно зарегистрировать `scan_account`.
    // Узкий фолбэк (1 незащищённый собственный туннель) допустим только после неудачи регистрации
    // и никогда на ключе внешнего WARP-туннеля или чужого туннеля.
    let fallback_interrupt = if !primary_matches_outer && may_interrupt_owners(&primary_owners) {
        primary_owners
            .first()
            .map(|owner| (primary.clone(), owner.name.clone()))
    } else {
        None
    };

    Ok(ScanAccountPlan::NeedDedicated {
        avoid_pub_key,
        fallback_interrupt,
    })
}

/// Учётная запись для поиска автоподмены: основной слот, если свободен, затем `scan_account`, затем
/// ключ самого туннеля `target_id` — он всё равно лежит, — если им не пользуется другой туннель.
/// Регистраций у Cloudflare автоподмена не делает: `NeedDedicated` для неё — «занято». Второе в ответе —
/// ключ самого туннеля: поиск им рвёт его связь.
pub fn plan_auto_scan_account(
    data: &ModuleData,
    tunnels: &[TunnelRef],
    outer_warp: Option<&TunnelRef>,
    target_id: &str,
) -> Result<(WarpAccount, bool), FreeVpnError> {
    let refused = match plan_scan_account_for_route(data, tunnels, outer_warp) {
        Ok(ScanAccountPlan::Ready(acct)) => return Ok((acct, false)),
        Ok(ScanAccountPlan::NeedDedicated { .. }) => None,
        Err(e @ (FreeVpnError::KeyInUse { .. } | FreeVpnError::NoAccount(_))) => Some(e),
        Err(e) => return Err(e),
    };
    let target_key = tunnels
        .iter()
        .find(|t| t.id == target_id)
        .map(|t| t.local_public_key.trim())
        .unwrap_or_default();
    let owners = key_owners_in_list(tunnels, &data.tunnel_accounts, target_key);
    // Через самого себя туннель сервер не проверит: ключ был бы один на оба конца.
    let via_itself = outer_warp.is_some_and(|o| o.local_public_key.trim() == target_key);
    let own = data
        .tunnel_accounts
        .iter()
        .map(|ta| &ta.account)
        .chain(&data.account)
        .chain(&data.scan_account)
        .find(|a| a.public_key.trim() == target_key && !a.private_key.trim().is_empty());
    match own {
        Some(acct) if owners.len() == 1 && !via_itself => Ok((acct.clone(), true)),
        _ => Err(refused.unwrap_or_else(|| FreeVpnError::KeyInUse {
            message: "ключи WARP заняты туннелями, а новую запись автоподмена не регистрирует"
                .to_owned(),
            tunnels: owners.into_iter().map(|t| t.name).collect(),
        })),
    }
}

/// Профили, которые перебирает подбор маскировки: все генераторы с мусором [`WARP_JUNK`], кроме
/// уже испробованного сочетания. Тот же профиль с другим мусором испробованным не считается.
pub fn adaptive_profiles_for(base_awg: &AwgParams) -> Vec<&'static str> {
    let junk = (base_awg.jc, base_awg.jmin, base_awg.jmax);
    GENERATED_PROFILES
        .into_iter()
        .filter(|p| *p != base_awg.signature_profile || junk != WARP_JUNK)
        .collect()
}

/// Кандидат подбора маскировки: профиль с готовой сигнатурой и мусором [`WARP_JUNK`].
pub fn adaptive_candidate(profile: &str, base_awg: &AwgParams) -> Result<AwgParams, FreeVpnError> {
    ensure_signature(merge_preserved_awg3(
        AwgParams {
            signature_profile: profile.to_owned(),
            ..AwgParams::default()
        },
        base_awg,
    ))
}

/// `(Jc, Jmin, Jmax)` из `salt`. Jc — не меньше 8: почему, см. [`WARP_JUNK`].
fn random_junk(salt: u64) -> (u16, u16, u16) {
    let mut state = salt ^ 0x9e37_79b9_7f4a_7c15;
    let mut next_u64 = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let jc = 8 + (next_u64() % 5) as u16;
    let jmin = 10 + (next_u64() % 41) as u16;
    let span = 20 + (next_u64() % 81) as u16;
    (jc, jmin, jmin + span)
}

/// Генерирует кандидата маскировки AWG для одной попытки `find-junk` в рамках B26 (`none`/`custom`).
pub fn generate_find_junk_candidate(
    i1_profile: &str,
    base_awg: &AwgParams,
    salt: u64,
) -> Result<(AwgParams, String), FreeVpnError> {
    let (jc, jmin, jmax) = random_junk(salt);
    let cand = if i1_profile == "custom" {
        if base_awg.i1.trim().is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "для режима custom сначала задайте сигнатуру I1 в настройках маскировки".to_owned(),
            ));
        }
        AwgParams {
            signature_profile: "custom".to_owned(),
            jc,
            jmin,
            jmax,
            i1: base_awg.i1.clone(),
            i2: base_awg.i2.clone(),
            i3: base_awg.i3.clone(),
            i4: base_awg.i4.clone(),
            i5: base_awg.i5.clone(),
            timing_jitter: false,
            content_padding: String::new(),
            random_trailers: false,
            disable_cookies: false,
        }
    } else {
        AwgParams {
            signature_profile: "none".to_owned(),
            jc,
            jmin,
            jmax,
            ..AwgParams::default()
        }
    };
    let valid = validate_awg_params(cand)?;
    let profile = valid.signature_profile.clone();
    Ok((valid, profile))
}

/// Конечный автомат ручного скана с защитой от устаревших ответов и занятости (B20–B25).
#[derive(Debug, Default)]
pub struct ScanCoordinator {
    next_run_id: u64,
    active_scan_key: Option<String>,
    masks: MaskSearch,
    status: ScanStatus,
}

impl ScanCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &ScanStatus {
        &self.status
    }

    pub(crate) fn active_scan_key(&self) -> Option<&str> {
        self.active_scan_key.as_deref()
    }

    pub fn is_running(&self) -> bool {
        self.status.running
    }

    /// Переводит координатор в стадию подготовки до получения маршрутов и аккаунта сканера.
    pub fn begin_preparing(&mut self, now_unix: i64) -> u64 {
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.active_scan_key = None;
        self.masks = MaskSearch::default();
        self.status = ScanStatus {
            run_id,
            running: true,
            stage: ScanStage::Preparing,
            owner: "manual".to_owned(),
            started_at_unix: now_unix,
            ..ScanStatus::default()
        };
        run_id
    }

    /// Переводит подготовленный прогон в активное сканирование с фиксацией ключа.
    pub fn activate_prepared(&mut self, run_id: u64, scan_public_key: String) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.active_scan_key = Some(scan_public_key);
        self.status.stage = ScanStage::Scanning;
        true
    }

    /// Обновляет стадию активного прогона (например, переход к адаптивному подбору маски).
    pub(crate) fn set_stage(&mut self, run_id: u64, stage: ScanStage) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.stage = stage;
        true
    }

    /// Начинает прогон с маскировкой `awg` (`None` — обычный WireGuard).
    pub(crate) fn begin_mask(&mut self, run_id: u64, awg: Option<AwgParams>) {
        if self.status.running && self.status.run_id == run_id {
            self.masks.begin(awg);
        }
    }

    pub(crate) fn masks(&self) -> &MaskSearch {
        &self.masks
    }

    /// Прогон подбора кончился ошибкой: если серверы уже найдены, итог скана — они, а не ошибка.
    pub(crate) fn keep_hits_on_trial_error(&mut self, run_id: u64) -> bool {
        if !self.status.running || self.status.run_id != run_id || self.status.hits.is_empty() {
            return false;
        }
        self.status.error_code.clear();
        self.status.error.clear();
        true
    }

    /// Итог скана из нескольких прогонов: проверенные в последнем и общее время.
    pub(crate) fn set_totals(&mut self, run_id: u64, done: u32, elapsed_ms: u32) {
        if self.status.running && self.status.run_id == run_id {
            self.status.done = done;
            self.status.elapsed_ms = elapsed_ms;
        }
    }

    /// Принимает событие сканера, отбрасывая поздние/устаревшие ответы чужого `run_id` (B24).
    /// Находки и маскировка в статусе — всегда от одного, лучшего на этот момент прогона.
    pub fn on_event(&mut self, run_id: u64, ev: &EngineEvent, params: &ScanParams) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.masks.on_event(ev, params);
        let winner = self.masks.winner();
        self.status.hits = winner.hits.clone();
        self.status.awg = winner.awg.clone().filter(|_| !winner.hits.is_empty());
        match ev.kind.as_str() {
            "start" => {
                self.status.total = ev.total;
            }
            "progress" => {
                self.status.done = ev.done;
                self.status.total = ev.total;
            }
            "done" => {
                self.status.done = ev.scanned;
                self.status.aborted = ev.aborted;
                self.status.elapsed_ms = ev.elapsed_ms;
            }
            "error" => {
                self.status.error_code = FreeVpnError::Upstream(String::new()).code().to_owned();
                self.status.error = bound_scan_error(&ev.message);
            }
            _ => {}
        }
        true
    }

    /// Завершает активный прогон и гарантированно освобождает слот сканера (B23).
    pub fn finish(
        &mut self,
        run_id: u64,
        err_code: Option<&str>,
        err: Option<String>,
        aborted: bool,
        now_unix: i64,
    ) -> bool {
        if self.status.run_id != run_id || !self.status.running {
            return false;
        }
        self.status.running = false;
        self.status.finished_at_unix = now_unix;
        if aborted {
            self.status.aborted = true;
            self.status.stage = ScanStage::Cancelled;
        } else if let Some(msg) = err {
            self.status.error_code = err_code
                .unwrap_or_else(|| FreeVpnError::Upstream(String::new()).code())
                .to_owned();
            self.status.error = bound_scan_error(&msg);
            self.status.stage = ScanStage::Failed;
        } else if !self.status.error.is_empty() {
            self.status.stage = ScanStage::Failed;
        } else if self.status.hits.is_empty()
            && let Some(fallback) = self.masks.winner().fallback.clone()
        {
            let err = FreeVpnError::NoWorkingAttempt(
                "отвечают только серверы пропускаемых площадок".to_owned(),
            );
            self.status.error_code = err.code().to_owned();
            self.status.error = err.to_string();
            self.status.fallback_hit = Some(fallback);
            self.status.awg = self.masks.winner().awg.clone();
            self.status.stage = ScanStage::Failed;
        } else {
            self.status.stage = ScanStage::Done;
        }
        self.active_scan_key = None;
        true
    }

    /// Отменяет активный прогон, сохраняя уже собранные результаты; повторный вызов идемпотентен (B25).
    pub fn stop(&mut self, now_unix: i64) {
        if self.status.running {
            self.status.running = false;
            self.status.aborted = true;
            self.status.stage = ScanStage::Cancelled;
            self.status.finished_at_unix = now_unix;
            self.active_scan_key = None;
        }
    }

    /// Отменяет только указанный `run_id`, не затрагивая успевший стартовать новый прогон.
    pub fn stop_for_run(&mut self, run_id: u64, now_unix: i64) -> bool {
        if self.status.running && self.status.run_id == run_id {
            self.stop(now_unix);
            true
        } else {
            false
        }
    }
}

/// Вычисляет бюджет времени адаптивного поиска в миллисекундах (0 при выкл/wg/nested, B28).
pub fn adaptive_budget_ms(filters: &Filters, nested: bool) -> u32 {
    let f = normalize_filters(filters.clone());
    if !f.adaptive || nested {
        return 0;
    }
    adaptive_search_seconds(&f).saturating_mul(1000)
}

/// Запрос запуска `find-junk` (B31, B32; профили строго `none`/`custom` по B26).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FindJunkRequest {
    #[serde(default)]
    pub i1_profile: String,
    #[serde(default)]
    pub host_preset: String,
    #[serde(default)]
    pub domains: String,
    #[serde(default)]
    pub max_attempts: u32,
    #[serde(default)]
    pub threshold_pct: u32,
    #[serde(default)]
    pub per_subnet: usize,
    #[serde(default)]
    pub ifname: String,
    #[serde(default)]
    pub auto_apply: bool,
}

/// Запрос применения результата `find-junk` с явной привязкой к `run_id` (B35, B36).
#[derive(Debug, Clone, Default, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct FindJunkApplyRequest {
    pub run_id: u64,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub timing_jitter: Option<bool>,
    #[serde(default)]
    pub content_padding: Option<String>,
    #[serde(default)]
    pub random_trailers: Option<bool>,
    #[serde(default)]
    pub disable_cookies: Option<bool>,
}

/// Итог одной попытки `find-junk` (B33).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct JunkAttempt {
    pub attempt: u32,
    pub awg: AwgParams,
    pub profile: String,
    pub working: u32,
    pub scanned: u32,
    pub total: u32,
    pub pct: u32,
    #[serde(default)]
    pub avg_ping_ms: u32,
    pub duration_ms: u32,
    #[serde(default)]
    pub incomplete: bool,
    #[serde(default)]
    pub good_enough: bool,
}

/// Снимок состояния `find-junk` (B31–B36).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FindJunkStatus {
    pub run_id: u64,
    pub running: bool,
    pub stage: ScanStage,
    pub started_at_unix: i64,
    pub finished_at_unix: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub i1_profile: String,
    pub scan_interface: String,
    pub attempt: u32,
    pub max_attempts: u32,
    pub threshold_pct: u32,
    pub attempts: Vec<JunkAttempt>,
    pub best: Option<JunkAttempt>,
    pub applied: bool,
    pub applied_attempt: u32,
    pub aborted: bool,
    #[serde(default, skip_serializing_if = "is_false")]
    pub truncated: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error_code: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Нормализует и проверяет `FindJunkRequest` в рамках B26 (`none`/`custom` only).
pub fn normalize_find_junk_request(
    mut req: FindJunkRequest,
) -> Result<FindJunkRequest, FreeVpnError> {
    let prof = req.i1_profile.trim().to_ascii_lowercase();
    req.i1_profile = match prof.as_str() {
        "" | "none" => "none".to_owned(),
        "custom" => "custom".to_owned(),
        other => {
            return Err(FreeVpnError::InvalidInput(format!(
                "профиль сигнатуры {other:?} не поддерживается: используйте «без сигнатуры» (none) или свою (custom)"
            )));
        }
    };
    if !req.host_preset.trim().is_empty() || !req.domains.trim().is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "пресеты доменов недоступны: используйте «без сигнатуры» (none) или свою (custom)"
                .to_owned(),
        ));
    }
    req.host_preset.clear();
    req.domains.clear();
    req.ifname = validate_scan_iface_name(&req.ifname)?;
    req.max_attempts = if req.max_attempts == 0 {
        FIND_JUNK_DEFAULT_ATTEMPTS
    } else {
        req.max_attempts.min(FIND_JUNK_MAX_ATTEMPTS)
    };
    req.threshold_pct = if req.threshold_pct == 0 {
        FIND_JUNK_DEFAULT_THRESHOLD
    } else {
        req.threshold_pct.clamp(50, 100)
    };
    req.per_subnet = if req.per_subnet == 0 {
        FIND_JUNK_DEFAULT_PER_SUBNET
    } else {
        req.per_subnet.min(FIND_JUNK_MAX_PER_SUBNET)
    };
    Ok(req)
}

/// Вычисляет дедлайн одной попытки `find-junk` в миллисекундах (B31).
pub fn find_junk_deadline_ms(sample_count: usize, outer_warp: bool) -> u32 {
    if sample_count == 0 {
        return 20_000;
    }
    if outer_warp {
        return (sample_count as u32) * 4500 + 5000;
    }
    let waves = sample_count.div_ceil(24) as u32;
    (waves * 6000 + 10_000).max(25_000)
}

/// Формирует детерминированную выборку эндпоинтов по `per_subnet` на каждую подсеть WARP (B31).
pub fn build_sample_endpoints(per_subnet: usize, outer_warp: bool, seed: u64) -> Vec<String> {
    let effective_per = if outer_warp && per_subnet > 1 {
        1
    } else {
        per_subnet.clamp(1, FIND_JUNK_MAX_PER_SUBNET)
    };
    let primary_ports: [u16; 4] = [2408, 500, 1701, 4500];
    let mut out = Vec::with_capacity(DEFAULT_PREFIXES.len() * effective_per);
    let mut seen = BTreeSet::new();
    let mut state = seed ^ 0x9e37_79b9_7f4a_7c15;

    let mut next_u64 = || {
        state ^= state << 13;
        state ^= state >> 7;
        state ^= state << 17;
        state
    };

    for cidr in DEFAULT_PREFIXES {
        let Some(base) = cidr.strip_suffix(".0/24") else {
            continue;
        };
        for i in 0..effective_per {
            let host = (next_u64() % 254) as u8 + 1;
            let port = if i == 0 {
                primary_ports[(next_u64() as usize) % primary_ports.len()]
            } else {
                DEFAULT_PORTS[(next_u64() as usize) % DEFAULT_PORTS.len()]
            };
            let ep = format!("{base}.{host}:{port}");
            if seen.insert(ep.clone()) {
                out.push(ep);
            }
        }
    }
    out
}

/// Пригодна ли попытка `find-junk` к ранжированию и применению (B33, B36).
pub fn is_usable_junk_attempt(a: &JunkAttempt) -> bool {
    !a.incomplete && a.total > 0 && a.working > 0
}

/// Сравнивает кандидата `cand` с лучшим `cur` (B33).
pub fn better_junk_attempt(cand: &JunkAttempt, cur: Option<&JunkAttempt>) -> bool {
    let Some(cur) = cur else {
        return true;
    };
    if cand.working != cur.working {
        return cand.working > cur.working;
    }
    if cand.pct != cur.pct {
        return cand.pct > cur.pct;
    }
    cand.avg_ping_ms > 0 && (cur.avg_ping_ms == 0 || cand.avg_ping_ms < cur.avg_ping_ms)
}

/// Переносит флаги AWG 3.0/3.1 из текущих настроек поверх подобранной попытки (B35).
pub fn merge_preserved_awg3(mut cand: AwgParams, cur: &AwgParams) -> AwgParams {
    cand.timing_jitter = cur.timing_jitter;
    cand.content_padding = cur.content_padding.clone();
    cand.random_trailers = cur.random_trailers;
    cand.disable_cookies = cur.disable_cookies;
    cand
}

/// Конечный автомат `find-junk` с `run_id`, защитой от устаревших попыток и узким применением (B31–B36).
#[derive(Debug, Default, Clone)]
pub struct FindJunkCoordinator {
    next_run_id: u64,
    status: FindJunkStatus,
}

impl FindJunkCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &FindJunkStatus {
        &self.status
    }

    pub fn is_running(&self) -> bool {
        self.status.running
    }

    /// Переводит координатор `find-junk` в стадию подготовки.
    pub fn begin_preparing(&mut self, norm: &FindJunkRequest, now_unix: i64) -> u64 {
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.status = FindJunkStatus {
            run_id,
            running: true,
            stage: ScanStage::Preparing,
            started_at_unix: now_unix,
            i1_profile: norm.i1_profile.clone(),
            max_attempts: norm.max_attempts,
            threshold_pct: norm.threshold_pct,
            ..FindJunkStatus::default()
        };
        run_id
    }

    /// Переводит подготовленный прогон `find-junk` в активное выполнение.
    pub fn activate_prepared(&mut self, run_id: u64, scan_iface: String) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.scan_interface = scan_iface;
        self.status.stage = ScanStage::Scanning;
        true
    }

    /// Регистрирует итог попытки; отбрасывает чужой `run_id`, не ранжирует `incomplete`,
    /// возвращает `true`, если достигнут порог `threshold_pct` для досрочного завершения (B33).
    pub fn record_attempt(&mut self, run_id: u64, mut attempt: JunkAttempt) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        let complete = !attempt.incomplete && attempt.total > 0 && attempt.scanned >= attempt.total;
        attempt.incomplete = !complete;
        if attempt.working > attempt.total {
            attempt.working = attempt.total;
        }
        attempt.pct = attempt
            .working
            .saturating_mul(100)
            .checked_div(attempt.total)
            .unwrap_or(0);
        attempt.good_enough = complete && attempt.pct >= self.status.threshold_pct;

        if is_usable_junk_attempt(&attempt)
            && better_junk_attempt(&attempt, self.status.best.as_ref())
        {
            self.status.best = Some(attempt.clone());
        }
        self.status.attempt = attempt.attempt;
        let stop_early = attempt.good_enough;
        self.status.attempts.push(attempt);
        stop_early
    }

    /// Завершает серию `find-junk` (B33).
    pub fn finish(
        &mut self,
        run_id: u64,
        err_code: Option<&str>,
        err: Option<String>,
        aborted: bool,
        now_unix: i64,
    ) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.running = false;
        self.status.finished_at_unix = now_unix;
        if aborted {
            self.status.aborted = true;
            self.status.stage = ScanStage::Cancelled;
        } else if let Some(msg) = err {
            self.status.error_code = err_code
                .unwrap_or_else(|| FreeVpnError::Upstream(String::new()).code())
                .to_owned();
            self.status.error = bound_scan_error(&msg);
            self.status.stage = ScanStage::Failed;
        } else {
            self.status.stage = ScanStage::Done;
        }
        true
    }

    /// Останавливает `find-junk`, сохраняя лучшую завершённую попытку и `run_id` (B34).
    pub fn stop(&mut self, now_unix: i64) {
        if self.status.running {
            self.status.running = false;
            self.status.aborted = true;
            self.status.stage = ScanStage::Cancelled;
            self.status.finished_at_unix = now_unix;
        }
    }

    /// Останавливает только указанный `run_id`, не затрагивая новый прогон `find-junk`.
    pub fn stop_for_run(&mut self, run_id: u64, now_unix: i64) -> bool {
        if self.status.running && self.status.run_id == run_id {
            self.stop(now_unix);
            true
        } else {
            false
        }
    }

    /// Подготавливает и применяет выбранную (или лучшую) попытку к `data.config.awg` (B35, B36).
    pub fn apply(
        &self,
        req: &FindJunkApplyRequest,
        data: &mut ModuleData,
    ) -> Result<(AwgParams, u32), FreeVpnError> {
        let cp_norm = match &req.content_padding {
            Some(cp) => Some(normalize_content_padding(cp)?),
            None => None,
        };
        if self.status.running {
            return Err(FreeVpnError::ScannerBusy(
                "подбор маскировки ещё выполняется".to_owned(),
            ));
        }
        if self.status.run_id == 0 || req.run_id != self.status.run_id {
            return Err(FreeVpnError::RunIdMismatch(format!(
                "результаты подбора маскировки устарели: запрошен запуск #{}, актуален #{}",
                req.run_id, self.status.run_id
            )));
        }

        let chosen = if req.attempt == 0 {
            self.status.best.clone()
        } else {
            let found = self
                .status
                .attempts
                .iter()
                .find(|a| a.attempt == req.attempt)
                .cloned();
            if found.is_none() {
                return Err(FreeVpnError::InvalidInput(format!(
                    "попытка #{} не найдена",
                    req.attempt
                )));
            }
            found
        };

        let Some(chosen) = chosen.filter(is_usable_junk_attempt) else {
            return Err(FreeVpnError::NoWorkingAttempt(
                "рабочие завершённые параметры маскировки не найдены".to_owned(),
            ));
        };

        let mut merged = merge_preserved_awg3(chosen.awg.clone(), &data.config.awg);
        if let Some(v) = req.timing_jitter {
            merged.timing_jitter = v;
        }
        if let Some(cp) = cp_norm {
            merged.content_padding = cp;
        }
        if let Some(v) = req.random_trailers {
            merged.random_trailers = v;
        }
        if let Some(v) = req.disable_cookies {
            merged.disable_cookies = v;
        }

        let validated = validate_awg_params(merged)?;
        let saved = data.set_awg(validated);
        Ok((saved, chosen.attempt))
    }

    /// Обновляет номер текущей выполняемой попытки для активного `run_id`.
    pub fn set_current_attempt(&mut self, run_id: u64, attempt: u32) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.attempt = attempt;
        true
    }

    /// Фиксирует применение только если завершённый `run_id` совпадает с актуальным.
    pub fn mark_applied_for_run(&mut self, run_id: u64, attempt: u32) -> bool {
        if self.status.running || self.status.run_id != run_id || run_id == 0 {
            return false;
        }
        self.status.applied = true;
        self.status.applied_attempt = attempt;
        true
    }
}
