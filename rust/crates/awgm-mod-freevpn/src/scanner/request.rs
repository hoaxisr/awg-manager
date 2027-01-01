//! Запрос прогона: проверка, маршрут, учётная запись и параметры движка.

use std::net::Ipv4Addr;

use super::*;

/// Узел, до которого меряется задержка — и находок, и нынешнего сервера туннеля (B88).
pub(crate) const PING_IP: Ipv4Addr = Ipv4Addr::new(1, 1, 1, 1);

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
        ping_ip: PING_IP.to_string(),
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
