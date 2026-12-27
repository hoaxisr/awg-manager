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

// Макрос — выше модулей: они видят только объявленное до них.
/// [`RunFields`] из статуса скана или `find-junk`.
macro_rules! run_fields {
    ($status:expr) => {{
        let s = &mut $status;
        (&mut s.running, &mut s.finished_at_unix, &mut s.aborted, &mut s.stage, &mut s.error_code, &mut s.error)
    }};
}

mod mask;
mod request;
mod coordinator;
mod find_junk;
pub use mask::{MaskRun, MaskSearch, adaptive_candidate, adaptive_profiles_for, generate_find_junk_candidate};
pub(crate) use request::validate_scan_common_inputs;
pub use request::{ResolvedScanRoute, ScanAccountPlan, ScanBuildContext, ScanRequest, ScanStage, ScanStatus, build_scan_params_for_route, plan_auto_scan_account, plan_scan_account_for_route, resolve_scan_route};
pub use coordinator::{ScanCoordinator, adaptive_budget_ms};
pub use find_junk::{FindJunkApplyRequest, FindJunkCoordinator, FindJunkRequest, FindJunkStatus, JunkAttempt, better_junk_attempt, build_sample_endpoints, find_junk_deadline_ms, is_usable_junk_attempt, merge_preserved_awg3, normalize_find_junk_request};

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

/// Поля статуса прогона, которыми он закрывается: идёт ли, когда кончился, отменён ли, стадия, код и
/// текст отказа.
type RunFields<'a> = (
    &'a mut bool,
    &'a mut i64,
    &'a mut bool,
    &'a mut ScanStage,
    &'a mut String,
    &'a mut String,
);

/// Прогон кончился: отмена и отказ движка (без его кода — `upstream`) решают стадию сразу. `true` — не
/// было ни того ни другого, итог определяет вызывающий.
fn close_run(run: RunFields<'_>, err_code: Option<&str>, err: Option<String>, aborted: bool, now_unix: i64) -> bool {
    let (running, finished_at_unix, was_aborted, stage, error_code, error) = run;
    *running = false;
    *finished_at_unix = now_unix;
    if aborted {
        *was_aborted = true;
        *stage = ScanStage::Cancelled;
    } else if let Some(msg) = err {
        let code = err_code.unwrap_or_else(|| FreeVpnError::Upstream(String::new()).code());
        *error_code = code.to_owned();
        *error = bound_scan_error(&msg);
        *stage = ScanStage::Failed;
    } else {
        return true;
    }
    false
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
