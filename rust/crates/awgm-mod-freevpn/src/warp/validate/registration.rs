//! Разбор ответов регистрации и ротации ключа Cloudflare.

use super::*;

#[derive(Deserialize)]
struct RegPeer {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    public_key: String,
}

#[derive(Deserialize, Default)]
struct RegAddrs {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    v4: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    v6: String,
}

#[derive(Deserialize, Default)]
struct RegIface {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    addresses: RegAddrs,
}

#[derive(Deserialize, Default)]
struct RegConfig {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    client_id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    peers: Vec<RegPeer>,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    interface: RegIface,
}

#[derive(Deserialize, Default)]
struct RegResp {
    #[serde(default, deserialize_with = "deserialize_null_default")]
    id: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    token: String,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    warp_enabled: bool,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    account: AccountMeta,
    #[serde(default, deserialize_with = "deserialize_null_default")]
    config: RegConfig,
}

fn finalize_registration_response(
    r: RegResp,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
) -> Result<WarpAccount, FreeVpnError> {
    if r.id.is_empty() || r.token.is_empty() {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: в ответе нет id/token".to_owned(),
        ));
    }
    if !is_valid_registration_id(&r.id) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный id регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.token) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный token регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.account.account_type) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный тип аккаунта".to_owned(),
        ));
    }

    let peer_public_key = match r.config.peers.first().map(|p| p.public_key.as_str()) {
        Some(raw) if !raw.is_empty() => canonical_base64(raw, 32).ok_or_else(|| {
            FreeVpnError::Upstream("Cloudflare API: некорректный ключ пира".to_owned())
        })?,
        _ => WARP_PEER_PUBLIC_KEY.to_owned(),
    };

    let client_id = if r.config.client_id.is_empty() {
        String::new()
    } else {
        canonical_base64(&r.config.client_id, 3).ok_or_else(|| {
            FreeVpnError::Upstream("Cloudflare API: некорректный client_id".to_owned())
        })?
    };

    let address_v4 = if r.config.interface.addresses.v4.is_empty() {
        DEFAULT_TUNNEL_IPV4.to_owned()
    } else {
        let addr = r
            .config
            .interface
            .addresses
            .v4
            .parse::<Ipv4Addr>()
            .map_err(|_| {
                FreeVpnError::Upstream("Cloudflare API: некорректный IPv4-адрес".to_owned())
            })?;
        if addr.is_unspecified()
            || addr.is_loopback()
            || addr.is_link_local()
            || addr.is_multicast()
            || addr.is_broadcast()
        {
            return Err(FreeVpnError::Upstream(
                "Cloudflare API: недопустимый IPv4-адрес".to_owned(),
            ));
        }
        addr.to_string()
    };

    let address_v6 = normalize_imported_ipv6(&r.config.interface.addresses.v6).map_err(|_| {
        FreeVpnError::Upstream("Cloudflare API: некорректный IPv6-адрес".to_owned())
    })?;

    let is_plus = r.account.is_warp_plus();
    let license = if is_plus {
        let trimmed = r.account.license.trim();
        if has_control_bytes(trimmed) {
            return Err(FreeVpnError::Upstream(
                "Cloudflare API: некорректный ключ лицензии".to_owned(),
            ));
        }
        trimmed.to_owned()
    } else {
        String::new()
    };

    Ok(WarpAccount {
        id: r.id,
        token: r.token,
        private_key: priv_b64.to_owned(),
        public_key: pub_b64.to_owned(),
        peer_public_key,
        address_v4,
        address_v6,
        client_id,
        account_type: r.account.account_type,
        warp_plus: is_plus,
        license_unverified: false,
        has_token: true,
        imported: false,
        license,
        created_at_unix: now_unix,
        token_origin: TokenOrigin::Official,
    })
}

pub(crate) fn registration_status(body: &[u8]) -> Result<(String, String, bool), FreeVpnError> {
    let r: RegResp = serde_json::from_slice(body).map_err(|e| {
        FreeVpnError::Upstream(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    if r.id.is_empty() || r.token.is_empty() {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: в ответе нет id/token".to_owned(),
        ));
    }
    if !is_valid_registration_id(&r.id) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный id регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.token) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный token регистрации".to_owned(),
        ));
    }
    Ok((r.id, r.token, r.warp_enabled))
}

/// Предварительная запись аккаунта сразу после ответа `POST /reg` (для записи на диск до `PATCH`).
pub(crate) fn preliminary_registration_account(
    id: String,
    token: String,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
    token_origin: TokenOrigin,
) -> WarpAccount {
    WarpAccount {
        id,
        token,
        private_key: priv_b64.to_owned(),
        public_key: pub_b64.to_owned(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        address_v4: DEFAULT_TUNNEL_IPV4.to_owned(),
        address_v6: String::new(),
        client_id: String::new(),
        account_type: "free".to_owned(),
        warp_plus: false,
        license_unverified: false,
        has_token: true,
        imported: false,
        license: String::new(),
        created_at_unix: now_unix,
        token_origin,
    }
}

pub(crate) fn parse_registration_response_with_patch(
    reg_body: &[u8],
    patch_body: Option<&[u8]>,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
) -> Result<(WarpAccount, bool), FreeVpnError> {
    let mut r: RegResp = serde_json::from_slice(reg_body).map_err(|e| {
        FreeVpnError::Upstream(format!(
            "Cloudflare API: разбор ответа: строка {}, колонка {}",
            e.line(),
            e.column()
        ))
    })?;
    if r.id.is_empty() || r.token.is_empty() {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: в ответе нет id/token".to_owned(),
        ));
    }
    if !is_valid_registration_id(&r.id) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный id регистрации".to_owned(),
        ));
    }
    if has_control_bytes(&r.token) {
        return Err(FreeVpnError::Upstream(
            "Cloudflare API: некорректный token регистрации".to_owned(),
        ));
    }
    let needs_warp_enable = !r.warp_enabled;
    if needs_warp_enable
        && let Some(pb) = patch_body
        && !pb.iter().all(u8::is_ascii_whitespace)
    {
        let mut patched: RegResp = serde_json::from_slice(pb).map_err(|e| {
            FreeVpnError::Upstream(format!(
                "Cloudflare API: разбор ответа PATCH: строка {}, колонка {}",
                e.line(),
                e.column()
            ))
        })?;
        if !patched.config.peers.is_empty() {
            patched.id = r.id;
            patched.token = r.token;
            r = patched;
        }
    }
    let acct = finalize_registration_response(r, priv_b64, pub_b64, now_unix)?;
    Ok((acct, needs_warp_enable))
}

/// Разбирает ответ успешного `PATCH /reg/{id} {"key": ...}`.
/// Пустое тело (например 204 или 200 `""`) принимается, как в 2.x.
pub(crate) fn parse_rotation_account_response(
    body: &[u8],
    existing: &WarpAccount,
    priv_b64: &str,
    pub_b64: &str,
    now_unix: i64,
) -> Result<WarpAccount, FreeVpnError> {
    let r: RegResp = if body.iter().all(u8::is_ascii_whitespace) {
        RegResp::default()
    } else {
        serde_json::from_slice(body).map_err(|e| {
            FreeVpnError::Upstream(format!(
                "Cloudflare API: разбор ответа: строка {}, колонка {}",
                e.line(),
                e.column()
            ))
        })?
    };
    let raw_type_empty = r.account.account_type.trim().is_empty();
    let raw_no_quota = r.account.quota == 0 && r.account.premium_data == 0;
    let peer_public_key = match r.config.peers.first().map(|p| p.public_key.as_str()) {
        Some(raw) if !raw.is_empty() => canonical_base64(raw, 32)
            .unwrap_or_else(|| existing.peer_public_key.clone()),
        _ => existing.peer_public_key.clone(),
    };
    let client_id = if r.config.client_id.is_empty() {
        existing.client_id.clone()
    } else {
        canonical_base64(&r.config.client_id, 3).unwrap_or_else(|| existing.client_id.clone())
    };
    let address_v4 = if r.config.interface.addresses.v4.is_empty() {
        existing.address_v4.clone()
    } else {
        normalize_tunnel_ipv4(&r.config.interface.addresses.v4)
            .unwrap_or_else(|_| existing.address_v4.clone())
    };
    let address_v6 = if r.config.interface.addresses.v6.is_empty() {
        existing.address_v6.clone()
    } else {
        normalize_imported_ipv6(&r.config.interface.addresses.v6)
            .unwrap_or_else(|_| existing.address_v6.clone())
    };
    let (account_type, warp_plus, license_unverified, license) = if raw_type_empty && raw_no_quota {
        (
            existing.account_type.clone(),
            existing.warp_plus,
            existing.license_unverified,
            existing.license.clone(),
        )
    } else {
        let plus = r.account.is_warp_plus();
        let lic = if plus && !r.account.license.trim().is_empty() {
            r.account.license.trim().to_owned()
        } else if plus {
            existing.license.clone()
        } else {
            String::new()
        };
        (r.account.account_type, plus, false, lic)
    };

    Ok(WarpAccount {
        id: existing.id.clone(),
        token: existing.token.clone(),
        private_key: priv_b64.to_owned(),
        public_key: pub_b64.to_owned(),
        peer_public_key,
        address_v4,
        address_v6,
        client_id,
        account_type,
        warp_plus,
        license_unverified,
        has_token: true,
        imported: false,
        license,
        created_at_unix: now_unix,
        token_origin: existing.token_origin.clone(),
    })
}
