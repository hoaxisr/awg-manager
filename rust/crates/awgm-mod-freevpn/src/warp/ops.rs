//! Чистые доменные мутации аккаунта/настроек и планирование создания/смены эндпоинта
//! туннелей WARP.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Serialize;

use crate::data::ModuleData;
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
    Protocol, PublicWarpAccount, RouteRef, TargetMode, TargetsSnapshot, TunnelAccount, TunnelRef,
    WARP_PEER_PUBLIC_KEY, WarpAccount,
};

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
    pub mode: TargetMode,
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

/// Все туннели ядра, работающие на ключе `pub_key`: по `publicKey` из `GET /tunnels` — чьи бы они
/// ни были, и по записям `tunnel_accounts` живых своих туннелей.
pub(crate) fn key_owners_in_list(
    tunnels: &[TunnelRef],
    tunnel_accounts: &[TunnelAccount],
    pub_key: &str,
) -> Vec<TunnelRef> {
    let pub_key = pub_key.trim();
    if pub_key.is_empty() {
        return Vec::new();
    }
    let mut owners = Vec::new();
    let mut seen = BTreeSet::new();
    let mut by_key = BTreeMap::new();
    for t in tunnels {
        let k = (t.mode, t.id.clone());
        let mut entry = t.clone();
        if entry.name.trim().is_empty() {
            entry.name = entry.id.clone();
        }
        if entry.local_public_key.trim() == pub_key && seen.insert(k.clone()) {
            owners.push(entry.clone());
        }
        by_key.insert(k, entry);
    }
    for ta in tunnel_accounts {
        let k = (ta.tunnel_mode, ta.tunnel_id.clone());
        if ta.account.public_key.trim() != pub_key || seen.contains(&k) {
            continue;
        }
        if let Some(alive) = by_key.get(&k) {
            seen.insert(k);
            owners.push(alive.clone());
        }
    }
    owners
}

/// Отказ `409 freevpn.key_in_use` с именами туннелей, если ключ `pub_key` занят (B18).
/// `what` — чей это ключ, `advice` — чем грозит действие и что делать.
pub(crate) fn check_key_free(
    tunnels: &[TunnelRef],
    tunnel_accounts: &[TunnelAccount],
    pub_key: &str,
    what: &str,
    advice: &str,
) -> Result<(), FreeVpnError> {
    let names: Vec<String> = key_owners_in_list(tunnels, tunnel_accounts, pub_key)
        .into_iter()
        .map(|t| t.name)
        .collect();
    if names.is_empty() {
        return Ok(());
    }
    Err(FreeVpnError::KeyInUse {
        message: format!("{what} занят туннелями: {} — {advice}", names.join(", ")),
        tunnels: names,
    })
}

/// Допустим ли узкий фолбэк сканирования ключом владельцев: ключ ничей или у ровно одного
/// незащищённого собственного WARP-туннеля (чужие, защищённые и туннели ProtonVPN не прерываются).
pub fn may_interrupt_owners(owners: &[TunnelRef]) -> bool {
    owners.is_empty()
        || (owners.len() == 1
            && owners[0].owned
            && !owners[0].protected
            && owners[0].is_warp
            && !owners[0].is_proton)
}

/// Выбирает свободный локальный IPv4 из `172.16.0.2..=254` / `172.16.1.2..=254` для отдельного
/// аккаунта сканера или нового туннеля без коллизии с туннелями ядра и интерфейсами роутера.
pub fn pick_non_colliding_ipv4(preferred: &str, used_ipv4: &[String], avoid: &[&str]) -> String {
    let mut occupied = BTreeSet::new();
    for ip in used_ipv4 {
        if let Some(host) = bare_ip_host(ip) {
            occupied.insert(host);
        }
    }
    for ip in avoid {
        if let Some(host) = bare_ip_host(ip) {
            occupied.insert(host);
        }
    }
    if let Some(host) = bare_ip_host(preferred)
        && !occupied.contains(&host)
    {
        return host;
    }
    for sub in 0u8..=1 {
        for last in 2u8..=254 {
            let cand = format!("172.16.{sub}.{last}");
            if !occupied.contains(&cand) {
                return cand;
            }
        }
    }
    "172.16.0.3".to_owned()
}

/// Проверяет, что IPv4-адрес не занят ни туннелем ядра, ни интерфейсом роутера (B14).
pub fn check_address_available(candidate: &str, used_ipv4: &[String]) -> Result<(), FreeVpnError> {
    let Some(cand_host) = bare_ip_host(candidate) else {
        return Ok(());
    };
    if used_ipv4
        .iter()
        .filter_map(|u| bare_ip_host(u))
        .any(|h| h == cand_host)
    {
        return Err(FreeVpnError::AddressInUse(format!(
            "IPv4-адрес {cand_host} уже занят туннелем или интерфейсом роутера"
        )));
    }
    Ok(())
}

pub fn check_owned_warp_target_exact(
    ref_tun: &TunnelRef,
    expected_mode: TargetMode,
    expected_id: &str,
    owned: &[String],
) -> Result<(), FreeVpnError> {
    if ref_tun.mode != expected_mode || ref_tun.id != expected_id {
        return Err(FreeVpnError::NotOwned(
            "целевой туннель не совпадает с запрошенным".to_owned(),
        ));
    }
    if ref_tun.protected {
        return Err(FreeVpnError::NotOwned(
            "туннель защищён от изменений".to_owned(),
        ));
    }
    if !owned.iter().any(|id| id == &ref_tun.id) {
        return Err(FreeVpnError::NotOwned(format!(
            "туннель {:?} не создан модулем freevpn",
            ref_tun.id
        )));
    }
    if ref_tun.is_proton || !ref_tun.is_warp {
        return Err(FreeVpnError::NotOwned(
            "выбранный туннель не относится к WARP".to_owned(),
        ));
    }
    Ok(())
}

pub fn list_targets(
    mut targets: Vec<TunnelRef>,
    mut obfuscation_sources: Vec<ObfuscationSource>,
    used_ipv4: &[String],
    wan_routes: Vec<RouteRef>,
    default_wan_iface: &str,
) -> TargetsSnapshot {
    targets.sort_by(|a, b| a.mode.cmp(&b.mode).then_with(|| a.name.cmp(&b.name)));
    obfuscation_sources.sort_by(|a, b| {
        b.running
            .cmp(&a.running)
            .then_with(|| a.is_warp.cmp(&b.is_warp))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut used_set = BTreeSet::new();
    for ip in used_ipv4 {
        if let Some(host) = bare_ip_host(ip) {
            used_set.insert(host);
        }
    }
    let default_route_tunnel_id = targets
        .iter()
        .find(|t| t.default_route && t.running)
        .map(|t| t.id.clone());
    let default_wan = default_wan_iface.trim();
    let mut seen_routes = BTreeSet::new();
    let mut routes: Vec<RouteRef> = Vec::new();
    for mut wan in wan_routes {
        let name = wan.name.trim().to_owned();
        if name.is_empty() || !seen_routes.insert(name.clone()) {
            continue;
        }
        wan.name = name;
        wan.default_route =
            default_route_tunnel_id.is_none() && !default_wan.is_empty() && wan.name == default_wan;
        routes.push(wan);
    }
    for t in &targets {
        if t.protected || t.iface.trim().is_empty() || !seen_routes.insert(t.iface.clone()) {
            continue;
        }
        let is_default = (t.default_route && t.running)
            || (default_route_tunnel_id.is_none()
                && !default_wan.is_empty()
                && t.iface == default_wan);
        routes.push(RouteRef {
            name: t.iface.clone(),
            label: if t.name.trim().is_empty() {
                t.iface.clone()
            } else {
                t.name.clone()
            },
            kind: if t.is_warp {
                "warp".to_owned()
            } else {
                "tunnel".to_owned()
            },
            up: t.running,
            default_route: is_default,
            tunnel_id: t.id.clone(),
            tunnel_mode: t.mode,
        });
    }
    routes.sort_by(|a, b| {
        b.up.cmp(&a.up)
            .then_with(|| b.default_route.cmp(&a.default_route))
            .then_with(|| a.name.cmp(&b.name))
    });
    TargetsSnapshot {
        targets,
        obfuscation_sources,
        used_ipv4: used_set.into_iter().collect(),
        routes,
        default_route_tunnel_id,
    }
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
            FreeVpnError::InvalidInput("некорректный публичный ключ пира WARP".to_owned())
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

/// Подготовленный план создания WARP-туннеля до `POST /tunnels`.
pub struct WarpCreatePlan {
    pub(crate) mode: TargetMode,
    pub(crate) name: String,
    pub(crate) address_v4: String,
    pub(crate) protocol: Protocol,
    pub(crate) awg: AwgParams,
    pub(crate) endpoint: String,
    pub(crate) tunnel_account: WarpAccount,
    pub(crate) account_reused: bool,
    pub(crate) warnings: Vec<LicenseWarning>,
    pub(crate) temp_created: bool,
}

impl fmt::Debug for WarpCreatePlan {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("WarpCreatePlan")
            .field("mode", &self.mode)
            .field("name", &self.name)
            .field("endpoint", &self.endpoint)
            .field("account_reused", &self.account_reused)
            .field("temp_created", &self.temp_created)
            .finish()
    }
}

impl WarpCreatePlan {
    pub fn mode(&self) -> TargetMode {
        self.mode
    }
    pub fn name(&self) -> &str {
        &self.name
    }
    pub fn address_v4(&self) -> &str {
        &self.address_v4
    }
    pub fn protocol(&self) -> Protocol {
        self.protocol
    }
    pub fn awg(&self) -> &AwgParams {
        &self.awg
    }
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
    pub fn tunnel_account(&self) -> &WarpAccount {
        &self.tunnel_account
    }
    pub fn temp_created(&self) -> bool {
        self.temp_created
    }

    pub fn finish(self, created: TunnelRef) -> ExecutedWarpCreate {
        let result = ApplyResult {
            tunnel_id: created.id.clone(),
            name: created.name.clone(),
            endpoint: self.endpoint,
            account_reused: self.account_reused,
            warnings: self.warnings,
            before: BeforeWrite::NEW,
        };
        ExecutedWarpCreate {
            mode: self.mode,
            tunnel_id: created.id,
            tunnel_account: self.tunnel_account,
            result,
        }
    }
}

/// Результат успешного `POST /tunnels` для чистой фиксации в `ModuleData`.
pub struct ExecutedWarpCreate {
    mode: TargetMode,
    tunnel_id: String,
    tunnel_account: WarpAccount,
    result: ApplyResult,
}

impl ExecutedWarpCreate {
    pub fn tunnel_id(&self) -> &str {
        &self.tunnel_id
    }

    pub fn commit_to_data(&self, data: &mut ModuleData) -> ApplyResult {
        data.mark_owned(self.tunnel_id.clone());
        data.tunnel_accounts
            .retain(|ta| !(ta.tunnel_mode == self.mode && ta.tunnel_id == self.tunnel_id));
        data.tunnel_accounts.push(TunnelAccount {
            tunnel_mode: self.mode,
            tunnel_id: self.tunnel_id.clone(),
            account: self.tunnel_account.clone(),
        });
        self.result.clone()
    }
}

/// Проверяет и вычисляет IPv4-адрес создаваемого туннеля с проверкой занятости.
pub(crate) fn resolve_create_address_v4(
    raw_override: &str,
    fallback_addr: &str,
    used_ipv4: &[String],
) -> Result<String, FreeVpnError> {
    let trimmed = raw_override.trim();
    if trimmed.is_empty() {
        let preferred =
            bare_ip_host(fallback_addr).unwrap_or_else(|| DEFAULT_TUNNEL_IPV4.to_owned());
        return Ok(pick_non_colliding_ipv4(&preferred, used_ipv4, &[]));
    }
    let candidate = normalize_tunnel_ipv4(trimmed)?;
    check_address_available(&candidate, used_ipv4)?;
    Ok(candidate)
}

/// Имя без номера в конце: «WARP HEL 2» → «WARP HEL».
fn without_number(name: &str) -> &str {
    name.rsplit_once(' ')
        .filter(|(_, num)| num.bytes().all(|b| b.is_ascii_digit()))
        .map_or(name, |(base, _)| base)
}

/// Имя, которое даёт сам модуль, свободное среди туннелей: занято — первый свободный номер
/// («WARP HEL», «WARP HEL 2», «WARP HEL 3»).
fn free_tunnel_name(name: String, tunnels: &[TunnelRef]) -> String {
    let taken = |n: &str| tunnels.iter().any(|t| t.name.trim() == n);
    if !taken(&name) {
        return name;
    }
    let base = without_number(&name);
    let mut next = base.to_owned();
    let mut num = 1u32;
    while taken(&next) {
        num += 1;
        next = format!("{base} {num}");
    }
    next
}

/// Вычисляет имя создаваемого туннеля с учётом `colo`. Введённое пользователем не меняется, даже
/// если занято, — кроме имени стандартного вида («WARP», «WARP 4»): в него вставляется код площадки.
pub(crate) fn resolve_create_name(
    raw_name: &str,
    colo: &str,
    tunnels: &[TunnelRef],
) -> String {
    let given = raw_name.trim();
    let name = if given.is_empty() { "WARP" } else { given };
    match derive_warp_tunnel_name(name, colo) {
        Some(derived) => free_tunnel_name(derived, tunnels),
        None if given.is_empty() => free_tunnel_name(name.to_owned(), tunnels),
        None => name.to_owned(),
    }
}

/// Подготавливает офлайн-создание туннеля с повторным использованием ключа основного слота (B17).
pub fn prepare_create_reuse_account(
    data: &ModuleData,
    tunnels: &[TunnelRef],
    used_ipv4: &[String],
    req: &ApplyRequest,
) -> Result<WarpCreatePlan, FreeVpnError> {
    valid_endpoint(&req.endpoint)?;
    if req.action != "create" {
        return Err(FreeVpnError::InvalidInput(
            "ожидается action=\"create\"".to_owned(),
        ));
    }
    let primary = data.account.clone().ok_or_else(|| {
        FreeVpnError::NoAccount("учётная запись WARP не зарегистрирована".to_owned())
    })?;
    let protocol = Protocol::parse(&req.protocol)?;
    if req.mode == TargetMode::Native && protocol == Protocol::Wg {
        return Err(FreeVpnError::IncompatibleProtocol(
            "тип Native WG требует протокол AmneziaWG".to_owned(),
        ));
    }
    let awg = resolve_awg_for_conf(&data.config.awg, req.awg.as_ref(), protocol)?;
    check_key_free(
        tunnels,
        &data.tunnel_accounts,
        &primary.public_key,
        "ключ текущего аккаунта",
        "для ещё одного туннеля нужна отдельная регистрация или другой импорт",
    )?;
    let clean = validate_account_for_conf(&primary)?;
    let address_v4 = resolve_create_address_v4(&req.address_v4, &clean.address_v4, used_ipv4)?;
    let name = resolve_create_name(&req.name, &req.colo, tunnels);
    Ok(WarpCreatePlan {
        mode: req.mode,
        name,
        address_v4,
        protocol,
        awg,
        endpoint: req.endpoint.trim().to_owned(),
        tunnel_account: clean,
        account_reused: true,
        warnings: Vec::new(),
        temp_created: false,
    })
}

/// Подготовленная операция смены эндпоинта/маскировки WARP-туннеля (B41).
#[derive(Debug, Clone)]
pub struct PreparedWarpSwap {
    pub target_mode: TargetMode,
    pub target_id: String,
    pub target_endpoint: String,
    pub current_name: String,
    pub new_name: Option<String>,
    pub swap_opts: SwapOptions,
}

impl PreparedWarpSwap {
    /// `rename` — дать туннелю имя по новой площадке: только что созданному, чей первый сервер не
    /// ответил. У остальных смена сервера имени не трогает.
    pub fn prepare(
        data: &ModuleData,
        tun: &TunnelRef,
        tunnels: &[TunnelRef],
        req: &ApplyRequest,
        rename: bool,
    ) -> Result<Self, FreeVpnError> {
        valid_endpoint(&req.endpoint)?;
        if req.action != "swap" {
            return Err(FreeVpnError::InvalidInput(
                "ожидается action=\"swap\"".to_owned(),
            ));
        }
        let target_id = req.target_id.trim();
        if target_id.is_empty() {
            return Err(FreeVpnError::InvalidInput(
                "не указан targetId туннеля".to_owned(),
            ));
        }
        let protocol = if req.protocol.trim().is_empty() {
            None
        } else {
            let p = Protocol::parse(&req.protocol)?;
            if req.mode == TargetMode::Native && p == Protocol::Wg {
                return Err(FreeVpnError::IncompatibleProtocol(
                    "тип Native WG требует протокол AmneziaWG".to_owned(),
                ));
            }
            Some(p)
        };
        let awg = match (protocol, req.awg.as_ref()) {
            (Some(Protocol::Wg), _) => None,
            (Some(Protocol::Awg), override_awg) => Some(resolve_awg_for_conf(
                &data.config.awg,
                override_awg,
                Protocol::Awg,
            )?),
            (None, Some(custom)) => Some(resolve_awg_for_conf(custom, None, Protocol::Awg)?),
            (None, None) => None,
        };

        check_owned_warp_target_exact(tun, req.mode, target_id, &data.owned)?;

        let new_name = if rename {
            // Номер прежнего имени относился к прежней площадке. Площадка та же — имени здесь нет
            // (`None`), поэтому сам туннель новое имя не занимает.
            derive_warp_tunnel_name(&tun.name, &req.colo)
                .map(|n| free_tunnel_name(without_number(&n).to_owned(), tunnels))
        } else {
            None
        };
        Ok(Self {
            target_mode: req.mode,
            target_id: target_id.to_owned(),
            target_endpoint: req.endpoint.trim().to_owned(),
            current_name: tun.name.clone(),
            new_name,
            swap_opts: SwapOptions { protocol, awg },
        })
    }

    pub fn finish(&self, final_name: String, before: BeforeWrite) -> ApplyResult {
        ApplyResult {
            tunnel_id: self.target_id.clone(),
            name: final_name,
            endpoint: self.target_endpoint.clone(),
            account_reused: false,
            warnings: Vec::new(),
            before,
        }
    }
}
