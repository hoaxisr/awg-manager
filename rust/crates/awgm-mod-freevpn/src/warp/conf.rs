//! Маскировка AWG (`none` / `custom`), разбор CPS-сигнатур `I1..I5`, сборка `.conf`,
//! именование туннелей и экспорт конфигурации WARP.

use std::fmt;
use std::io::Read;
use std::time::{SystemTime, UNIX_EPOCH};

use serde::Serialize;

use crate::data::ModuleData;
use crate::error::FreeVpnError;

use super::ops::{resolve_awg_for_conf, validate_account_for_conf};
use super::validate::{hex_decode, hex_encode, valid_endpoint};
use super::{
    AwgParams, DEFAULT_MTU, DEFAULT_TUNNEL_IPV4, Filters, FreeVpnConfig, MAX_CPS_RAND_TAG_BYTES,
    MAX_CPS_RAW_BYTES, MAX_SIGNATURE_CHARS, Protocol, TargetMode, WARP_JITTER_KEEPALIVE,
    WARP_KEEPALIVE_TIMEOUT, WARP_MAX_HANDSHAKE_ATTEMPTS, WARP_PEER_PUBLIC_KEY,
    WARP_REJECT_AFTER_TIME, WARP_REKEY_AFTER_TIME, WARP_REKEY_TIMEOUT, WarpAccount,
};

/// Потолок сырого пакета `I1..I5` при работе внутри внешнего туннеля WARP (MTU 1280).
pub const NESTED_SIGNATURE_MAX: usize = 1200;

/// Потолок сырого пакета `I1..I5` во входном конфиге `c-core/warpscout`.
pub const MAX_SCAN_SIGNATURE_RAW_BYTES: usize = 1400;

const ADAPTIVE_SEARCH_DEFAULT_SEC: u32 = 30;
const ADAPTIVE_SEARCH_MIN_SEC: u32 = 12;
const ADAPTIVE_SEARCH_MAX_SEC: u32 = 120;
const MAX_FILTER_CANDIDATES: u32 = 20_000;
const MAX_FILTER_RTT_MS: u32 = 600_000;
const MAX_IFACE_LEN: usize = 15;

/// Заполняет буфер криптографически случайными байтами из `/dev/urandom`.
pub fn fill_os_random(buf: &mut [u8]) -> Result<(), FreeVpnError> {
    if buf.is_empty() {
        return Ok(());
    }
    let mut file = std::fs::File::open("/dev/urandom").map_err(|e| {
        FreeVpnError::Storage(format!(
            "системный генератор случайных чисел недоступен: {e}"
        ))
    })?;
    file.read_exact(buf)
        .map_err(|e| FreeVpnError::Storage(format!("не удалось получить случайные байты: {e}")))
}

/// Текущая метка времени Unix (32-битная) для CPS-тега `<t>`.
pub fn current_unix_u32() -> u32 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as u32)
        .unwrap_or(0)
}

/// Проверяет и нормализует `ContentPaddingAddition` (`0..=65535` или `min-max`).
pub fn normalize_content_padding(raw: &str) -> Result<String, FreeVpnError> {
    let s = raw.trim();
    if s.is_empty() {
        return Ok(String::new());
    }
    let parse_u16 = |v: &str| -> Option<u16> {
        if v.is_empty() || v.len() > 5 || !v.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        v.parse::<u16>().ok()
    };
    if let Some((lo_s, hi_s)) = s.split_once('-') {
        let lo = parse_u16(lo_s.trim());
        let hi = parse_u16(hi_s.trim());
        match (lo, hi) {
            (Some(lo), Some(hi)) if lo <= hi => Ok(format!("{lo}-{hi}")),
            _ => Err(FreeVpnError::InvalidInput(
                "ContentPadding должен быть числом 0-65535 или диапазоном min-max".to_owned(),
            )),
        }
    } else {
        match parse_u16(s) {
            Some(n) => Ok(n.to_string()),
            None => Err(FreeVpnError::InvalidInput(
                "ContentPadding должен быть числом 0-65535 или диапазоном min-max".to_owned(),
            )),
        }
    }
}

/// Разворачивает CPS-шаблон (`<b 0x...>`, `<r N>`, `<rc N>`, `<rd N>`, `<t>`, `<c>`) в байты.
pub fn cps_to_raw<F>(spec: &str, now_unix: u32, mut fill_random: F) -> Result<Vec<u8>, FreeVpnError>
where
    F: FnMut(&mut [u8]),
{
    try_cps_to_raw(spec, now_unix, |buf| {
        fill_random(buf);
        Ok(())
    })
}

fn try_cps_to_raw<F>(spec: &str, now_unix: u32, mut fill_random: F) -> Result<Vec<u8>, FreeVpnError>
where
    F: FnMut(&mut [u8]) -> Result<(), FreeVpnError>,
{
    let spec = spec.trim();
    if spec.is_empty() {
        return Ok(Vec::new());
    }
    let mut out = Vec::new();
    let bytes = spec.as_bytes();
    let mut i = 0;
    while i < bytes.len() {
        let Some(open_rel) = bytes[i..].iter().position(|&b| b == b'<') else {
            if !spec[i..].trim().is_empty() {
                return Err(FreeVpnError::InvalidInput(
                    "CPS: недопустимый текст вне тегов".to_owned(),
                ));
            }
            break;
        };
        let open = i + open_rel;
        if !spec[i..open].trim().is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "CPS: недопустимый текст вне тегов".to_owned(),
            ));
        }
        let Some(close_rel) = bytes[open + 1..].iter().position(|&b| b == b'>') else {
            return Err(FreeVpnError::InvalidInput(
                "CPS: незакрытый тег".to_owned(),
            ));
        };
        let close = open + 1 + close_rel;
        let inner = &spec[open + 1..close];
        let tag_end = inner
            .find(|c: char| !(c.is_ascii_alphanumeric() || c == '_'))
            .unwrap_or(inner.len());
        if tag_end == 0 {
            return Err(FreeVpnError::InvalidInput("CPS: пустой тег".to_owned()));
        }
        let rest = &inner[tag_end..];
        if !rest.is_empty() && !rest.starts_with(char::is_whitespace) {
            return Err(FreeVpnError::InvalidInput(format!(
                "CPS: некорректный тег <{inner}>"
            )));
        }
        i = close + 1;
        let tag = inner[..tag_end].to_ascii_lowercase();
        let arg = rest.trim();

        match tag.as_str() {
            "b" => {
                let h = arg
                    .strip_prefix("0x")
                    .or_else(|| arg.strip_prefix("0X"))
                    .unwrap_or(arg);
                let decoded = hex_decode(h)
                    .map_err(|e| FreeVpnError::InvalidInput(format!("CPS <b>: {e}")))?;
                out.extend_from_slice(&decoded);
            }
            "r" | "rc" | "rd" => {
                if arg.is_empty() || !arg.bytes().all(|b| b.is_ascii_digit()) {
                    return Err(FreeVpnError::InvalidInput(format!(
                        "CPS <{tag} {arg}>: неверная длина"
                    )));
                }
                let n: usize = arg.parse().map_err(|_| {
                    FreeVpnError::InvalidInput(format!("CPS <{tag} {arg}>: неверная длина"))
                })?;
                if n > MAX_CPS_RAND_TAG_BYTES {
                    return Err(FreeVpnError::InvalidInput(format!(
                        "CPS <{tag} {arg}>: неверная длина"
                    )));
                }
                let mut buf = vec![0u8; n];
                fill_random(&mut buf)?;
                match tag.as_str() {
                    "rc" => {
                        const LETTERS: &[u8] =
                            b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ";
                        for b in &mut buf {
                            *b = LETTERS[usize::from(*b) % LETTERS.len()];
                        }
                    }
                    "rd" => {
                        for b in &mut buf {
                            *b = b'0' + (*b % 10);
                        }
                    }
                    _ => {}
                }
                out.extend_from_slice(&buf);
            }
            "t" => out.extend_from_slice(&now_unix.to_be_bytes()),
            "c" => out.extend_from_slice(&[0, 0, 0, 0]),
            other => {
                return Err(FreeVpnError::InvalidInput(format!(
                    "CPS: неизвестный тег <{other}>"
                )));
            }
        }
    }
    if out.len() > MAX_CPS_RAW_BYTES {
        return Err(FreeVpnError::InvalidInput(format!(
            "CPS: пакет {} байт больше {MAX_CPS_RAW_BYTES}",
            out.len()
        )));
    }
    Ok(out)
}

pub fn check_signature_packets(awg: &AwgParams) -> Result<(), FreeVpnError> {
    let total_chars = awg.i1.len() + awg.i2.len() + awg.i3.len() + awg.i4.len() + awg.i5.len();
    if total_chars > MAX_SIGNATURE_CHARS {
        return Err(FreeVpnError::InvalidInput(format!(
            "суммарная длина сигнатур I1–I5 ({total_chars} символов) превышает предел {MAX_SIGNATURE_CHARS}"
        )));
    }
    for (idx, spec) in [&awg.i1, &awg.i2, &awg.i3, &awg.i4, &awg.i5]
        .into_iter()
        .enumerate()
    {
        if spec.contains(['\r', '\n', '\0']) {
            return Err(FreeVpnError::InvalidInput(format!(
                "I{} содержит недопустимый символ",
                idx + 1
            )));
        }
        cps_to_raw(spec, 0, |buf| buf.fill(0x55)).map_err(|e| {
            FreeVpnError::InvalidInput(format!("сигнатура I{}: {e}", idx + 1))
        })?;
    }
    Ok(())
}

pub fn normalize_awg_params(mut a: AwgParams) -> AwgParams {
    if a.jc > 128 {
        a.jc = 128;
    }
    if a.jmin > 1280 {
        a.jmin = 1280;
    }
    if a.jmax < a.jmin {
        a.jmax = a.jmin;
    }
    if a.jmax > 1280 {
        a.jmax = 1280;
    }
    let prof = a.signature_profile.trim().to_ascii_lowercase();
    if prof.is_empty() || prof == "none" {
        a.signature_profile = "none".to_owned();
        a.i1.clear();
        a.i2.clear();
        a.i3.clear();
        a.i4.clear();
        a.i5.clear();
    } else if prof == "custom" {
        a.signature_profile = "custom".to_owned();
    }
    a
}

/// Строгая проверка и нормализация `AwgParams`: допустимы только `"none"` и `"custom"`.
pub fn validate_awg_params(mut input: AwgParams) -> Result<AwgParams, FreeVpnError> {
    input.content_padding = normalize_content_padding(&input.content_padding)?;
    let prof = input.signature_profile.trim().to_ascii_lowercase();
    match prof.as_str() {
        "" | "none" => {
            input.signature_profile = "none".to_owned();
            input.i1.clear();
            input.i2.clear();
            input.i3.clear();
            input.i4.clear();
            input.i5.clear();
        }
        "custom" => {
            input.signature_profile = "custom".to_owned();
            check_signature_packets(&input)?;
        }
        other => {
            return Err(FreeVpnError::InvalidInput(format!(
                "профиль сигнатуры {other:?} не поддерживается: используйте «без сигнатуры» (none) или свою (custom)"
            )));
        }
    }
    Ok(normalize_awg_params(input))
}

pub fn normalize_config(mut c: FreeVpnConfig) -> FreeVpnConfig {
    c.scan_interface = sanitize_iface_name(&c.scan_interface);
    c.awg = normalize_awg_params(c.awg);
    c
}

/// Нормализует имя сетевого интерфейса ядра Linux (`1..=15` безопасных ASCII); невалидное -> `""`.
pub fn sanitize_iface_name(raw: &str) -> String {
    let s = raw.trim();
    if s.is_empty()
        || s.len() > MAX_IFACE_LEN
        || s == "."
        || s == ".."
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
    {
        return String::new();
    }
    s.to_owned()
}

/// Строгая проверка имени интерфейса сканирования (пустая строка допустима — маршрут по умолчанию).
pub fn validate_scan_iface_name(raw: &str) -> Result<String, FreeVpnError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Ok(String::new());
    }
    let clean = sanitize_iface_name(trimmed);
    if clean.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "некорректное имя интерфейса сканирования (допустимо до 15 символов [A-Za-z0-9._-])"
                .to_owned(),
        ));
    }
    Ok(clean)
}

/// Бюджет адаптивного подбора маскировки в секундах (12..=120, по умолчанию 30).
pub fn adaptive_search_seconds(f: &Filters) -> u32 {
    if f.search_seconds == 0 {
        ADAPTIVE_SEARCH_DEFAULT_SEC
    } else {
        f.search_seconds
            .clamp(ADAPTIVE_SEARCH_MIN_SEC, ADAPTIVE_SEARCH_MAX_SEC)
    }
}

fn normalize_code_list(raw: Vec<String>) -> Vec<String> {
    let mut out = Vec::new();
    for item in raw {
        let code = item.trim().to_ascii_uppercase();
        if code.is_empty() || code.len() > 7 || !code.bytes().all(|b| b.is_ascii_alphanumeric()) {
            continue;
        }
        if !out.contains(&code) {
            out.push(code);
        }
    }
    out
}

/// Нормализует фильтры сканера (коды ДЦ/стран, порты, потолок кандидатов, бюджет adaptive).
pub fn normalize_filters(mut f: Filters) -> Filters {
    f.exclude_colos = normalize_code_list(f.exclude_colos);
    f.allowed_countries = normalize_code_list(f.allowed_countries);
    let mut ports = Vec::new();
    for p in f.ports {
        if p > 0 && !ports.contains(&p) {
            ports.push(p);
        }
    }
    f.ports = ports;
    if f.max_candidates > MAX_FILTER_CANDIDATES {
        f.max_candidates = MAX_FILTER_CANDIDATES;
    }
    if f.max_rtt_ms > MAX_FILTER_RTT_MS {
        f.max_rtt_ms = MAX_FILTER_RTT_MS;
    }
    if f.protocol == Protocol::Wg {
        f.adaptive = false;
    }
    if f.adaptive {
        f.search_seconds = adaptive_search_seconds(&f);
    }
    f
}

/// Преобразует `I1..I5` в 5 hex-строк сырых байтов для `stdin` процесса `awgm-warpscout`.
pub fn signature_hex<F>(
    awg: &AwgParams,
    now_unix: u32,
    mut fill_random: F,
) -> Result<[String; 5], FreeVpnError>
where
    F: FnMut(&mut [u8]),
{
    let specs = [&awg.i1, &awg.i2, &awg.i3, &awg.i4, &awg.i5];
    let mut out = std::array::from_fn(|_| String::new());
    for (idx, spec) in specs.into_iter().enumerate() {
        let raw = cps_to_raw(spec, now_unix, &mut fill_random)
            .map_err(|e| FreeVpnError::InvalidInput(format!("I{}: {e}", idx + 1)))?;
        if !raw.is_empty() {
            out[idx] = hex_encode(&raw);
        }
    }
    Ok(out)
}

/// Подгоняет `I1..I5` под потолок `max_raw` байт (для маршрута через внешний WARP с MTU 1280).
pub fn fit_signature<F>(
    mut awg: AwgParams,
    max_raw: usize,
    now_unix: u32,
    mut fill_random: F,
) -> Result<AwgParams, FreeVpnError>
where
    F: FnMut(&mut [u8]),
{
    let slots = [
        &mut awg.i1,
        &mut awg.i2,
        &mut awg.i3,
        &mut awg.i4,
        &mut awg.i5,
    ];
    for (idx, spec) in slots.into_iter().enumerate() {
        let raw = cps_to_raw(spec, now_unix, &mut fill_random)
            .map_err(|e| FreeVpnError::InvalidInput(format!("сигнатура I{}: {e}", idx + 1)))?;
        if raw.len() > max_raw {
            *spec = format!("<b 0x{}>", hex_encode(&raw[..max_raw]));
        }
    }
    Ok(awg)
}

/// Разворачивает `I1..I5` в 5 hex-строк для `awgm-warpscout` с реальным временем (`<t>`)
/// и `/dev/urandom` (`<r>/<rc>/<rd>`), проверяя потолок сырого пакета `max_raw` байт.
pub fn signature_hex_runtime(
    awg: &AwgParams,
    max_raw: usize,
) -> Result<[String; 5], FreeVpnError> {
    let now_unix = current_unix_u32();
    let specs = [&awg.i1, &awg.i2, &awg.i3, &awg.i4, &awg.i5];
    let mut out = std::array::from_fn(|_| String::new());
    for (idx, spec) in specs.into_iter().enumerate() {
        let raw = try_cps_to_raw(spec, now_unix, fill_os_random).map_err(|e| match e {
            FreeVpnError::InvalidInput(msg) => {
                FreeVpnError::InvalidInput(format!("I{}: {msg}", idx + 1))
            }
            other => other,
        })?;
        if raw.len() > max_raw {
            return Err(FreeVpnError::InvalidInput(format!(
                "сигнатура I{} ({} байт) превышает предел сканера ({max_raw} байт)",
                idx + 1,
                raw.len()
            )));
        }
        if !raw.is_empty() {
            out[idx] = hex_encode(&raw);
        }
    }
    Ok(out)
}

/// Подгоняет `I1..I5` под потолок `max_raw` байт с реальным временем и `/dev/urandom`.
pub fn fit_signature_runtime(
    mut awg: AwgParams,
    max_raw: usize,
) -> Result<AwgParams, FreeVpnError> {
    let now_unix = current_unix_u32();
    let slots = [
        &mut awg.i1,
        &mut awg.i2,
        &mut awg.i3,
        &mut awg.i4,
        &mut awg.i5,
    ];
    for (idx, spec) in slots.into_iter().enumerate() {
        let raw = try_cps_to_raw(spec, now_unix, fill_os_random).map_err(|e| match e {
            FreeVpnError::InvalidInput(msg) => {
                FreeVpnError::InvalidInput(format!("сигнатура I{}: {msg}", idx + 1))
            }
            other => other,
        })?;
        if raw.len() > max_raw {
            *spec = format!("<b 0x{}>", hex_encode(&raw[..max_raw]));
        }
    }
    Ok(awg)
}

/// Опции сборки `.conf` без привязки к версии прошивки.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ConfOptions {
    pub mtu: u16,
    pub include_awg3: bool,
    pub include_awg31: bool,
    pub range_keepalive: bool,
}

impl Default for ConfOptions {
    fn default() -> Self {
        Self {
            mtu: DEFAULT_MTU,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: true,
        }
    }
}

/// Собирает текст `.conf` WireGuard/AmneziaWG с безопасными для WARP параметрами.
pub fn build_conf_with_options(
    account: &WarpAccount,
    awg: &AwgParams,
    protocol: Protocol,
    endpoint: &str,
    opts: ConfOptions,
) -> String {
    let mtu = if opts.mtu == 0 { DEFAULT_MTU } else { opts.mtu };
    let mut b = String::new();
    b.push_str("[Interface]\n");
    b.push_str(&format!("PrivateKey = {}\n", account.private_key));
    let mut addr = account.address_v4.trim().to_owned();
    if addr.is_empty() {
        addr = DEFAULT_TUNNEL_IPV4.to_owned();
    }
    if !addr.contains('/') {
        addr.push_str("/32");
    }
    b.push_str(&format!("Address = {addr}\n"));
    b.push_str("DNS = 1.1.1.1, 1.0.0.1\n");
    b.push_str(&format!("MTU = {mtu}\n"));

    if protocol != Protocol::Wg {
        if awg.jc > 0 {
            b.push_str(&format!(
                "Jc = {}\nJmin = {}\nJmax = {}\n",
                awg.jc, awg.jmin, awg.jmax
            ));
        }
        b.push_str("S1 = 0\nS2 = 0\nH1 = 1\nH2 = 2\nH3 = 3\nH4 = 4\n");
        for (i, v) in [&awg.i1, &awg.i2, &awg.i3, &awg.i4, &awg.i5]
            .into_iter()
            .enumerate()
        {
            if !v.trim().is_empty() {
                b.push_str(&format!("I{} = {v}\n", i + 1));
            }
        }
        if opts.include_awg3 {
            if let Ok(cp) = normalize_content_padding(&awg.content_padding)
                && !cp.is_empty()
            {
                b.push_str(&format!("ContentPaddingAddition = {cp}\n"));
            }
            if awg.timing_jitter {
                b.push_str(&format!(
                    "RekeyAfterTime = {WARP_REKEY_AFTER_TIME}\nRekeyTimeout = {WARP_REKEY_TIMEOUT}\nRejectAfterTime = {WARP_REJECT_AFTER_TIME}\nKeepaliveTimeout = {WARP_KEEPALIVE_TIMEOUT}\nMaxHandshakeAttempts = {WARP_MAX_HANDSHAKE_ATTEMPTS}\n"
                ));
            }
        }
        if opts.include_awg31 {
            if awg.random_trailers {
                b.push_str("RandomTrailers = on\n");
            }
            if awg.disable_cookies {
                b.push_str("DisableCookies = on\n");
            }
        }
    }

    b.push_str("\n[Peer]\n");
    let peer = if account.peer_public_key.is_empty() {
        WARP_PEER_PUBLIC_KEY
    } else {
        &account.peer_public_key
    };
    b.push_str(&format!("PublicKey = {peer}\n"));
    b.push_str("AllowedIPs = 0.0.0.0/0\n");
    b.push_str(&format!("Endpoint = {endpoint}\n"));
    if protocol != Protocol::Wg && opts.include_awg3 && opts.range_keepalive && awg.timing_jitter {
        b.push_str(&format!("PersistentKeepalive = {WARP_JITTER_KEEPALIVE}\n"));
    } else {
        b.push_str("PersistentKeepalive = 25\n");
    }
    b
}

const NON_COLO_WORDS: &[&str] = &[
    "AWG", "VPN", "PRO", "MAX", "DNS", "WAN", "LAN", "NAT", "RAW", "TCP", "UDP", "ONE", "APP",
    "CLI", "BOT", "NET", "NEW", "OLD", "TOP",
];

pub fn is_valid_colo_code(s: &str) -> bool {
    s.len() == 3 && s.bytes().all(|b| b.is_ascii_uppercase())
}

/// Обновляет трёхбуквенный код узла в стандартном имени карточки WARP (`WARP`, `WARP HEL`, `WARP 2`).
pub fn derive_warp_tunnel_name(current_name: &str, new_colo: &str) -> Option<String> {
    let colo = new_colo.trim().to_ascii_uppercase();
    if !is_valid_colo_code(&colo) || NON_COLO_WORDS.contains(&colo.as_str()) {
        return None;
    }
    let trimmed = current_name.trim();
    let (prefix, rest) = if let Some(r) = trimmed.strip_prefix("WARP-in-WARP") {
        ("WARP-in-WARP", r)
    } else {
        ("WARP", trimmed.strip_prefix("WARP")?)
    };
    let (old_colo, suffix) = parse_colo_and_suffix(rest)?;
    if let Some(old) = old_colo
        && NON_COLO_WORDS.contains(&old)
    {
        return None;
    }
    let next = match suffix {
        Some(num) => format!("{prefix} {colo} {num}"),
        None => format!("{prefix} {colo}"),
    };
    if next == trimmed || next.len() > 64 {
        return None;
    }
    Some(next)
}

fn parse_colo_and_suffix(rest: &str) -> Option<(Option<&str>, Option<&str>)> {
    if rest.is_empty() {
        return Some((None, None));
    }
    let after_space = rest.strip_prefix(' ')?;
    if after_space.is_empty() {
        return None;
    }
    if after_space.bytes().all(|b| b.is_ascii_digit()) {
        return Some((None, Some(after_space)));
    }
    let (first, tail) = match after_space.split_once(' ') {
        Some((f, t)) => (f, Some(t)),
        None => (after_space, None),
    };
    if !is_valid_colo_code(first) {
        return None;
    }
    if let Some(num) = tail {
        if num.is_empty() || !num.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        return Some((Some(first), Some(num)));
    }
    Some((Some(first), None))
}

/// Запрос экспорта `.conf` (единственная точка явного раскрытия `PrivateKey`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ExportRequest {
    pub endpoint: String,
    pub colo: String,
    pub protocol: String,
    pub mtu: u16,
    pub awg: Option<AwgParams>,
}

/// Результат экспорта `.conf`.
#[derive(Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ExportResult {
    pub filename: String,
    pub content: String,
}

impl fmt::Debug for ExportResult {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ExportResult")
            .field("filename", &self.filename)
            .field("content", &"<redacted conf>")
            .finish()
    }
}

/// Экспорт `.conf` для основного аккаунта WARP.
pub fn export_conf(data: &ModuleData, req: &ExportRequest) -> Result<ExportResult, FreeVpnError> {
    let acct = data.account.as_ref().ok_or_else(|| {
        FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned())
    })?;
    export_conf_for_account(data, acct, req)
}

/// Экспорт `.conf` для собственного WARP-туннеля из `tunnel_accounts`.
pub fn export_tunnel_conf(
    data: &ModuleData,
    mode: TargetMode,
    tunnel_id: &str,
    req: &ExportRequest,
) -> Result<ExportResult, FreeVpnError> {
    let id = tunnel_id.trim();
    if id.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "не указан идентификатор туннеля".to_owned(),
        ));
    }
    if !data.is_owned(id) {
        return Err(FreeVpnError::NotOwned(format!(
            "туннель {id:?} не создан модулем freevpn"
        )));
    }
    let acct = data
        .tunnel_accounts
        .iter()
        .find(|ta| ta.tunnel_mode == mode && ta.tunnel_id == id)
        .map(|ta| &ta.account)
        .ok_or_else(|| {
            FreeVpnError::NoAccount(format!("для туннеля {id:?} не найдена учётная запись WARP"))
        })?;
    export_conf_for_account(data, acct, req)
}

fn export_conf_for_account(
    data: &ModuleData,
    acct: &WarpAccount,
    req: &ExportRequest,
) -> Result<ExportResult, FreeVpnError> {
    valid_endpoint(&req.endpoint)?;
    let protocol = Protocol::parse(&req.protocol)?;
    let clean = validate_account_for_conf(acct)?;
    let awg = resolve_awg_for_conf(&data.config.awg, req.awg.as_ref(), protocol)?;
    let mtu = if req.mtu == 0 {
        DEFAULT_MTU
    } else if (576..=1500).contains(&req.mtu) {
        req.mtu
    } else {
        return Err(FreeVpnError::InvalidInput(
            "MTU должен быть в диапазоне 576..1500".to_owned(),
        ));
    };
    let content = build_conf_with_options(
        &clean,
        &awg,
        protocol,
        req.endpoint.trim(),
        ConfOptions {
            mtu,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: true,
        },
    );
    let colo = req.colo.trim().to_ascii_uppercase();
    let filename = if is_valid_colo_code(&colo) && !NON_COLO_WORDS.contains(&colo.as_str()) {
        format!("warp-{}.conf", colo.to_ascii_lowercase())
    } else {
        "warp.conf".to_owned()
    };
    Ok(ExportResult { filename, content })
}
