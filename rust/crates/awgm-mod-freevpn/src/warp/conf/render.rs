//! Сборка `.conf` и имя туннеля.

use super::*;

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
    mode: Option<TargetMode>,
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
        .find(|ta| mode.is_none_or(|m| ta.tunnel_mode == m) && ta.tunnel_id == id)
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
