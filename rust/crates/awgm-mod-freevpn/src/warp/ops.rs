//! Чистые доменные мутации аккаунта/настроек, планирование создания/смены эндпоинта
//! туннелей WARP и восстановление `pending_ops`.

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;

use serde::Serialize;

use crate::data::{ModuleData, PendingOpKind, PendingTunnelOp};
use crate::error::FreeVpnError;
use crate::warp_import::parse_account_import;

use super::conf::{
    ConfOptions, build_conf_with_options, derive_warp_tunnel_name, normalize_config,
    validate_awg_params,
};
use super::validate::{
    bare_ip_host, canonical_base64, normalize_tunnel_ipv4, public_key_of, valid_endpoint,
};
use super::{
    AwgParams, ConfigPatch, DEFAULT_MTU, DEFAULT_TUNNEL_IPV4, FreeVpnConfig, LicenseWarning,
    ObfuscationSource, Protocol, PublicWarpAccount, TargetMode, TargetsSnapshot, TunnelAccount,
    TunnelKeyRef, TunnelRef, WARP_PEER_PUBLIC_KEY, WarpAccount,
};

/// Параметры обновления туннеля через `PUT /tunnels/{id}`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SwapOptions {
    pub protocol: Option<Protocol>,
    pub awg: Option<AwgParams>,
    pub peer_public_key: Option<String>,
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
}

/// Только для чтения: снимок туннелей ядра, полученный по `GET /tunnels`.
pub trait TunnelDirectory {
    fn list_tunnels(&self) -> Result<Vec<TunnelRef>, FreeVpnError>;
    fn list_keys(&self) -> Result<Vec<TunnelKeyRef>, FreeVpnError>;
    fn get_tunnel(&self, mode: TargetMode, id: &str) -> Result<TunnelRef, FreeVpnError>;
    fn used_ipv4(&self) -> Result<Vec<String>, FreeVpnError>;
    fn obfuscation_sources(&self) -> Result<Vec<ObfuscationSource>, FreeVpnError>;
}

/// Все известные модулю туннели, использующие открытый ключ `pub_key`.
pub fn key_owners_in_list(
    keys: &[TunnelKeyRef],
    tunnel_accounts: &[TunnelAccount],
    pub_key: &str,
) -> Vec<TunnelKeyRef> {
    let pub_key = pub_key.trim();
    if pub_key.is_empty() {
        return Vec::new();
    }
    let mut owners = Vec::new();
    let mut seen = BTreeSet::new();
    let mut by_key = BTreeMap::new();
    for t in keys {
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
    if !ref_tun.is_warp {
        return Err(FreeVpnError::NotOwned(
            "выбранный туннель не относится к WARP".to_owned(),
        ));
    }
    Ok(())
}

pub fn list_targets(tunnels: &dyn TunnelDirectory) -> Result<TargetsSnapshot, FreeVpnError> {
    let mut targets = tunnels.list_tunnels()?;
    targets.sort_by(|a, b| a.mode.cmp(&b.mode).then_with(|| a.name.cmp(&b.name)));
    let mut obfuscation_sources = tunnels.obfuscation_sources()?;
    obfuscation_sources.sort_by(|a, b| {
        b.running
            .cmp(&a.running)
            .then_with(|| a.is_warp.cmp(&b.is_warp))
            .then_with(|| a.name.cmp(&b.name))
    });
    let mut used_set = BTreeSet::new();
    for ip in tunnels.used_ipv4()? {
        if let Some(host) = bare_ip_host(&ip) {
            used_set.insert(host);
        }
    }
    Ok(TargetsSnapshot {
        targets,
        obfuscation_sources,
        used_ipv4: used_set.into_iter().collect(),
    })
}

/// Итог чистой мутации основного аккаунта вместе с выводимой из эксплуатации регистрацией.
pub struct AccountChangeOutcome {
    pub account: PublicWarpAccount,
    pub retired_account: Option<WarpAccount>,
}

impl fmt::Debug for AccountChangeOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("AccountChangeOutcome")
            .field("account", &self.account)
            .field("has_retired", &self.retired_account.is_some())
            .finish()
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

pub(crate) fn resolve_awg_for_conf(
    base: &AwgParams,
    override_awg: Option<&AwgParams>,
    protocol: Protocol,
) -> Result<AwgParams, FreeVpnError> {
    if protocol == Protocol::Wg {
        return Ok(AwgParams::default());
    }
    let chosen = override_awg.cloned().unwrap_or_else(|| base.clone());
    validate_awg_params(chosen)
}

/// Импорт аккаунта WARP в `ModuleData` с проверкой занятости ключа.
pub fn import_account(
    data: &mut ModuleData,
    tunnels: &dyn TunnelDirectory,
    raw: &str,
    now_unix: i64,
) -> Result<AccountChangeOutcome, FreeVpnError> {
    let mut acct = parse_account_import(raw, now_unix)?;
    let keys = tunnels.list_keys()?;
    let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &acct.public_key);
    if let Some(owner) = owners.first() {
        return Err(FreeVpnError::KeyInUse(format!(
            "ключ из импортируемых данных уже используется туннелем {:?}",
            owner.name
        )));
    }

    let old = data.account.clone();
    let old_in_use = old.as_ref().is_some_and(|o| {
        !key_owners_in_list(&keys, &data.tunnel_accounts, &o.public_key).is_empty()
    });
    if let Some(prev) = &old
        && same_account_content(prev, &acct)
    {
        acct.created_at_unix = prev.created_at_unix;
    }

    let public = acct.to_public();
    data.account = Some(acct);

    let retired_account = old.filter(|prev| {
        !old_in_use
            && prev.can_retire_remotely()
            && prev.id != public.id
            && prev.public_key.trim() != public.public_key.trim()
    });
    Ok(AccountChangeOutcome {
        account: public,
        retired_account,
    })
}

/// Настройка пользовательского IPv4 адреса туннеля (B13–B14).
pub fn set_address(
    data: &mut ModuleData,
    tunnels: &dyn TunnelDirectory,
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
        let cand_host = bare_ip_host(&candidate).unwrap_or_default();
        let used = tunnels.used_ipv4()?;
        if used
            .iter()
            .filter_map(|u| bare_ip_host(u))
            .any(|h| h == cand_host)
        {
            return Err(FreeVpnError::AddressInUse(format!(
                "IPv4-адрес {cand_host} уже занят другим туннелем"
            )));
        }
        candidate
    };
    acct.address_v4 = norm;
    let public = acct.to_public();
    data.account = Some(acct);
    Ok(public)
}

/// Локальное удаление аккаунта WARP с проверкой занятости ключа (B15, B18–B19, п. 7).
pub fn delete_account(
    data: &mut ModuleData,
    tunnels: &dyn TunnelDirectory,
) -> Result<Option<WarpAccount>, FreeVpnError> {
    let old = data.account.clone();
    if let Some(existing) = &old {
        let keys = tunnels.list_keys()?;
        let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &existing.public_key);
        if let Some(owner) = owners.first() {
            return Err(FreeVpnError::KeyInUse(format!(
                "ключ аккаунта используется туннелем {:?}",
                owner.name
            )));
        }
    }
    data.account = None;
    Ok(old.filter(WarpAccount::can_retire_remotely))
}

/// Частичное обновление настроек `POST /config` (п. 4, п. 6): не затирает неуказанные поля.
pub fn apply_config_patch(
    data: &mut ModuleData,
    patch: ConfigPatch,
) -> Result<FreeVpnConfig, FreeVpnError> {
    let mut cfg = data.config.clone();
    if let Some(auto_rename) = patch.auto_rename {
        cfg.auto_rename = auto_rename;
    }
    if let Some(route_opt) = patch.warp_api_route {
        cfg.warp_api_route = route_opt;
    }
    if let Some(awg_patch) = patch.awg {
        let mut awg = cfg.awg;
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
    pub(crate) conf: String,
    pub(crate) endpoint: String,
    pub(crate) tunnel_account: WarpAccount,
    pub(crate) account_reused: bool,
    pub(crate) warnings: Vec<LicenseWarning>,
    pub(crate) stale_tunnel_ids: BTreeSet<String>,
    pub(crate) retired_accounts: Vec<WarpAccount>,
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
    pub fn conf(&self) -> &str {
        &self.conf
    }
    pub fn endpoint(&self) -> &str {
        &self.endpoint
    }
    pub fn peer_public_key(&self) -> &str {
        &self.tunnel_account.peer_public_key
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
        };
        ExecutedWarpCreate {
            mode: self.mode,
            tunnel_id: created.id,
            tunnel_account: self.tunnel_account,
            stale_tunnel_ids: self.stale_tunnel_ids,
            retired_accounts: self.retired_accounts,
            result,
        }
    }
}

/// Результат успешного `POST /tunnels` для чистой фиксации в `ModuleData`.
pub struct ExecutedWarpCreate {
    mode: TargetMode,
    tunnel_id: String,
    tunnel_account: WarpAccount,
    stale_tunnel_ids: BTreeSet<String>,
    retired_accounts: Vec<WarpAccount>,
    result: ApplyResult,
}

impl ExecutedWarpCreate {
    pub fn retired_accounts(&self) -> &[WarpAccount] {
        &self.retired_accounts
    }

    pub fn tunnel_id(&self) -> &str {
        &self.tunnel_id
    }

    pub fn commit_to_data(&self, data: &mut ModuleData) -> ApplyResult {
        if !self.stale_tunnel_ids.is_empty() {
            data.owned.retain(|id| !self.stale_tunnel_ids.contains(id));
            data.tunnel_accounts
                .retain(|ta| !self.stale_tunnel_ids.contains(&ta.tunnel_id));
        }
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

pub(crate) fn collect_stale_tunnels(
    data: &ModuleData,
    tunnels: &dyn TunnelDirectory,
    primary: &WarpAccount,
) -> Result<(BTreeSet<String>, Vec<WarpAccount>), FreeVpnError> {
    let list = tunnels.list_tunnels()?;
    let alive: BTreeSet<String> = list.into_iter().map(|t| t.id).collect();
    let mut stale_tunnel_ids = BTreeSet::new();
    let mut retired_accounts = Vec::new();
    for id in &data.owned {
        if !alive.contains(id) && !data.has_pending_op_by_id(id) {
            stale_tunnel_ids.insert(id.clone());
        }
    }
    for ta in &data.tunnel_accounts {
        if !alive.contains(&ta.tunnel_id) && !data.has_pending_op_by_id(&ta.tunnel_id) {
            stale_tunnel_ids.insert(ta.tunnel_id.clone());
            let same_as_primary = (!ta.account.public_key.trim().is_empty()
                && ta.account.public_key.trim() == primary.public_key.trim())
                || (!ta.account.id.trim().is_empty()
                    && ta.account.id.trim() == primary.id.trim());
            if ta.account.can_retire_remotely() && !same_as_primary {
                retired_accounts.push(ta.account.clone());
            }
        }
    }
    Ok((stale_tunnel_ids, retired_accounts))
}

/// Подготавливает офлайн-создание туннеля с повторным использованием ключа основного слота (B17).
pub fn prepare_create_reuse_account(
    data: &ModuleData,
    tunnels: &dyn TunnelDirectory,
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
    let keys = tunnels.list_keys()?;
    let owners = key_owners_in_list(&keys, &data.tunnel_accounts, &primary.public_key);
    if let Some(owner) = owners.first() {
        return Err(FreeVpnError::KeyInUse(format!(
            "ключ текущего аккаунта уже используется туннелем {:?}",
            owner.name
        )));
    }
    let (stale_tunnel_ids, retired_accounts) = collect_stale_tunnels(data, tunnels, &primary)?;
    let clean = validate_account_for_conf(&primary)?;
    let addr_v4 = if req.address_v4.trim().is_empty() {
        clean.address_v4.clone()
    } else {
        normalize_tunnel_ipv4(&req.address_v4)?
    };
    let mut name = if req.name.trim().is_empty() {
        "WARP".to_owned()
    } else {
        req.name.trim().to_owned()
    };
    if data.config.auto_rename
        && !req.colo.trim().is_empty()
        && let Some(derived) = derive_warp_tunnel_name(&name, &req.colo)
    {
        name = derived;
    }
    let mut conf_acct = clean.clone();
    conf_acct.address_v4 = addr_v4;
    let conf = build_conf_with_options(
        &conf_acct,
        &awg,
        protocol,
        req.endpoint.trim(),
        ConfOptions {
            mtu: DEFAULT_MTU,
            include_awg3: true,
            include_awg31: true,
            range_keepalive: req.mode == TargetMode::Kernel,
        },
    );
    Ok(WarpCreatePlan {
        mode: req.mode,
        name,
        conf,
        endpoint: req.endpoint.trim().to_owned(),
        tunnel_account: clean,
        account_reused: true,
        warnings: Vec::new(),
        stale_tunnel_ids,
        retired_accounts,
        temp_created: false,
    })
}

/// Подготовленная операция смены эндпоинта/маскировки WARP-туннеля (B41–B42).
#[derive(Debug, Clone)]
pub struct PreparedWarpSwap {
    pub pending: PendingTunnelOp,
    pub current_name: String,
    pub new_name: Option<String>,
    pub swap_opts: SwapOptions,
}

impl PreparedWarpSwap {
    pub fn prepare(
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
        req: &ApplyRequest,
        now_unix: i64,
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
        if data.has_pending_op(req.mode, target_id) {
            return Err(FreeVpnError::Conflict(format!(
                "для туннеля {target_id:?} уже выполняется операция обновления"
            )));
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
            (Some(Protocol::Awg), override_awg) => {
                Some(resolve_awg_for_conf(&data.config.awg, override_awg, Protocol::Awg)?)
            }
            (None, Some(custom)) => Some(validate_awg_params(custom.clone())?),
            (None, None) => None,
        };

        let tun = tunnels.get_tunnel(req.mode, target_id)?;
        check_owned_warp_target_exact(&tun, req.mode, target_id, &data.owned)?;

        let new_name = if data.config.auto_rename && !req.colo.trim().is_empty() {
            derive_warp_tunnel_name(&tun.name, &req.colo)
        } else {
            None
        };
        let pending = PendingTunnelOp {
            kind: PendingOpKind::WarpSwap,
            target_mode: req.mode,
            target_id: target_id.to_owned(),
            old_endpoint: tun.endpoint,
            target_endpoint: req.endpoint.trim().to_owned(),
            target_peer_public_key: String::new(),
            target_name: new_name.clone().unwrap_or_else(|| tun.name.clone()),
            started_at_unix: now_unix,
            tunnel_applied: false,
        };
        Ok(Self {
            pending,
            current_name: tun.name,
            new_name,
            swap_opts: SwapOptions {
                protocol,
                awg,
                peer_public_key: None,
            },
        })
    }

    pub fn record_pending(&self, data: &mut ModuleData) -> Result<(), FreeVpnError> {
        data.try_insert_pending_op(self.pending.clone())
    }

    pub fn abort_pending(&self, data: &mut ModuleData) {
        data.clear_matching_pending_op(&self.pending);
    }

    pub fn verify_fresh(
        &self,
        data: &ModuleData,
        tunnels: &dyn TunnelDirectory,
    ) -> Result<(), FreeVpnError> {
        let tun = tunnels.get_tunnel(self.pending.target_mode, &self.pending.target_id)?;
        check_owned_warp_target_exact(
            &tun,
            self.pending.target_mode,
            &self.pending.target_id,
            &data.owned,
        )?;
        if tun.endpoint != self.pending.old_endpoint {
            return Err(FreeVpnError::Conflict(
                "endpoint туннеля изменился во время подготовки операции".to_owned(),
            ));
        }
        Ok(())
    }

    pub fn finish(&self, final_name: String) -> ApplyResult {
        ApplyResult {
            tunnel_id: self.pending.target_id.clone(),
            name: final_name,
            endpoint: self.pending.target_endpoint.clone(),
            account_reused: false,
            warnings: Vec::new(),
        }
    }
}

/// Исход сверки одной `PendingTunnelOp` с реальным состоянием туннеля в ядре.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PendingOpOutcome {
    Committed,
    NotApplied,
    Removed,
    ChangedExternally { observed_endpoint: String },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PendingRecoveryPlan {
    pub ops_to_clear: Vec<PendingTunnelOp>,
}

impl PendingRecoveryPlan {
    pub fn apply_to_data(&self, data: &mut ModuleData) {
        for op in &self.ops_to_clear {
            data.clear_matching_pending_op(op);
        }
    }
}

pub fn inspect_pending_op(op: &PendingTunnelOp, tunnels: &dyn TunnelDirectory) -> PendingOpOutcome {
    let Ok(tun) = tunnels.get_tunnel(op.target_mode, &op.target_id) else {
        return PendingOpOutcome::Removed;
    };
    if tun.endpoint == op.target_endpoint {
        PendingOpOutcome::Committed
    } else if tun.endpoint == op.old_endpoint {
        PendingOpOutcome::NotApplied
    } else {
        PendingOpOutcome::ChangedExternally {
            observed_endpoint: tun.endpoint,
        }
    }
}

/// Восстанавливает незавершённые `swap`-операции только перечитыванием ядра (без повтора `PUT`).
pub fn recover_pending_ops(data: &ModuleData, tunnels: &dyn TunnelDirectory) -> PendingRecoveryPlan {
    let mut ops_to_clear = Vec::new();
    for op in &data.pending_ops {
        let _outcome = inspect_pending_op(op, tunnels);
        ops_to_clear.push(op.clone());
    }
    PendingRecoveryPlan { ops_to_clear }
}
