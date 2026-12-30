//! План создания туннеля WARP и смена его сервера.

use super::*;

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
    /// Регистрация, сделанная ради этого туннеля: не создан он — снимается и она.
    pub(crate) fn temp_account(&self) -> Option<&WarpAccount> {
        self.temp_created.then_some(&self.tunnel_account)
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
        data.set_tunnel_account(self.mode, &self.tunnel_id, self.tunnel_account.clone());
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

    /// Сменится только сервер: маскировка и имя прежние. Чей туннель, проверил вызывающий.
    pub(crate) fn same_mask(tun: &TunnelRef, endpoint: &str) -> Self {
        Self {
            target_mode: tun.mode,
            target_id: tun.id.clone(),
            target_endpoint: endpoint.to_owned(),
            current_name: tun.name.clone(),
            new_name: None,
            swap_opts: SwapOptions::default(),
        }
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
