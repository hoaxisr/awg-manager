//! Чистые доменные мутации аккаунта/настроек и планирование создания/смены эндпоинта
//! туннелей WARP.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Serialize;

use crate::data::ModuleData;
use crate::address_holder::AddressHolder;
use crate::error::FreeVpnError;
use crate::signature::{ensure_signature, is_generated_profile};
use crate::warp_import::parse_account_import;

use super::conf::{
    derive_warp_tunnel_name, is_valid_colo_code, normalize_config, validate_awg_params,
    validate_scan_iface_name,
};
use super::validate::{
    bare_ip_host, canonical_base64, normalize_tunnel_ipv4, public_key_of, valid_endpoint,
};
use super::{
    AwgParams, ConfigPatch, DEFAULT_TUNNEL_IPV4, FreeVpnConfig, LicenseWarning, ObfuscationSource,
    Protocol, PublicWarpAccount, RouteRef, Target, TargetMode, TargetsSnapshot, TunnelAccount, TunnelRef,
    WARP_PEER_PUBLIC_KEY, WarpAccount,
};

mod owners;
mod create;
pub(crate) use owners::{check_key_free, check_target_is_ours, key_owners_in_list, owners_of_keys};
pub use owners::{check_address_available, check_owned_warp_target_exact, list_targets, may_interrupt_owners, pick_non_colliding_ipv4};
pub use create::{ExecutedWarpCreate, PreparedWarpSwap, WarpCreatePlan, prepare_create_reuse_account};
pub(crate) use create::{resolve_create_address_v4, resolve_create_name};

/// Параметры обновления туннеля через `PUT /tunnels/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwapOptions {
    pub protocol: Option<Protocol>,
    pub awg: Option<AwgParams>,
}

/// Доменный запрос `POST /api/m/freevpn/apply` (только WARP).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ApplyRequest {
    pub action: String,
    pub endpoint: String,
    pub colo: String,
    /// `None` — не назван: у нового туннеля вид по умолчанию, у смены сервера — вид самого туннеля.
    pub mode: Option<TargetMode>,
    pub target_id: String,
    pub name: String,
    pub address_v4: String,
    pub protocol: String,
    pub awg: Option<AwgParams>,
    pub reuse_account: bool,
}

/// Результат `POST /api/m/freevpn/apply`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ApplyResult {
    pub tunnel_id: String,
    pub name: String,
    pub endpoint: String,
    #[serde(default)]
    pub account_reused: bool,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub warnings: Vec<LicenseWarning>,
    /// Для «Получить WARP»: отличить связь через новый сервер от прежней.
    #[serde(skip)]
    pub before: BeforeWrite,
}

/// Что ядро говорило о туннеле до записи.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BeforeWrite {
    pub enabled: bool,
    pub handshake: Option<u64>,
    pub reason: Option<String>,
}

impl BeforeWrite {
    /// Туннеля ещё не было; создаётся он включённым.
    pub const NEW: BeforeWrite = BeforeWrite {
        enabled: true,
        handshake: None,
        reason: None,
    };
}

fn same_account_content(a: &WarpAccount, b: &WarpAccount) -> bool {
    a.id == b.id
        && a.token == b.token
        && a.private_key == b.private_key
        && a.public_key == b.public_key
        && a.peer_public_key == b.peer_public_key
        && a.address_v4 == b.address_v4
        && a.address_v6 == b.address_v6
        && a.client_id == b.client_id
        && a.account_type == b.account_type
        && a.warp_plus == b.warp_plus
        && a.license_unverified == b.license_unverified
        && a.has_token == b.has_token
        && a.imported == b.imported
        && a.license == b.license
        && a.token_origin == b.token_origin
}

pub(crate) fn validate_account_for_conf(acct: &WarpAccount) -> Result<WarpAccount, FreeVpnError> {
    let mut clean = acct.clone();
    clean.private_key = canonical_base64(&acct.private_key, 32).ok_or_else(|| {
        FreeVpnError::InvalidInput("некорректный приватный ключ аккаунта WARP".to_owned())
    })?;
    let derived_pub = public_key_of(&clean.private_key)?;
    if !acct.public_key.trim().is_empty() {
        let supplied = canonical_base64(&acct.public_key, 32).ok_or_else(|| {
            FreeVpnError::InvalidInput("некорректный публичный ключ аккаунта WARP".to_owned())
        })?;
        if supplied != derived_pub {
            return Err(FreeVpnError::InvalidInput(
                "несоответствующая пара ключей аккаунта WARP".to_owned(),
            ));
        }
    }
    clean.public_key = derived_pub;
    clean.peer_public_key = if acct.peer_public_key.trim().is_empty() {
        WARP_PEER_PUBLIC_KEY.to_owned()
    } else {
        canonical_base64(&acct.peer_public_key, 32).ok_or_else(|| {
            FreeVpnError::InvalidInput("некорректный публичный ключ сервера WARP".to_owned())
        })?
    };
    clean.address_v4 = if acct.address_v4.trim().is_empty() {
        DEFAULT_TUNNEL_IPV4.to_owned()
    } else {
        normalize_tunnel_ipv4(&acct.address_v4)?
    };
    Ok(clean)
}

/// Маскировка, с которой туннель создаётся: проверенная и с готовой сигнатурой.
pub(crate) fn resolve_awg_for_conf(
    base: &AwgParams,
    override_awg: Option<&AwgParams>,
    protocol: Protocol,
) -> Result<AwgParams, FreeVpnError> {
    if protocol == Protocol::Wg {
        return Ok(AwgParams {
            signature_profile: "none".to_owned(),
            ..AwgParams::default()
        });
    }
    ensure_signature(validate_awg_params(override_awg.unwrap_or(base).clone())?)
}

/// Импорт аккаунта WARP в `ModuleData` с проверкой занятости ключа; прежняя регистрация уходит в
/// `pending_retire`.
pub fn import_account(
    data: &mut ModuleData,
    tunnels: &[TunnelRef],
    raw: &str,
    now_unix: i64,
) -> Result<PublicWarpAccount, FreeVpnError> {
    let mut acct = parse_account_import(raw, now_unix)?;
    check_key_free(
        tunnels,
        &data.tunnel_accounts,
        &acct.public_key,
        "ключ из импортируемых данных",
        "действия с аккаунтом разорвут их соединение; используйте отдельный конфиг или аккаунт",
    )?;

    let old = data.account.clone();
    // Тот же ключ без токена в файле (`.conf`) — та же регистрация, текущая или ждущая снятия: замени
    // её записью без токена, и её уже не снять у Cloudflare и лицензию не сменить. Из
    // `pending_retire` ставшую рабочей запись убирает `normalize_in_place`.
    if !acct.has_token
        && let Some(live) = old
            .iter()
            .chain(&data.pending_retire)
            .find(|a| a.has_token && a.private_key == acct.private_key)
    {
        acct.id = live.id.clone();
        acct.token = live.token.clone();
        acct.has_token = true;
        acct.token_origin = live.token_origin.clone();
        acct.license = live.license.clone();
        acct.license_unverified = live.license_unverified;
        acct.account_type = live.account_type.clone();
        acct.warp_plus = live.warp_plus;
    }
    if let Some(prev) = &old
        && same_account_content(prev, &acct)
    {
        acct.created_at_unix = prev.created_at_unix;
    }

    let public = acct.to_public();
    data.account = Some(acct);
    data.pending_key = None;

    if let Some(prev) = old {
        data.push_pending_retire(prev);
    }
    Ok(public)
}

/// Настройка пользовательского IPv4 адреса туннеля (B13–B14).
pub fn set_address(
    data: &mut ModuleData,
    used_ipv4: &[String],
    raw_address: &str,
) -> Result<PublicWarpAccount, FreeVpnError> {
    let mut acct = data.account.clone().ok_or_else(|| {
        FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned())
    })?;
    let trimmed = raw_address.trim();
    let norm = if trimmed.is_empty() {
        DEFAULT_TUNNEL_IPV4.to_owned()
    } else {
        let candidate = normalize_tunnel_ipv4(trimmed)?;
        check_address_available(&candidate, used_ipv4)?;
        candidate
    };
    acct.address_v4 = norm;
    let public = acct.to_public();
    data.account = Some(acct);
    Ok(public)
}

/// Локальное удаление основного аккаунта WARP и отдельного слота сканера с проверкой
/// занятости ключей (B15, B18–B19); обе регистрации уходят в долговечный `pending_retire`.
pub fn delete_account(
    data: &mut ModuleData,
    tunnels: &[TunnelRef],
) -> Result<(), FreeVpnError> {
    if let Some(existing) = &data.account {
        check_key_free(
            tunnels,
            &data.tunnel_accounts,
            &existing.public_key,
            "ключ текущего аккаунта",
            "удаление снимет его регистрацию у Cloudflare; сначала удалите туннели",
        )?;
    }
    if let Some(scan_acct) = &data.scan_account {
        check_key_free(
            tunnels,
            &data.tunnel_accounts,
            &scan_acct.public_key,
            "ключ дополнительной учётной записи сканера",
            "удаление снимет его регистрацию у Cloudflare; сначала удалите туннели",
        )?;
    }
    data.pending_key = None;
    if let Some(prev) = data.account.take() {
        data.push_pending_retire(prev);
    }
    if let Some(prev_scan) = data.scan_account.take() {
        data.push_pending_retire(prev_scan);
    }
    Ok(())
}

/// Предел `check.excludeColos` в ядре.
const EXCLUDE_COLOS_MAX: usize = 64;

/// Проверяет список пропускаемых площадок и убирает повторы (B37, B46).
pub(crate) fn validate_exclude_colos(raw: Vec<String>) -> Result<Vec<String>, FreeVpnError> {
    let mut out: Vec<String> = Vec::new();
    for code in raw {
        if !is_valid_colo_code(&code) {
            return Err(FreeVpnError::InvalidInput(
                "код пропускаемого сервера — три латинские буквы в верхнем регистре".to_owned(),
            ));
        }
        if !out.contains(&code) {
            out.push(code);
        }
    }
    // Список уходит и в проверку туннелей: длиннее ядро не примет, и не создался бы ни один.
    if out.len() > EXCLUDE_COLOS_MAX {
        return Err(FreeVpnError::InvalidInput(format!(
            "пропускаемых серверов не больше {EXCLUDE_COLOS_MAX}"
        )));
    }
    Ok(out)
}

/// Частичное обновление настроек `POST /config` (B37): не затирает неуказанные поля.
pub fn apply_config_patch(
    data: &mut ModuleData,
    patch: ConfigPatch,
) -> Result<FreeVpnConfig, FreeVpnError> {
    let mut cfg = data.config.clone();
    if let Some(route_opt) = patch.warp_api_route {
        cfg.warp_api_route = route_opt;
    }
    if let Some(route_opt) = patch.proton_api_route {
        cfg.proton_api_route = route_opt;
    }
    if let Some(raw_iface) = patch.scan_interface {
        cfg.scan_interface = validate_scan_iface_name(&raw_iface)?;
    }
    if let Some(codes) = patch.exclude_colos {
        cfg.exclude_colos = validate_exclude_colos(codes)?;
    }
    if let Some(awg_patch) = patch.awg {
        let mut awg = cfg.awg;
        // Сигнатура прежнего профиля новому не подходит: пустая соберётся при использовании.
        if let Some(profile) = &awg_patch.signature_profile
            && is_generated_profile(&profile.trim().to_ascii_lowercase())
            && *profile != awg.signature_profile
        {
            for i in [&mut awg.i1, &mut awg.i2, &mut awg.i3, &mut awg.i4, &mut awg.i5] {
                i.clear();
            }
        }
        if let Some(v) = awg_patch.signature_profile {
            awg.signature_profile = v;
        }
        if let Some(v) = awg_patch.jc {
            awg.jc = v;
        }
        if let Some(v) = awg_patch.jmin {
            awg.jmin = v;
        }
        if let Some(v) = awg_patch.jmax {
            awg.jmax = v;
        }
        if let Some(v) = awg_patch.i1 {
            awg.i1 = v;
        }
        if let Some(v) = awg_patch.i2 {
            awg.i2 = v;
        }
        if let Some(v) = awg_patch.i3 {
            awg.i3 = v;
        }
        if let Some(v) = awg_patch.i4 {
            awg.i4 = v;
        }
        if let Some(v) = awg_patch.i5 {
            awg.i5 = v;
        }
        if let Some(v) = awg_patch.timing_jitter {
            awg.timing_jitter = v;
        }
        if let Some(v) = awg_patch.content_padding {
            awg.content_padding = v;
        }
        if let Some(v) = awg_patch.random_trailers {
            awg.random_trailers = v;
        }
        if let Some(v) = awg_patch.disable_cookies {
            awg.disable_cookies = v;
        }
        cfg.awg = validate_awg_params(awg)?;
    }
    let normalized = normalize_config(cfg);
    data.config = normalized.clone();
    Ok(normalized)
}
