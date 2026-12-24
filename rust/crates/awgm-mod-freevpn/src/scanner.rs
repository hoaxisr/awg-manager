//! Домен сканера WARP (`awgm-warpscout`), адаптивный подбор маскировки и `find-junk`.
//!
//! - валидация параметров и сборка `ScanParams` (секретный ключ только в stdin JSON);
//! - разбор JSONL `stdout` (до 1 MiB) и ограничение `stderr` (2 KiB);
//! - привязка к `run_id`, отмена и отбрасывание устаревших ответов чужих запусков;
//! - дедупликация, сортировка (`ping_ms == 0` в конец) и обрезка до `max_hits`;
//! - сопоставление интерфейса по `link.kernel` и учёт маршрута по умолчанию (`defaultRoute`);
//! - планирование отдельной учётной записи сканера до любого прерывания одиночного туннеля;
//! - адаптивный подбор маскировки и `find-junk` строго в разрешённом B26 пространстве (`none`/`custom`).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};
use zeroize::Zeroize;

use crate::data::ModuleData;
use crate::error::FreeVpnError;
use crate::warp::{
    AwgParams, DEFAULT_TUNNEL_IPV4, Filters, MAX_SCAN_SIGNATURE_RAW_BYTES, NESTED_SIGNATURE_MAX,
    Protocol, TunnelRef, WARP_PEER_PUBLIC_KEY, WarpAccount, adaptive_search_seconds, bare_ip_host,
    fit_signature_runtime, key_owners_in_list, may_interrupt_owners, normalize_content_padding,
    normalize_filters, pick_non_colliding_ipv4, sanitize_iface_name, signature_hex_runtime,
    valid_ipv4_endpoint, validate_awg_params, validate_scan_iface_name,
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

const ADAPTIVE_MIN_TRIAL_MS: u32 = 2500;
const ADAPTIVE_CANDIDATES_PER_SEC: u32 = 20;
const ADAPTIVE_MIN_CANDIDATES: u32 = 50;

/// Запасные профили `(Jc, Jmin, Jmax)` для адаптивного подбора в разрешённом B26-пространстве.
const ADAPTIVE_JUNK_PRESETS: &[(u16, u16, u16)] = &[
    (4, 15, 45),
    (5, 30, 80),
    (6, 40, 110),
    (3, 10, 30),
    (0, 0, 0),
];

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

fn is_zero_u32(v: &u32) -> bool {
    *v == 0
}

fn is_false(v: &bool) -> bool {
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

/// Снимок состояния сканера без секретов (B24, B25).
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

/// Результат разрешения маршрута сканирования по `link.kernel` и `defaultRoute`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ResolvedScanRoute {
    /// Имя интерфейса ядра для `SO_BINDTODEVICE` (пусто — маршрут по умолчанию).
    pub ifname: String,
    /// Внешний туннель ядра, через который пойдёт трафик сканера (по совпадению `link.kernel`
    /// либо как активный `defaultRoute: true` туннель при пустом `ifname`).
    pub outer_tunnel: Option<TunnelRef>,
}

/// Определяет исходящий интерфейс ядра и возможный внешний туннель.
///
/// Приоритет выбора интерфейса: явный `override_iface` -> `config_iface` -> активный туннель
/// с `defaultRoute: true` -> `default_wan` (из `GET /ndms/rci/show/ip/route` + `GET /ndms/interfaces`).
/// Сопоставление туннелей идёт строго по имени интерфейса ядра (`TunnelRef.iface` = `link.kernel`).
/// В `ResolvedScanRoute.ifname` возвращается эффективное kernel-имя интерфейса, чтобы в сканер
/// не передавалась пустая строка вместо default WAN или default-route туннеля.
pub fn resolve_scan_route(
    override_iface: &str,
    config_iface: &str,
    tunnels: &[TunnelRef],
    default_wan: &str,
) -> Result<ResolvedScanRoute, FreeVpnError> {
    let ovr = validate_scan_iface_name(override_iface)?;
    let cfg = validate_scan_iface_name(config_iface)?;
    let explicit = if !ovr.is_empty() { ovr } else { cfg };
    if !explicit.is_empty() {
        let outer_tunnel = tunnels.iter().find(|t| t.iface == explicit).cloned();
        return Ok(ResolvedScanRoute {
            ifname: explicit,
            outer_tunnel,
        });
    }
    if let Some(def_tun) = tunnels.iter().find(|t| t.default_route && t.running) {
        let ifname = if !def_tun.iface.trim().is_empty() {
            sanitize_iface_name(&def_tun.iface)
        } else {
            sanitize_iface_name(default_wan)
        };
        return Ok(ResolvedScanRoute {
            ifname,
            outer_tunnel: Some(def_tun.clone()),
        });
    }
    let def_iface = sanitize_iface_name(default_wan);
    let outer_tunnel = if !def_iface.is_empty() {
        tunnels.iter().find(|t| t.iface == def_iface).cloned()
    } else {
        None
    };
    Ok(ResolvedScanRoute {
        ifname: def_iface,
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
}

/// Проверяет `ScanRequest`, параметры маскировки (B26) и собирает `ScanParams` (B20–B22).
pub fn build_scan_params_for_route(
    req: &ScanRequest,
    account: &WarpAccount,
    base_awg: &AwgParams,
    ctx: &ScanBuildContext<'_>,
) -> Result<ScanParams, FreeVpnError> {
    if req.endpoints.len() > MAX_SCAN_CANDIDATES {
        return Err(FreeVpnError::InvalidInput(format!(
            "в списке endpoint больше {MAX_SCAN_CANDIDATES} адресов"
        )));
    }
    for ep in &req.endpoints {
        valid_ipv4_endpoint(ep)?;
    }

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
    } else if !(100..=30_000).contains(&req.timeout_ms) {
        return Err(FreeVpnError::InvalidInput(
            "таймаут сканирования вне допустимого диапазона (100..=30000 мс)".to_owned(),
        ));
    } else {
        req.timeout_ms
    };

    let mut awg = match &req.override_awg {
        Some(ovr) => validate_awg_params(ovr.clone())?,
        None => validate_awg_params(base_awg.clone())?,
    };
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
    let ifname = validate_scan_iface_name(ctx.ifname)?;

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
        emit_rejects: false,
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

/// Строит список запасных кандидатов маскировки для адаптивного поиска в рамках B26 (`none`/`custom`).
pub fn adaptive_candidates_for(base_awg: &AwgParams) -> Vec<AwgParams> {
    let mut out = Vec::new();
    let has_custom_sig = base_awg.signature_profile == "custom" && !base_awg.i1.trim().is_empty();

    if has_custom_sig {
        let mut custom_alt = base_awg.clone();
        custom_alt.jc = if base_awg.jc == 5 { 4 } else { 5 };
        custom_alt.jmin = 20;
        custom_alt.jmax = 60;
        if let Ok(valid) = validate_awg_params(custom_alt) {
            out.push(valid);
        }
    }

    for &(jc, jmin, jmax) in ADAPTIVE_JUNK_PRESETS {
        let cand = preserve_awg3_flags(
            AwgParams {
                signature_profile: "none".to_owned(),
                jc,
                jmin,
                jmax,
                ..AwgParams::default()
            },
            base_awg,
        );
        if let Ok(valid) = validate_awg_params(cand)
            && valid != *base_awg
            && !out.contains(&valid)
        {
            out.push(valid);
        }
    }
    out
}

/// Генерирует кандидата маскировки AWG для одной попытки `find-junk` в рамках B26 (`none`/`custom`).
pub fn generate_find_junk_candidate(
    i1_profile: &str,
    base_awg: &AwgParams,
    salt: u64,
) -> Result<(AwgParams, String), FreeVpnError> {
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
        self.active_max_hits = if !(1..=100).contains(&max_hits) {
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
                    let new_rank = if hit.ping_ms == 0 {
                        u32::MAX
                    } else {
                        hit.ping_ms
                    };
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
    pub fn finish(
        &mut self,
        run_id: u64,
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

    /// Отменяет только указанный `run_id`, не затрагивая успевший стартовать новый прогон.
    pub fn stop_for_run(&mut self, run_id: u64, now_unix: i64) -> bool {
        if self.status.running && self.status.run_id == run_id {
            self.stop(now_unix);
            true
        } else {
            false
        }
    }

    /// Фиксирует отмену скана, остановленного во время подготовки до запуска `awgm-warpscout`.
    pub fn abort_before_spawn(&mut self, now_unix: i64) -> ScanStatus {
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.active_scan_key = None;
        self.status = ScanStatus {
            run_id,
            running: false,
            owner: "manual".to_owned(),
            started_at_unix: now_unix,
            finished_at_unix: now_unix,
            total: 0,
            done: 0,
            hits: Vec::new(),
            error: String::new(),
            aborted: true,
            elapsed_ms: 0,
        };
        self.status.clone()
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

/// Выполняет адаптивный подбор маски через коллбэк `run_trial` без настенных часов (B28–B30).
pub fn run_adaptive_search<F>(
    filters: &Filters,
    base_awg: &AwgParams,
    base_deadline_ms: u32,
    base_max_candidates: u32,
    nested: bool,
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

    let candidates = adaptive_candidates_for(base_awg);
    let total_alt = candidates.len();
    let mut remaining_ms = budget_ms;
    let mut trials_run = 1usize;

    for (idx, cand) in candidates.into_iter().enumerate() {
        if remaining_ms < 100 {
            break;
        }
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

    Ok(AdaptiveResult {
        hits: Vec::new(),
        trials_run,
        aborted: false,
    })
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
            return Err(FreeVpnError::ScannerBusy("сканер уже занят".to_owned()));
        }
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.status = FindJunkStatus {
            run_id,
            running: true,
            started_at_unix: now_unix,
            finished_at_unix: 0,
            i1_profile: norm.i1_profile.clone(),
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

    /// Останавливает только указанный `run_id`, не затрагивая новый прогон `find-junk`.
    pub fn stop_for_run(&mut self, run_id: u64, now_unix: i64) -> bool {
        if self.status.running && self.status.run_id == run_id {
            self.stop(now_unix);
            true
        } else {
            false
        }
    }

    /// Фиксирует отмену `find-junk`, остановленного во время подготовки до запуска `awgm-warpscout`.
    pub fn abort_before_spawn(
        &mut self,
        norm: &FindJunkRequest,
        pinned_scan_iface: String,
        now_unix: i64,
    ) -> FindJunkStatus {
        self.next_run_id += 1;
        let run_id = self.next_run_id;
        self.status = FindJunkStatus {
            run_id,
            running: false,
            started_at_unix: now_unix,
            finished_at_unix: now_unix,
            i1_profile: norm.i1_profile.clone(),
            scan_interface: pinned_scan_iface,
            attempt: 0,
            max_attempts: norm.max_attempts,
            threshold_pct: norm.threshold_pct,
            attempts: Vec::new(),
            best: None,
            applied: false,
            applied_attempt: 0,
            aborted: true,
            error: String::new(),
        };
        self.status.clone()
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

    pub fn pinned_scan_interface(&self) -> &str {
        &self.status.scan_interface
    }
}

/// Подсчитывает покрытие подсетей в выборке `find-junk` (проверка B31).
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
