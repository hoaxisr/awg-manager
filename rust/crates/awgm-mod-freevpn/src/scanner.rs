//! Сканер WARP (`awgm-warpscout`), адаптивный подбор маски и `find-junk`.
//!
//! Реализует P2-логику пунктов B20–B25, B28–B36 без запуска реальных процессов
//! и живого сетевого сканирования:
//! - валидация параметров и сборка `ScanParams` (секретный ключ только в stdin JSON);
//! - потоковый разбор JSONL `stdout` (до 1 MiB) и ограничение `stderr` (2 KiB);
//! - привязка к `run_id`, отмена и отбрасывание устаревших ответов чужих запусков;
//! - дедупликация, сортировка (`ping_ms <= 0` в конец) и обрезка до `max_hits`;
//! - конечный автомат адаптивного подбора маски без пауз и таймеров;
//! - `find-junk`: выборка, ранжирование, отсев незавершённых попыток и узкое
//!   транзакционное применение с привязкой к `run_id`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::error::FreeVpnError;
use crate::store::ModuleData;
use crate::warp::{
    AwgParams, DEFAULT_TUNNEL_IPV4, Filters, Protocol, SIGNATURE_PROFILES, TunnelAccount,
    TunnelDirectory, TunnelRef, WarpAccount, adaptive_search_seconds, bare_ip_host,
    canonical_host_preset, canonical_protocol, ensure_signature, fit_signature,
    generate_signature_for_profile, key_owners_in_list, may_interrupt_owners, norm_host_preset,
    normalize_content_padding, normalize_filters, parse_domain_list, preset_domains,
    sanitize_iface_name, signature_hex, valid_endpoint, validate_override_awg,
};

/// Подсети Cloudflare WARP по умолчанию.
pub const DEFAULT_PREFIXES: &[&str] = &[
    "162.159.192.0/24",
    "162.159.193.0/24",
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

/// Относительный путь бинаря сканера внутри `AWGM_MODULE_DIR` (контракт `MODULES.md` §3 и `manifest.json`).
pub const SCANNER_BIN_REL: &str = "bin/awgm-warpscout";

/// Максимальная длина имени интерфейса для `SO_BINDTODEVICE` в `c-core/warpscout` (`IFNAMSIZ - 1`).
pub const MAX_SCAN_IFNAME_LEN: usize = 15;

/// Максимальная длина кода colo/country в `c-core/warpscout`.
const MAX_ENGINE_CODE_LEN: usize = 7;

/// Максимальная длина сигнатуры I1..I5 во вложенном маршруте (MTU 1280 внешнего WARP).
pub const NESTED_SIGNATURE_MAX: usize = 1200;

/// Максимальная длина текстового сообщения ошибки в статусах сканера.
pub const MAX_SCAN_ERROR_BYTES: usize = 1024;

/// Проверяет наличие исполняемого регулярного файла `AWGM_MODULE_DIR/bin/awgm-warpscout`
/// без подмены через переменные окружения и без перехода по симлинкам.
pub fn scanner_binary_path(module_dir: &Path) -> Option<PathBuf> {
    if module_dir.as_os_str().is_empty() {
        return None;
    }
    let bin_dir = module_dir.join("bin");
    if !bin_dir.symlink_metadata().ok()?.is_dir() {
        return None;
    }
    let path = bin_dir.join("awgm-warpscout");
    let meta = path.symlink_metadata().ok()?;
    if !meta.is_file() {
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

/// Потолок числа кандидатов ручного скана.
pub const MAX_SCAN_CANDIDATES: usize = 20_000;

/// Потолок одной строки JSONL из `stdout` сканера (1 MiB, B22).
pub const MAX_ENGINE_LINE_BYTES: usize = 1024 * 1024;

/// Потолок буфера `stderr` сканера (2 KiB, B22).
pub const MAX_ENGINE_STDERR_BYTES: usize = 2048;

/// Запасные маскировки для адаптивного подбора (B29).
pub const ADAPTIVE_CANDIDATES: &[(&str, &str)] = &[
    ("quic_initial", "ru_whitelist"),
    ("quic_initial", "default"),
    ("dns", ""),
    ("stun", ""),
    ("dtls", ""),
    ("sip", ""),
];

const ADAPTIVE_MIN_TRIAL_MS: u32 = 2500;
const ADAPTIVE_CANDIDATES_PER_SEC: u32 = 20;
const ADAPTIVE_MIN_CANDIDATES: u32 = 50;

const FIND_JUNK_DEFAULT_ATTEMPTS: u32 = 10;
const FIND_JUNK_MAX_ATTEMPTS: u32 = 30;
const FIND_JUNK_DEFAULT_THRESHOLD: u32 = 95;
const FIND_JUNK_DEFAULT_PER_SUBNET: usize = 2;
const FIND_JUNK_MAX_PER_SUBNET: usize = 5;

/// Блок параметров обфускации во входе `stdin` сканера `awgm-warpscout`.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct EngineAwg {
    pub jc: u16,
    pub jmin: u16,
    pub jmax: u16,
    pub i: [String; 5],
}

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
    !*v
}

/// Входной JSON для `stdin` процесса `awgm-warpscout` (B22).
///
/// `private_key` передаётся исключительно через `stdin` и скрывается в [`fmt::Debug`].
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
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub handshake_ms: u32,
    #[serde(default, skip_serializing_if = "is_zero_u32")]
    pub ping_ms: u32,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub colo: String,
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
    pub fn to_hit(&self, winning_awg: Option<AwgParams>) -> Hit {
        Hit {
            awg: winning_awg,
            endpoint: bound_field(&self.endpoint, 64),
            handshake_ms: self.handshake_ms,
            ping_ms: self.ping_ms,
            colo: bound_field(&self.colo, 32),
            loc: bound_field(&self.loc, 32),
            warp: bound_field(&self.warp, 32),
            tg_ok: self.tg_ok,
        }
    }
}

/// Разбирает одну строку JSONL `stdout` сканера с контролем лимита 1 MiB (B22).
pub fn parse_engine_event_line(line: &str) -> Result<Option<EngineEvent>, FreeVpnError> {
    if line.len() > MAX_ENGINE_LINE_BYTES {
        return Err(FreeVpnError::Upstream(format!(
            "строка вывода сканера превышает предел {} байт",
            MAX_ENGINE_LINE_BYTES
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub awg: Option<AwgParams>,
    pub endpoint: String,
    pub handshake_ms: u32,
    pub ping_ms: u32,
    pub colo: String,
    pub loc: String,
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

/// Снимок состояния сканера без секретов (B24, B25, B43).
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ScanStatus {
    pub run_id: u64,
    pub running: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub owner: String,
    pub started_at_unix: i64,
    pub finished_at_unix: i64,
    pub total: u32,
    pub done: u32,
    pub hits: Vec<Hit>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
    pub aborted: bool,
    pub elapsed_ms: u32,
}

/// Выбирает исходящий интерфейс маршрута сканера (B20).
pub fn resolve_scan_iface(override_iface: &str, config_iface: &str, default_wan: &str) -> String {
    let ovr = sanitize_iface_name(override_iface);
    if !ovr.is_empty() {
        return ovr;
    }
    let cfg = sanitize_iface_name(config_iface);
    if !cfg.is_empty() {
        return cfg;
    }
    default_wan.trim().to_owned()
}

/// Проверяет `ScanRequest`, наличие аккаунта/ключа и собирает `ScanParams` (B20, B21, B22).
pub fn build_scan_params(
    req: &ScanRequest,
    account: &WarpAccount,
    base_awg: &AwgParams,
    config_scan_iface: &str,
    default_wan: &str,
    exclude_endpoints: &[String],
    salt: u64,
) -> Result<ScanParams, FreeVpnError> {
    build_scan_params_for_route(
        req,
        account,
        base_awg,
        config_scan_iface,
        default_wan,
        exclude_endpoints,
        None,
        salt,
    )
}

/// Собирает `ScanParams` с учётом возможного внешнего маршрута WARP (`outer_warp`)
/// и ограничений контракта `c-core/warpscout`.
// Сборка параметров сканера объединяет явный вход API, состояние аккаунта/конфига и внешний маршрут без лишней промежуточной структуры.
#[allow(clippy::too_many_arguments)]
pub fn build_scan_params_for_route(
    req: &ScanRequest,
    account: &WarpAccount,
    base_awg: &AwgParams,
    config_scan_iface: &str,
    default_wan: &str,
    exclude_endpoints: &[String],
    outer_warp: Option<&TunnelRef>,
    salt: u64,
) -> Result<ScanParams, FreeVpnError> {
    if req.endpoints.len() > MAX_SCAN_CANDIDATES {
        return Err(FreeVpnError::InvalidInput(format!(
            "в списке endpoint больше {MAX_SCAN_CANDIDATES} адресов"
        )));
    }
    for ep in &req.endpoints {
        valid_endpoint(ep)?;
    }

    let filters = normalize_filters(req.filters.clone());
    let outer_is_warp = outer_warp.is_some_and(|t| t.is_warp);
    let max_hits = if req.max_hits == 0 || req.max_hits > 100 {
        20
    } else {
        req.max_hits
    };
    let max_candidates = if req.max_candidates > 0 {
        req.max_candidates.min(MAX_SCAN_CANDIDATES as u32)
    } else if filters.max_candidates > 0 {
        filters.max_candidates.min(MAX_SCAN_CANDIDATES as u32)
    } else if outer_is_warp {
        120
    } else {
        1500
    };
    let timeout_ms = if req.timeout_ms == 0 {
        1500
    } else if req.timeout_ms < 100 || req.timeout_ms > 30_000 {
        return Err(FreeVpnError::InvalidInput(
            "таймаут сканирования вне допустимого диапазона (100..=30000 мс)".to_owned(),
        ));
    } else {
        req.timeout_ms
    };

    let mut awg = match &req.override_awg {
        Some(ovr) => validate_override_awg(ovr.clone(), salt)?,
        None => base_awg.clone(),
    };
    let engine_awg = if filters.protocol == Protocol::Awg {
        if req.override_awg.is_none() {
            ensure_signature(&mut awg, salt)?;
        }
        if outer_is_warp {
            awg = fit_signature(awg, NESTED_SIGNATURE_MAX, 0, |buf| buf.fill(0x5a))?;
        }
        let sig = signature_hex(&awg, 0, |buf| buf.fill(0x5a))?;
        EngineAwg {
            jc: awg.jc,
            jmin: awg.jmin,
            jmax: awg.jmax,
            i: sig,
        }
    } else {
        EngineAwg::default()
    };

    let tun_ip = bare_ip_host(&account.address_v4).unwrap_or_else(|| DEFAULT_TUNNEL_IPV4.to_owned());
    let ports = if filters.ports.is_empty() {
        DEFAULT_PORTS.to_vec()
    } else {
        filters.ports.clone()
    };
    let ifname = resolve_scan_iface(&req.ifname, config_scan_iface, default_wan);
    if ifname.len() > MAX_SCAN_IFNAME_LEN {
        return Err(FreeVpnError::InvalidInput(format!(
            "имя интерфейса сканирования длиннее {MAX_SCAN_IFNAME_LEN} символов"
        )));
    }

    let mut excludes = exclude_endpoints.to_vec();
    if let Some(outer) = outer_warp
        && outer.is_warp
        && let Some((host, _)) = outer.endpoint.trim().split_once(':')
        && host.parse::<std::net::Ipv4Addr>().is_ok()
        && !excludes.iter().any(|e| e == host)
    {
        excludes.push(host.to_owned());
    }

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
    // IEEE-754 double в JSON-парсере c-core/warpscout требует 0 <= seed < 2^63;
    // маска 53 бит сохраняет точность без округления и исключает отрицательные значения.
    let safe_seed = (salt & 0x001f_ffff_ffff_ffff) as i64;

    Ok(ScanParams {
        private_key: account.private_key.clone(),
        peer_public_key: if account.peer_public_key.is_empty() {
            crate::warp::WARP_PEER_PUBLIC_KEY.to_owned()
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
        emit_rejects: false,
        durability_pings,
        durability_interval_ms,
    })
}

/// Генерирует кандидата маскировки AWG для одной попытки `find-junk` или адаптивного подбора
/// (диапазоны Jc 4..=6, Jmin 10..=50, Jmax = Jmin + 20..=100, профиль I1 по Go `findjunk.go`).
pub fn generate_find_junk_candidate(
    i1_profile: &str,
    domain: &str,
    host_preset: &str,
    domains_list: &str,
    salt: u64,
) -> Result<(AwgParams, String, String), FreeVpnError> {
    let mut state = salt ^ 0x9e37_79b9_7f4a_7c15;
    let mut next_u64 = || {
        state = state.wrapping_add(0x9e37_79b9_7f4a_7c15);
        let mut z = state;
        z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
        z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
        z ^ (z >> 31)
    };
    let jc = 4 + (next_u64() % 3) as u16;
    let jmin = 10 + (next_u64() % 41) as u16;
    let span = 20 + (next_u64() % 81) as u16;
    let jmax = jmin + span;

    let mut awg = AwgParams {
        signature_profile: String::new(),
        signature_host_preset: norm_host_preset(host_preset),
        signature_domain: domains_list.to_owned(),
        generated_domain: String::new(),
        jc,
        jmin,
        jmax,
        i1: String::new(),
        i2: String::new(),
        i3: String::new(),
        i4: String::new(),
        i5: String::new(),
        timing_jitter: false,
        content_padding: String::new(),
        random_trailers: false,
        disable_cookies: false,
    };

    if i1_profile == "none" {
        awg.signature_profile = "none".to_owned();
        return Ok((awg, "none".to_owned(), String::new()));
    }
    let chosen_profile = if i1_profile == "random" || i1_profile.is_empty() {
        SIGNATURE_PROFILES[(next_u64() as usize) % SIGNATURE_PROFILES.len()]
    } else {
        i1_profile
    };
    let (i1, used_domain) =
        generate_signature_for_profile(chosen_profile, domain, next_u64())?;
    awg.signature_profile = chosen_profile.to_owned();
    awg.generated_domain = used_domain.clone();
    awg.i1 = i1;
    Ok((awg, chosen_profile.to_owned(), used_domain))
}

/// Результат выбора аккаунта WARP для ручного скана или подбора маскировки (B18, B20, B51).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScanAccountChoice<'a> {
    pub account: &'a WarpAccount,
    /// Имя единственного незащищённого туннеля, чьим ключом пришлось воспользоваться
    /// при отсутствии свободного ключа (соединение этого туннеля кратко прервётся на время скана).
    pub interrupting_tunnel: Option<String>,
}

/// Выбирает аккаунт WARP для сканера с учётом маршрута (`outer_warp`), проверки занятости
/// ключа (fail-closed) и запрета сканирования через WARP его же собственным ключом
/// (B18–B20, B51, `service.go:pickScanAccount`).
pub fn select_scan_account_for_route<'a>(
    primary: Option<&'a WarpAccount>,
    tunnel_accounts: &[TunnelAccount],
    tunnels: &dyn TunnelDirectory,
    outer_warp: Option<&TunnelRef>,
) -> Result<ScanAccountChoice<'a>, FreeVpnError> {
    let acct = primary.ok_or_else(|| {
        FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned())
    })?;
    if acct.private_key.trim().is_empty() || acct.public_key.trim().is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "учётная запись WARP не содержит ключевой пары".to_owned(),
        ));
    }
    if let Some(outer) = outer_warp
        && outer.is_warp
    {
        if !outer.running {
            return Err(FreeVpnError::Conflict(
                "внешний туннель WARP выключен — сначала запустите его".to_owned(),
            ));
        }
        let outer_pub = outer.local_public_key.trim();
        if outer_pub.is_empty() {
            return Err(FreeVpnError::KeyInUse(
                "неизвестен публичный ключ внешнего туннеля WARP — скан через него запрещён"
                    .to_owned(),
            ));
        }
        if outer_pub == acct.public_key.trim() {
            return Err(FreeVpnError::KeyInUse(
                "нельзя сканировать через WARP-туннель его же собственным ключом".to_owned(),
            ));
        }
    }

    let keys = tunnels.list_keys()?;
    let owners = key_owners_in_list(&keys, tunnel_accounts, &acct.public_key);
    if owners.is_empty() {
        return Ok(ScanAccountChoice {
            account: acct,
            interrupting_tunnel: None,
        });
    }
    if may_interrupt_owners(&owners) {
        return Ok(ScanAccountChoice {
            account: acct,
            interrupting_tunnel: Some(owners[0].name.clone()),
        });
    }
    let names: Vec<String> = owners.iter().map(|o| format!("{:?}", o.name)).collect();
    Err(FreeVpnError::KeyInUse(format!(
        "ключ аккаунта WARP занят ({})",
        names.join(", ")
    )))
}

/// Проверяет пригодность ключа аккаунта для ручного скана с откатом к единственному незащищённому туннелю (B18, B20).
pub fn select_manual_scan_account<'a>(
    primary: Option<&'a WarpAccount>,
    tunnel_accounts: &[TunnelAccount],
    tunnels: &dyn TunnelDirectory,
) -> Result<&'a WarpAccount, FreeVpnError> {
    select_scan_account_for_route(primary, tunnel_accounts, tunnels, None).map(|c| c.account)
}

/// Конечный автомат ручного скана с защитой от устаревших ответов и занятости (B20–B25).
#[derive(Debug, Default)]
pub struct ScanCoordinator {
    next_run_id: u64,
    active_max_hits: usize,
    active_scan_key: Option<String>,
    status: ScanStatus,
}

impl ScanCoordinator {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn status(&self) -> &ScanStatus {
        &self.status
    }

    pub fn active_scan_key(&self) -> Option<&str> {
        self.active_scan_key.as_deref()
    }

    pub fn is_running(&self) -> bool {
        self.status.running
    }

    /// Запускает новый прогон, проверяя доступность сканера и отсутствие конкурентного запуска (B21).
    pub fn start(
        &mut self,
        scanner_available: bool,
        other_engine_busy: bool,
        max_hits: u32,
        scan_public_key: String,
        now_unix: i64,
    ) -> Result<u64, FreeVpnError> {
        if !scanner_available {
            return Err(FreeVpnError::ScannerUnavailable(
                "модуль сканера awgm-warpscout не найден".to_owned(),
            ));
        }
        if self.status.running || other_engine_busy {
            return Err(FreeVpnError::ScannerBusy(
                "сканирование или подбор маскировки уже выполняется".to_owned(),
            ));
        }
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.active_max_hits = if max_hits == 0 || max_hits > 100 {
            20
        } else {
            max_hits as usize
        };
        self.active_scan_key = Some(scan_public_key);
        self.status = ScanStatus {
            run_id,
            running: true,
            owner: "manual".to_owned(),
            started_at_unix: now_unix,
            finished_at_unix: 0,
            total: 0,
            done: 0,
            hits: Vec::new(),
            error: String::new(),
            aborted: false,
            elapsed_ms: 0,
        };
        Ok(run_id)
    }

    /// Принимает событие сканера, отбрасывая поздние/устаревшие ответы чужого `run_id` (B24).
    ///
    /// Возвращает `true`, если событие принято активным прогоном.
    pub fn on_event(
        &mut self,
        run_id: u64,
        ev: &EngineEvent,
        winning_awg: Option<AwgParams>,
    ) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        match ev.kind.as_str() {
            "start" => {
                self.status.total = ev.total;
            }
            "progress" => {
                self.status.done = ev.done;
                self.status.total = ev.total;
            }
            "hit" => {
                if ev.endpoint.trim().is_empty() {
                    return true;
                }
                let hit = ev.to_hit(winning_awg);
                if let Some(existing) = self
                    .status
                    .hits
                    .iter_mut()
                    .find(|h| h.endpoint == hit.endpoint)
                {
                    let new_rank = if hit.ping_ms == 0 { u32::MAX } else { hit.ping_ms };
                    let old_rank = if existing.ping_ms == 0 {
                        u32::MAX
                    } else {
                        existing.ping_ms
                    };
                    if (new_rank, hit.handshake_ms) < (old_rank, existing.handshake_ms) {
                        *existing = hit;
                    }
                } else {
                    self.status.hits.push(hit);
                }
                sort_hits(&mut self.status.hits);
                if self.status.hits.len() > self.active_max_hits {
                    self.status.hits.truncate(self.active_max_hits);
                }
            }
            "done" => {
                self.status.done = ev.scanned;
                self.status.aborted = ev.aborted;
                self.status.elapsed_ms = ev.elapsed_ms;
            }
            "error" => {
                self.status.error = bound_scan_error(&ev.message);
            }
            _ => {}
        }
        true
    }

    /// Завершает активный прогон и гарантированно освобождает слот сканера (B23).
    pub fn finish(&mut self, run_id: u64, err: Option<String>, aborted: bool, now_unix: i64) -> bool {
        if self.status.run_id != run_id || !self.status.running {
            return false;
        }
        self.status.running = false;
        self.status.finished_at_unix = now_unix;
        if aborted {
            self.status.aborted = true;
        }
        if let Some(msg) = err {
            self.status.error = bound_scan_error(&msg);
        }
        self.active_scan_key = None;
        true
    }

    /// Отменяет активный прогон, сохраняя уже собранные результаты; повторный вызов идемпотентен (B25).
    pub fn stop(&mut self, now_unix: i64) {
        if self.status.running {
            self.status.running = false;
            self.status.aborted = true;
            self.status.finished_at_unix = now_unix;
            self.active_scan_key = None;
        }
    }
}

/// План одного адаптивного шага сканирования (B28–B30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptiveTrial {
    pub awg: Option<AwgParams>,
    pub deadline_ms: u32,
    pub max_candidates: u32,
}

/// Итог адаптивного поиска (B28–B30).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AdaptiveResult {
    pub hits: Vec<Hit>,
    pub trials_run: usize,
    pub aborted: bool,
}

/// Вычисляет бюджет времени адаптивного поиска в миллисекундах (0 при выкл/wg/nested, B28).
pub fn adaptive_budget_ms(filters: &Filters, nested: bool) -> u32 {
    let f = normalize_filters(filters.clone());
    if !f.adaptive || nested {
        return 0;
    }
    adaptive_search_seconds(&f).saturating_mul(1000)
}

/// Переносит флаги AWG 3.0/3.1 из текущей маски поверх кандидата (B29).
pub fn preserve_awg3_flags(mut dst: AwgParams, src: &AwgParams) -> AwgParams {
    dst.timing_jitter = src.timing_jitter;
    dst.content_padding = src.content_padding.clone();
    dst.random_trailers = src.random_trailers;
    dst.disable_cookies = src.disable_cookies;
    dst
}

/// Выполняет адаптивный подбор маски через изолированный коллбэк `run_trial` без настенных часов (B28–B30).
///
/// Коллбэк получает `(trial, remaining_budget_ms)` и возвращает `(hits, elapsed_ms, cancelled)`.
pub fn run_adaptive_search<F>(
    filters: &Filters,
    base_awg: &AwgParams,
    base_deadline_ms: u32,
    base_max_candidates: u32,
    nested: bool,
    salt: u64,
    mut run_trial: F,
) -> Result<AdaptiveResult, FreeVpnError>
where
    F: FnMut(&AdaptiveTrial) -> Result<(Vec<Hit>, u32, bool), FreeVpnError>,
{
    let budget_ms = adaptive_budget_ms(filters, nested);
    let first = AdaptiveTrial {
        awg: None,
        deadline_ms: base_deadline_ms,
        max_candidates: base_max_candidates,
    };

    // Шаг 0: текущая маска. Ошибка сканера или попадания останавливают перебор сразу (B29, B30).
    let (hits, _elapsed, cancelled) = run_trial(&first)?;
    if cancelled {
        return Ok(AdaptiveResult {
            hits,
            trials_run: 1,
            aborted: true,
        });
    }
    if !hits.is_empty() || budget_ms == 0 {
        return Ok(AdaptiveResult {
            hits,
            trials_run: 1,
            aborted: false,
        });
    }

    let mut remaining_ms = budget_ms;
    let mut trials_run = 1usize;
    let total_alt = ADAPTIVE_CANDIDATES.len();

    for (idx, &(profile, host_preset)) in ADAPTIVE_CANDIDATES.iter().enumerate() {
        if remaining_ms < 100 {
            break;
        }
        let domain = if !host_preset.is_empty()
            && let Some(pool) = preset_domains(host_preset)
        {
            pool[((salt as usize).wrapping_add(idx)) % pool.len()]
        } else {
            ""
        };
        let (i1, used_domain) =
            generate_signature_for_profile(profile, domain, salt.wrapping_add(idx as u64 + 1))?;
        let mut cand = AwgParams {
            signature_profile: profile.to_owned(),
            signature_host_preset: norm_host_preset(host_preset),
            signature_domain: String::new(),
            generated_domain: used_domain,
            jc: 4 + ((idx as u16) % 3),
            jmin: 20,
            jmax: 60,
            i1,
            i2: String::new(),
            i3: String::new(),
            i4: String::new(),
            i5: String::new(),
            timing_jitter: false,
            content_padding: String::new(),
            random_trailers: false,
            disable_cookies: false,
        };
        cand = preserve_awg3_flags(cand, base_awg);

        let left_slots = (total_alt - idx) as u32;
        let share = remaining_ms / left_slots;
        let trial_deadline = share.max(remaining_ms.min(ADAPTIVE_MIN_TRIAL_MS));
        let mut trial_cands =
            ADAPTIVE_MIN_CANDIDATES.max((trial_deadline * ADAPTIVE_CANDIDATES_PER_SEC) / 1000);
        if base_max_candidates > 0 {
            trial_cands = trial_cands.min(base_max_candidates);
        }

        let trial = AdaptiveTrial {
            awg: Some(cand.clone()),
            deadline_ms: trial_deadline,
            max_candidates: trial_cands,
        };
        let (mut alt_hits, elapsed_ms, alt_cancelled) = run_trial(&trial)?;
        trials_run += 1;

        if alt_cancelled {
            return Ok(AdaptiveResult {
                hits: Vec::new(),
                trials_run,
                aborted: true,
            });
        }
        if !alt_hits.is_empty() {
            for h in &mut alt_hits {
                h.awg = Some(cand.clone());
            }
            return Ok(AdaptiveResult {
                hits: alt_hits,
                trials_run,
                aborted: false,
            });
        }
        remaining_ms = remaining_ms.saturating_sub(elapsed_ms.max(1));
    }

    // Исчерпание бюджета завершает поиск без ошибки (B30).
    Ok(AdaptiveResult {
        hits: Vec::new(),
        trials_run,
        aborted: false,
    })
}

/// Запрос запуска `find-junk` (B31, B32).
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
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub domain: String,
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
    pub started_at_unix: i64,
    pub finished_at_unix: i64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub i1_profile: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host_preset: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub domains: String,
    pub scan_interface: String,
    pub attempt: u32,
    pub max_attempts: u32,
    pub threshold_pct: u32,
    pub attempts: Vec<JunkAttempt>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub best: Option<JunkAttempt>,
    pub applied: bool,
    pub applied_attempt: u32,
    pub aborted: bool,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub error: String,
}

/// Нормализует и проверяет `FindJunkRequest` (B31, B32).
pub fn normalize_find_junk_request(mut req: FindJunkRequest) -> Result<FindJunkRequest, FreeVpnError> {
    let prof = req.i1_profile.trim().to_ascii_lowercase();
    req.i1_profile = match prof.as_str() {
        "" | "random" => "random".to_owned(),
        "none" => "none".to_owned(),
        "quic" => "quic_initial".to_owned(),
        other => canonical_protocol(other)
            .ok_or_else(|| {
                FreeVpnError::InvalidInput(format!("неизвестный профиль I1 {:?}", req.i1_profile))
            })?
            .to_owned(),
    };

    if !req.host_preset.trim().is_empty() {
        req.host_preset = canonical_host_preset(&req.host_preset)
            .ok_or_else(|| {
                FreeVpnError::InvalidInput(format!(
                    "неизвестный пресет доменов {:?}",
                    req.host_preset
                ))
            })?
            .to_owned();
    }
    if !req.domains.trim().is_empty() {
        let list = parse_domain_list(&req.domains)?;
        req.domains = list.join(", ");
        if req.host_preset.is_empty() || req.host_preset == "default" {
            req.host_preset = "custom".to_owned();
        }
    }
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
    if cand.signature_host_preset.is_empty() && cand.generated_domain.is_empty() {
        cand.signature_host_preset = cur.signature_host_preset.clone();
        if cand.signature_domain.is_empty() {
            cand.signature_domain = cur.signature_domain.clone();
        }
    }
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

    /// Запускает серию `find-junk`, фиксируя `scan_interface` и выдавая уникальный `run_id` (B31, B32).
    pub fn start(
        &mut self,
        req: FindJunkRequest,
        scanner_available: bool,
        other_engine_busy: bool,
        has_account: bool,
        pinned_scan_iface: String,
        now_unix: i64,
    ) -> Result<(u64, FindJunkRequest), FreeVpnError> {
        let norm = normalize_find_junk_request(req)?;
        if !has_account {
            return Err(FreeVpnError::NoAccount(
                "учётная запись WARP не зарегистрирована".to_owned(),
            ));
        }
        if !scanner_available {
            return Err(FreeVpnError::ScannerUnavailable(
                "модуль сканера awgm-warpscout не найден".to_owned(),
            ));
        }
        if self.status.running || other_engine_busy {
            return Err(FreeVpnError::ScannerBusy(
                "сканер уже занят".to_owned(),
            ));
        }
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.status = FindJunkStatus {
            run_id,
            running: true,
            started_at_unix: now_unix,
            finished_at_unix: 0,
            i1_profile: norm.i1_profile.clone(),
            host_preset: norm_host_preset(&norm.host_preset),
            domains: norm.domains.clone(),
            scan_interface: pinned_scan_iface,
            attempt: 0,
            max_attempts: norm.max_attempts,
            threshold_pct: norm.threshold_pct,
            attempts: Vec::new(),
            best: None,
            applied: false,
            applied_attempt: 0,
            aborted: false,
            error: String::new(),
        };
        Ok((run_id, norm))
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

        if is_usable_junk_attempt(&attempt) && better_junk_attempt(&attempt, self.status.best.as_ref())
        {
            self.status.best = Some(attempt.clone());
        }
        self.status.attempt = attempt.attempt;
        let stop_early = attempt.good_enough;
        self.status.attempts.push(attempt);
        stop_early
    }

    /// Завершает серию `find-junk` (B33).
    pub fn finish(&mut self, run_id: u64, err: Option<String>, aborted: bool, now_unix: i64) -> bool {
        if !self.status.running || self.status.run_id != run_id {
            return false;
        }
        self.status.running = false;
        self.status.finished_at_unix = now_unix;
        if aborted {
            self.status.aborted = true;
        }
        if let Some(msg) = err {
            self.status.error = bound_scan_error(&msg);
        }
        true
    }

    /// Останавливает `find-junk`, сохраняя лучшую завершённую попытку и `run_id` (B34).
    pub fn stop(&mut self, now_unix: i64) {
        if self.status.running {
            self.status.running = false;
            self.status.aborted = true;
            self.status.finished_at_unix = now_unix;
        }
    }

    /// Подготавливает и применяет выбранную (или лучшую) попытку к `data.config.awg` (B35, B36).
    ///
    /// Возвращает `(awg, attempt_num)`. После успешной записи `ModuleData` через `awgm-store`
    /// вызывающий код должен зафиксировать факт применения через [`Self::mark_applied`].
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
                "несовпадение run_id: передан {}, актуален {}",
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

        let saved = data.set_awg(merged);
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

    /// Фиксирует успешное сохранение применённой попытки в статусе координатора (B35, B36).
    pub fn mark_applied(&mut self, attempt: u32) {
        self.status.applied = true;
        self.status.applied_attempt = attempt;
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

    /// Проверяет, что все попытки привязаны к фиксированному `scan_interface` (B31).
    pub fn pinned_scan_interface(&self) -> &str {
        &self.status.scan_interface
    }

    /// Подбирает домены с чередованием по индексу попытки (B31).
    pub fn domain_for_attempt(custom_domains: &[String], preset_pool: &[&str], attempt_idx: usize) -> Option<String> {
        if !custom_domains.is_empty() {
            return Some(custom_domains[attempt_idx % custom_domains.len()].clone());
        }
        if !preset_pool.is_empty() {
            return Some(preset_pool[attempt_idx % preset_pool.len()].to_owned());
        }
        None
    }
}

/// Утилита для перебора доменов по пресету `host_preset` и списку `domains` (B31).
pub fn resolve_find_junk_domains(
    req: &FindJunkRequest,
    cfg_awg: &AwgParams,
) -> Result<(String, Vec<String>), FreeVpnError> {
    let host_preset = if !req.host_preset.is_empty() {
        req.host_preset.clone()
    } else {
        canonical_host_preset(&cfg_awg.signature_host_preset)
            .unwrap_or("default")
            .to_owned()
    };
    let custom_domains = if !req.domains.is_empty() {
        parse_domain_list(&req.domains)?
    } else if host_preset == "custom" && !cfg_awg.signature_domain.trim().is_empty() {
        parse_domain_list(&cfg_awg.signature_domain)?
    } else {
        Vec::new()
    };
    if req.i1_profile != "none" && host_preset == "custom" && custom_domains.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "укажите хотя бы один домен для перебора".to_owned(),
        ));
    }
    Ok((host_preset, custom_domains))
}

/// Проверяет, что эндпоинты в выборке не дублируются и покрывают подсети.
pub fn sample_subnet_coverage(endpoints: &[String]) -> BTreeMap<String, usize> {
    let mut counts = BTreeMap::new();
    for ep in endpoints {
        if let Some((ip, _)) = ep.split_once(':') {
            let parts: Vec<&str> = ip.split('.').collect();
            if parts.len() == 4 {
                let subnet = format!("{}.{}.{}.0/24", parts[0], parts[1], parts[2]);
                *counts.entry(subnet).or_insert(0) += 1;
            }
        }
    }
    counts
}
