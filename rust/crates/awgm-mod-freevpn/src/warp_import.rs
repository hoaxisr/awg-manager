//! Разбор импорта учётной записи Cloudflare WARP из JSON (`warpscout-account.json`,
//! ответ `/reg`), TOML (`wgcf-account.toml`) и WireGuard/AWG `.conf` (B8–B10).

use base64::Engine;
use base64::engine::general_purpose::STANDARD as B64_STD;
use sha2::{Digest, Sha256};

use crate::error::FreeVpnError;
use crate::warp::{
    AccountMeta, DEFAULT_TUNNEL_IPV4, MAX_IMPORT_BYTES, TokenOrigin, WARP_PEER_PUBLIC_KEY,
    WarpAccount, canonical_base64, has_control_bytes, hex_encode, is_valid_registration_id,
    normalize_imported_ipv6, normalize_tunnel_ipv4, public_key_of,
};

#[derive(Default)]
struct ImportedFields {
    id: String,
    token: String,
    private_key: String,
    public_key: String,
    peer_public_key: String,
    address_v4: String,
    address_v6: String,
    client_id: String,
    reserved: Vec<i64>,
    license: String,
    account_type: String,
    warp_plus: bool,
    has_warp_plus: bool,
    quota: i64,
    premium_data: i64,
}

/// Разбирает импорт аккаунта WARP из JSON, TOML (`wgcf-account.toml`) или `.conf`.
pub fn parse_account_import(raw: &str, now_unix: i64) -> Result<WarpAccount, FreeVpnError> {
    if raw.len() > MAX_IMPORT_BYTES {
        return Err(FreeVpnError::InvalidInput(
            "размер данных превышает 64 КБ".to_owned(),
        ));
    }
    let trimmed = raw.strip_prefix('\u{feff}').unwrap_or(raw).trim();
    if trimmed.is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "вставьте данные аккаунта или .conf".to_owned(),
        ));
    }

    let fields = if trimmed.starts_with('{') {
        parse_json_account(trimmed)?
    } else if looks_like_conf(trimmed) {
        parse_conf_account(trimmed)
    } else if looks_like_toml(trimmed) {
        parse_toml_account(trimmed)
    } else {
        return Err(FreeVpnError::InvalidInput(
            "поддерживаются warpscout-account.json, wgcf-account.toml и .conf".to_owned(),
        ));
    };

    build_imported_account(fields, now_unix)
}

fn looks_like_conf(s: &str) -> bool {
    let low = s.to_ascii_lowercase();
    if low.contains("[interface]") || low.contains("[peer]") {
        return true;
    }
    s.lines().any(|line| {
        line.trim()
            .split_once('=')
            .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("privatekey"))
    })
}

fn looks_like_toml(s: &str) -> bool {
    s.lines().any(|line| {
        line.trim()
            .split_once('=')
            .is_some_and(|(k, _)| k.trim().eq_ignore_ascii_case("private_key"))
    })
}

fn parse_json_account(raw: &str) -> Result<ImportedFields, FreeVpnError> {
    let top: serde_json::Map<String, serde_json::Value> = serde_json::from_str(raw)
        .map_err(|e| FreeVpnError::InvalidInput(format!("некорректный JSON: {e}")))?;
    let mut out = ImportedFields::default();
    if let Some(serde_json::Value::Object(nested)) = top.get("data") {
        apply_json_account_map(nested, &mut out);
    }
    apply_json_account_map(&top, &mut out);
    Ok(out)
}

fn apply_json_account_map(
    m: &serde_json::Map<String, serde_json::Value>,
    out: &mut ImportedFields,
) {
    let read_str = |keys: &[&str]| -> Option<String> {
        for k in keys {
            if let Some(serde_json::Value::String(s)) = m.get(*k) {
                let t = s.trim();
                if !t.is_empty() {
                    return Some(t.to_owned());
                }
            }
        }
        None
    };

    if let Some(v) = read_str(&["id", "device_id", "deviceId"]) {
        out.id = v;
    }
    if let Some(v) = read_str(&["token", "access_token", "accessToken"]) {
        out.token = v;
    }
    if let Some(v) = read_str(&["private_key", "privateKey", "secret_key", "secretKey"]) {
        out.private_key = v;
    }
    if let Some(v) = read_str(&["public_key", "publicKey"]) {
        out.public_key = v;
    }
    if let Some(v) = read_str(&["peer_public_key", "peerPublicKey"]) {
        out.peer_public_key = v;
    }
    if let Some(v) = read_str(&["address_v4", "addressV4"]) {
        out.address_v4 = v;
    }
    if let Some(v) = read_str(&["address_v6", "addressV6"]) {
        out.address_v6 = v;
    }
    if let Some(v) = read_str(&["client_id", "clientId"]) {
        out.client_id = v;
    }
    if let Some(v) = read_str(&["license", "license_key", "licenseKey"]) {
        out.license = v;
    }
    if let Some(v) = read_str(&["account_type", "accountType"]) {
        out.account_type = v;
    }
    for k in ["warp_plus", "warpPlus"] {
        if let Some(serde_json::Value::Bool(b)) = m.get(k) {
            out.warp_plus = *b;
            out.has_warp_plus = true;
            break;
        }
    }
    if let Some(serde_json::Value::Array(arr)) = m.get("reserved") {
        let parsed: Option<Vec<i64>> = arr.iter().map(serde_json::Value::as_i64).collect();
        if let Some(nums) = parsed
            && !nums.is_empty()
        {
            out.reserved = nums;
        }
    }
    if let Some(acc_val) = m.get("account")
        && let Ok(meta) = serde_json::from_value::<AccountMeta>(acc_val.clone())
    {
        if !meta.account_type.is_empty() {
            out.account_type = meta.account_type;
        }
        if !meta.license.is_empty() {
            out.license = meta.license;
        }
        if meta.quota > 0 {
            out.quota = meta.quota;
        }
        if meta.premium_data > 0 {
            out.premium_data = meta.premium_data;
        }
        if !out.has_warp_plus {
            out.warp_plus = meta.warp_plus;
            out.has_warp_plus = true;
        }
    }
    if let Some(serde_json::Value::Object(cfg)) = m.get("config") {
        if let Some(serde_json::Value::String(cid)) = cfg.get("client_id")
            && !cid.is_empty()
            && out.client_id.is_empty()
        {
            out.client_id = cid.clone();
        }
        if let Some(serde_json::Value::Array(peers)) = cfg.get("peers")
            && let Some(serde_json::Value::Object(first)) = peers.first()
            && let Some(serde_json::Value::String(pk)) = first.get("public_key")
            && !pk.is_empty()
            && out.peer_public_key.is_empty()
        {
            out.peer_public_key = pk.clone();
        }
        if let Some(serde_json::Value::Object(iface)) = cfg.get("interface")
            && let Some(serde_json::Value::Object(addrs)) = iface.get("addresses")
        {
            if let Some(serde_json::Value::String(v4)) = addrs.get("v4")
                && !v4.is_empty()
                && out.address_v4.is_empty()
            {
                out.address_v4 = v4.clone();
            }
            if let Some(serde_json::Value::String(v6)) = addrs.get("v6")
                && !v6.is_empty()
                && out.address_v6.is_empty()
            {
                out.address_v6 = v6.clone();
            }
        }
    }
}

fn parse_conf_account(raw: &str) -> ImportedFields {
    let mut out = ImportedFields::default();
    let mut section = String::new();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        if line.starts_with('#') || line.starts_with(';') {
            let body = line.trim_start_matches(['#', ';']).trim();
            if let Some((k, v)) = body.split_once('=') {
                match k.trim().to_ascii_lowercase().as_str() {
                    "reserved" if out.reserved.is_empty() => {
                        out.reserved = parse_reserved_list(v);
                    }
                    "clientid" | "client_id" if out.client_id.is_empty() => {
                        out.client_id = trim_conf_value(v);
                    }
                    _ => {}
                }
            }
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = trim_conf_value(v);
        match section.as_str() {
            "" | "interface" => match key.as_str() {
                "privatekey" => out.private_key = val,
                "address" => {
                    for part in val.split(',') {
                        let part = part.trim();
                        if part.is_empty() {
                            continue;
                        }
                        if part.contains(':') {
                            if out.address_v6.is_empty() {
                                out.address_v6 = part.to_owned();
                            }
                        } else if out.address_v4.is_empty() {
                            out.address_v4 = part.to_owned();
                        }
                    }
                }
                "reserved" => {
                    let nums = parse_reserved_list(&val);
                    if !nums.is_empty() {
                        out.reserved = nums;
                    }
                }
                "clientid" | "client_id" => out.client_id = val,
                _ => {}
            },
            "peer" => match key.as_str() {
                "publickey" => out.peer_public_key = val,
                "reserved" if out.reserved.is_empty() => {
                    let nums = parse_reserved_list(&val);
                    if !nums.is_empty() {
                        out.reserved = nums;
                    }
                }
                _ => {}
            },
            _ => {}
        }
    }
    out
}

fn parse_toml_account(raw: &str) -> ImportedFields {
    let mut out = ImportedFields::default();
    for line in raw.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') || line.starts_with('[') {
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = unquote_toml_value(v);
        match key.as_str() {
            "private_key" => out.private_key = val,
            "public_key" => out.public_key = val,
            "device_id" | "id" => out.id = val,
            "access_token" | "token" => out.token = val,
            "license_key" | "license" => out.license = val,
            "peer_public_key" => out.peer_public_key = val,
            "address_v4" => out.address_v4 = val,
            "address_v6" => out.address_v6 = val,
            "client_id" => out.client_id = val,
            "account_type" => out.account_type = val,
            _ => {}
        }
    }
    out
}

fn trim_conf_value(v: &str) -> String {
    let v = match v.find(['#', ';']) {
        Some(idx) => &v[..idx],
        None => v,
    };
    v.trim().to_owned()
}

fn unquote_toml_value(v: &str) -> String {
    let v = v.trim();
    if let Some(inner) = v
        .strip_prefix('\'')
        .and_then(|s| s.strip_suffix('\''))
        .or_else(|| v.strip_prefix('"').and_then(|s| s.strip_suffix('"')))
    {
        return inner.trim().to_owned();
    }
    let v = match v.find('#') {
        Some(idx) => &v[..idx],
        None => v,
    };
    v.trim().to_owned()
}

fn parse_reserved_list(raw: &str) -> Vec<i64> {
    let s = raw.trim();
    let s = s.strip_prefix('[').unwrap_or(s);
    let s = s.strip_suffix(']').unwrap_or(s).trim();
    if s.is_empty() {
        return Vec::new();
    }
    let mut out = Vec::new();
    for part in s.split(',') {
        let p = part.trim();
        if p.is_empty() {
            continue;
        }
        let Ok(n) = p.parse::<i64>() else {
            return Vec::new();
        };
        out.push(n);
    }
    out
}

fn build_imported_account(f: ImportedFields, now_unix: i64) -> Result<WarpAccount, FreeVpnError> {
    if f.private_key.trim().is_empty() {
        return Err(FreeVpnError::InvalidInput(
            "отсутствует PrivateKey".to_owned(),
        ));
    }
    let public_key = public_key_of(&f.private_key)?;
    let private_key = canonical_base64(&f.private_key, 32)
        .ok_or_else(|| FreeVpnError::InvalidInput("некорректный приватный ключ".to_owned()))?;
    if !f.public_key.trim().is_empty() {
        let supplied_pub = canonical_base64(&f.public_key, 32).ok_or_else(|| {
            FreeVpnError::InvalidInput("некорректный публичный ключ аккаунта".to_owned())
        })?;
        if supplied_pub != public_key {
            return Err(FreeVpnError::InvalidInput(
                "несоответствующая пара ключей PrivateKey и PublicKey".to_owned(),
            ));
        }
    }

    let peer_public_key = if f.peer_public_key.trim().is_empty() {
        WARP_PEER_PUBLIC_KEY.to_owned()
    } else {
        canonical_base64(&f.peer_public_key, 32).ok_or_else(|| {
            FreeVpnError::InvalidInput("некорректный PublicKey пира WARP".to_owned())
        })?
    };

    let address_v4 = if f.address_v4.trim().is_empty() {
        DEFAULT_TUNNEL_IPV4.to_owned()
    } else {
        normalize_tunnel_ipv4(&f.address_v4)?
    };

    let client_id = if f.client_id.trim().is_empty() && !f.reserved.is_empty() {
        if f.reserved.len() != 3 {
            return Err(FreeVpnError::InvalidInput(
                "reserved должен содержать 3 байта".to_owned(),
            ));
        }
        let mut raw_res = [0u8; 3];
        for (i, &n) in f.reserved.iter().enumerate() {
            if !(0..=255).contains(&n) {
                return Err(FreeVpnError::InvalidInput(
                    "байт reserved вне диапазона 0..255".to_owned(),
                ));
            }
            raw_res[i] = n as u8;
        }
        B64_STD.encode(raw_res)
    } else if !f.client_id.trim().is_empty() {
        canonical_base64(&f.client_id, 3)
            .ok_or_else(|| FreeVpnError::InvalidInput("некорректный client_id".to_owned()))?
    } else {
        String::new()
    };

    let address_v6 = normalize_imported_ipv6(&f.address_v6)?;

    let raw_id = f.id.trim();
    if !raw_id.is_empty() && !is_valid_registration_id(raw_id) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный id устройства".to_owned(),
        ));
    }
    let raw_token = f.token.trim();
    if has_control_bytes(raw_token) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный токен аккаунта".to_owned(),
        ));
    }
    let has_token = !raw_id.is_empty() && !raw_token.is_empty();
    let token = if has_token {
        raw_token.to_owned()
    } else {
        String::new()
    };

    let id = if !raw_id.is_empty() {
        raw_id.to_owned()
    } else {
        let sum = Sha256::digest(public_key.as_bytes());
        format!("imported-{}", hex_encode(&sum[..4]))
    };

    let license = f.license.trim().to_owned();
    if has_control_bytes(&license) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный ключ лицензии".to_owned(),
        ));
    }
    let raw_account_type = f.account_type.trim();
    if has_control_bytes(raw_account_type) {
        return Err(FreeVpnError::InvalidInput(
            "некорректный тип аккаунта".to_owned(),
        ));
    }

    let meta = AccountMeta {
        account_type: raw_account_type.to_owned(),
        warp_plus: f.warp_plus,
        license: license.clone(),
        quota: f.quota,
        premium_data: f.premium_data,
    };
    let mut warp_plus = meta.is_warp_plus();
    if f.has_warp_plus && meta.account_type.is_empty() && f.quota == 0 && f.premium_data == 0 {
        warp_plus = f.warp_plus;
    }
    let account_type = if !meta.account_type.is_empty() {
        meta.account_type
    } else if has_token {
        "free".to_owned()
    } else {
        "imported".to_owned()
    };

    // Импортированному аккаунту с токеном доступны лицензия и снятие регистрации у Cloudflare (как в 2.x).
    let token_origin = if has_token {
        TokenOrigin::Official
    } else {
        TokenOrigin::Unknown
    };

    Ok(WarpAccount {
        id,
        token,
        private_key,
        public_key,
        peer_public_key,
        address_v4,
        address_v6,
        client_id,
        account_type,
        warp_plus,
        license_unverified: false,
        has_token,
        imported: true,
        license,
        created_at_unix: now_unix,
        token_origin,
        api_route: None,
    })
}
