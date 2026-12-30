//! Разбор импортированных `.conf` ProtonVPN.

use super::*;

/// Убирает внешние кавычки и хвостовой `#`-комментарий значения в `.conf`.
fn trim_conf_value(raw: &str) -> String {
    let mut s = raw.trim();
    if let Some((before, _)) = s.split_once('#') {
        s = before.trim();
    }
    if s.len() >= 2
        && ((s.starts_with('"') && s.ends_with('"'))
            || (s.starts_with('\'') && s.ends_with('\'')))
    {
        s = &s[1..s.len() - 1];
    }
    s.trim().to_owned()
}

/// Извлекает IPv4-хост из `ip:port`.
fn endpoint_ipv4(ep: &str) -> Option<Ipv4Addr> {
    let (host, _) = ep.trim().rsplit_once(':')?;
    host.parse::<Ipv4Addr>().ok()
}

/// Разбирает `.conf` ProtonVPN: `PrivateKey`, `[Peer]` `# Name`, `PublicKey`, `Endpoint`.
pub fn parse_proton_conf(raw: &str) -> Result<(String, ProtonServer), FreeVpnError> {
    let mut section = String::new();
    let mut priv_raw = String::new();
    let mut srv = ProtonServer {
        name: String::new(),
        country: String::new(),
        city: String::new(),
        load: 0,
        ping_ms: 0,
        endpoint: String::new(),
        public_key: String::new(),
    };

    for line in raw.lines() {
        let line = line.trim();
        if line.starts_with('[') && line.ends_with(']') {
            section = line[1..line.len() - 1].trim().to_ascii_lowercase();
            continue;
        }
        if line.starts_with('#') {
            if section == "peer" && srv.name.is_empty() {
                srv.name = line.trim_start_matches('#').trim().to_owned();
            }
            continue;
        }
        let Some((k, v)) = line.split_once('=') else {
            continue;
        };
        let key = k.trim().to_ascii_lowercase();
        let val = trim_conf_value(v);
        match (section.as_str(), key.as_str()) {
            ("interface", "privatekey") => priv_raw = val,
            ("peer", "publickey") => srv.public_key = val,
            ("peer", "endpoint") => srv.endpoint = val,
            _ => {}
        }
    }

    let priv_key = canonical_base64(&priv_raw, 32)
        .ok_or_else(|| FreeVpnError::InvalidInput("в конфиге нет PrivateKey".to_owned()))?;
    srv.public_key = canonical_base64(&srv.public_key, 32)
        .ok_or_else(|| FreeVpnError::InvalidInput("в конфиге нет PublicKey сервера".to_owned()))?;
    if endpoint_ipv4(&srv.endpoint).is_none() {
        return Err(FreeVpnError::InvalidInput(
            "адрес сервера должен быть IPv4 с портом".to_owned(),
        ));
    }
    valid_endpoint(&srv.endpoint)?;
    if srv.name.is_empty() {
        srv.name = srv.endpoint.clone();
    }
    if let Some(first) = srv
        .name
        .split(['-', '#', ' '])
        .find(|s| !s.is_empty())
        && first.len() == 2
        && first.bytes().all(|b| b.is_ascii_alphabetic())
    {
        srv.country = first.to_ascii_uppercase();
    }
    Ok((priv_key, srv))
}

/// Разбирает набор пользовательских `.conf` для `POST /proton/import`.
pub fn parse_import_confs(
    req: &ProtonImportRequest,
) -> Result<(String, String, Vec<ProtonServer>), FreeVpnError> {
    if req.confs.is_empty() || req.confs.len() > PROTON_MAX_CONFS {
        return Err(FreeVpnError::InvalidInput(format!(
            "нужно от 1 до {PROTON_MAX_CONFS} конфигов"
        )));
    }
    let mut priv_key = String::new();
    let mut pub_key = String::new();
    let mut servers = Vec::new();
    let mut seen = BTreeSet::new();
    for (i, raw) in req.confs.iter().enumerate() {
        let (pk, srv) = parse_proton_conf(raw)
            .map_err(|e| FreeVpnError::BadConf { conf: i + 1, message: e.to_string() })?;
        if i == 0 {
            pub_key = public_key_of(&pk)?;
            priv_key = pk;
        }
        if seen.insert(srv.endpoint.clone()) {
            servers.push(srv);
        }
    }
    Ok((priv_key, pub_key, servers))
}
