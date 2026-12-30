//! Запросы к API ProtonVPN: гостевая сессия, сертификат, список серверов.

use super::*;

pub(super) struct GuestSession {
    pub(super) uid: String,
    pub(super) access_token: String,
    pub(super) refresh_token: String,
}

pub(super) struct CertInfo {
    pub(super) expiration_unix: i64,
    pub(super) refresh_unix: i64,
}

struct ProtonCall<'a> {
    method: &'a str,
    path: &'a str,
    uid: &'a str,
    access_token: &'a str,
    body: Option<&'a str>,
    route: Option<&'a (String, Vec<String>)>,
    timeout_sec: u64,
    max_bytes: u64,
    stop_grace: Option<Duration>,
}

async fn send_proton_raw(
    fetch: &FetchClient,
    call: ProtonCall<'_>,
) -> Result<(u16, String), ProtonApiError> {
    let url = format!("{}{}", PROTON_API_BASE.trim_end_matches('/'), call.path);
    let mut headers: Vec<(&str, String)> = Vec::with_capacity(6);
    headers.push(("x-pm-appversion", PROTON_APP_VERSION.to_owned()));
    headers.push(("user-agent", PROTON_USER_AGENT.to_owned()));
    headers.push(("accept", PROTON_ACCEPT.to_owned()));
    if call.body.is_some() {
        headers.push(("content-type", "application/json".to_owned()));
    }
    if !call.uid.is_empty() {
        headers.push(("x-pm-uid", call.uid.to_owned()));
    }
    if !call.access_token.is_empty() {
        headers.push(("authorization", format!("Bearer {}", call.access_token)));
    }
    let header_refs: Vec<(&str, &str)> = headers.iter().map(|(k, v)| (*k, v.as_str())).collect();
    let (status, _hdrs, reply) = fetch
        .request_with_stop_grace(
            FetchRequest {
                method: call.method,
                url: &url,
                headers: &header_refs,
                body: call.body.unwrap_or(""),
                route: call.route,
                timeout_sec: Some(call.timeout_sec),
                max_bytes: Some(call.max_bytes),
            },
            call.stop_grace,
        )
        .await
        .map_err(|e| {
            let cancelled = matches!(e, FetchError::Cancelled);
            let through_tunnel = call.route.is_some();
            ProtonApiError { through_tunnel, ..ProtonApiError::transport(e.message().to_owned(), cancelled) }
        })?;
    Ok((status, reply))
}

async fn send_proton(
    fetch: &FetchClient,
    call: ProtonCall<'_>,
) -> Result<(u16, Value), ProtonApiError> {
    let (status, reply_body) = send_proton_raw(fetch, call).await?;
    let val = parse_envelope(status, &reply_body)?;
    Ok((status, val))
}

impl<'a> ProtonCall<'a> {
    fn ctrl(
        method: &'a str,
        path: &'a str,
        uid: &'a str,
        access_token: &'a str,
        body: Option<&'a str>,
        route: Option<&'a (String, Vec<String>)>,
    ) -> Self {
        Self {
            method,
            path,
            uid,
            access_token,
            body,
            route,
            timeout_sec: PROTON_CTRL_TIMEOUT_SEC,
            max_bytes: PROTON_CTRL_MAX_BYTES,
            stop_grace: None,
        }
    }
}

fn parse_envelope(status: u16, body: &str) -> Result<Value, ProtonApiError> {
    let value: Value =
        serde_json::from_str(body).map_err(|e| ProtonApiError::parse_or_http(status, &e))?;
    let code = value.get("Code").and_then(Value::as_i64).unwrap_or(0);
    let message = value
        .get("Error")
        .and_then(Value::as_str)
        .unwrap_or("")
        .to_owned();
    if status != 200 || code != 1000 {
        let code = i32::try_from(code).unwrap_or(if code < 0 { i32::MIN } else { i32::MAX });
        return Err(ProtonApiError::api(status, code, message));
    }
    Ok(value)
}

fn clean_json_field(value: &Value, key: &str) -> Option<String> {
    value
        .get(key)
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(str::to_owned)
}

fn required_json_field(status: u16, value: &Value, key: &str) -> Result<String, ProtonApiError> {
    clean_json_field(value, key).ok_or_else(|| {
        ProtonApiError::api(
            status,
            0,
            format!("API Proton: в ответе нет обязательного поля {key}"),
        )
    })
}

pub(super) async fn fetch_guest_session(
    fetch: &FetchClient,
    route: Option<&(String, Vec<String>)>,
) -> Result<GuestSession, ProtonApiError> {
    let (init_status, init) = send_proton(
        fetch,
        ProtonCall::ctrl("POST", "/auth/v4/sessions", "", "", Some("{}"), route),
    )
    .await?;
    let init_uid = required_json_field(init_status, &init, "UID")?;
    let init_access = required_json_field(init_status, &init, "AccessToken")?;
    let init_refresh = clean_json_field(&init, "RefreshToken").unwrap_or_default();

    let (guest_status, guest) = send_proton(
        fetch,
        ProtonCall::ctrl(
            "POST",
            "/auth/v4/credentialless",
            &init_uid,
            &init_access,
            Some("{}"),
            route,
        ),
    )
    .await?;
    let uid = clean_json_field(&guest, "UID").unwrap_or(init_uid);
    let access_token = clean_json_field(&guest, "AccessToken").unwrap_or(init_access);
    let refresh_token = clean_json_field(&guest, "RefreshToken").unwrap_or(init_refresh);
    if uid.is_empty() || access_token.is_empty() {
        return Err(ProtonApiError::api(
            guest_status,
            0,
            "API Proton: сервис вернул неполную гостевую сессию",
        ));
    }
    Ok(GuestSession {
        uid,
        access_token,
        refresh_token,
    })
}

pub(super) async fn refresh_access_token(
    fetch: &FetchClient,
    secrets: &ProtonSecrets,
    route: Option<&(String, Vec<String>)>,
) -> Result<(String, Option<String>), ProtonApiError> {
    if secrets.refresh_token.trim().is_empty() {
        return Err(ProtonApiError::session_dead(
            401,
            0,
            "сессия устарела".to_owned(),
        ));
    }
    #[derive(Serialize)]
    struct RefreshBody<'a> {
        #[serde(rename = "UID")]
        uid: &'a str,
        #[serde(rename = "RefreshToken")]
        refresh_token: &'a str,
        #[serde(rename = "ResponseType")]
        response_type: &'static str,
        #[serde(rename = "GrantType")]
        grant_type: &'static str,
        #[serde(rename = "RedirectURI")]
        redirect_uri: &'static str,
    }
    #[derive(Deserialize, Default)]
    struct RefreshResp {
        #[serde(rename = "AccessToken", default)]
        access_token: Option<String>,
        #[serde(rename = "RefreshToken", default)]
        refresh_token: Option<String>,
    }

    let body = serde_json::to_string(&RefreshBody {
        uid: &secrets.uid,
        refresh_token: &secrets.refresh_token,
        response_type: "token",
        grant_type: "refresh_token",
        redirect_uri: "https://protonmail.ch",
    })
    .map_err(|e| ProtonApiError::transport(format!("API Proton: тело запроса: {e}"), false))?;

    // Токен одноразовый: остановка модуля не обрывает уже отправленный запрос сразу,
    // давая ему короткий срок (4 с) дойти и сохраниться.
    let mut call = ProtonCall::ctrl(
        "POST",
        "/auth/v4/refresh",
        &secrets.uid,
        "",
        Some(&body),
        route,
    );
    call.stop_grace = Some(PROTON_REFRESH_STOP_GRACE);
    let (status, value) = match send_proton(fetch, call).await {
        Ok(v) => v,
        Err(err) if matches!(err.status, 400 | 401 | 422) => {
            return Err(ProtonApiError::session_dead(
                err.status,
                err.code,
                err.message,
            ));
        }
        Err(err) => return Err(err),
    };
    let resp: RefreshResp = serde_json::from_value(value)
        .map_err(|e| ProtonApiError::api(status, 0, format!("API Proton: разбор refresh: {e}")))?;
    let access_token = resp.access_token.unwrap_or_default();
    if access_token.is_empty() {
        return Err(ProtonApiError::api(status, 0, "API Proton: пустой токен"));
    }
    let refresh_token = resp.refresh_token.filter(|t| !t.is_empty());
    Ok((access_token, refresh_token))
}

pub(super) async fn register_certificate(
    fetch: &FetchClient,
    secrets: &ProtonSecrets,
    cert_pem: &str,
    renew: bool,
    route: Option<&(String, Vec<String>)>,
) -> Result<CertInfo, ProtonApiError> {
    #[derive(Serialize)]
    struct CertBody<'a> {
        #[serde(rename = "ClientPublicKey")]
        client_public_key: &'a str,
        #[serde(rename = "Mode")]
        mode: &'static str,
        #[serde(rename = "DeviceName")]
        device_name: &'static str,
        #[serde(rename = "Duration")]
        duration: &'static str,
        #[serde(rename = "Renew", skip_serializing_if = "std::ops::Not::not")]
        renew: bool,
    }
    #[derive(Deserialize, Default)]
    struct CertResp {
        #[serde(rename = "ExpirationTime", default)]
        expiration_time: Option<Value>,
        #[serde(rename = "RefreshTime", default)]
        refresh_time: Option<Value>,
    }

    let body = serde_json::to_string(&CertBody {
        client_public_key: cert_pem,
        mode: "persistent",
        device_name: "AWG Manager",
        duration: PROTON_CERT_DURATION,
        renew,
    })
    .map_err(|e| ProtonApiError::transport(format!("API Proton: тело запроса: {e}"), false))?;

    let (status, value) = send_proton(
        fetch,
        ProtonCall::ctrl(
            "POST",
            "/vpn/v1/certificate",
            &secrets.uid,
            &secrets.access_token,
            Some(&body),
            route,
        ),
    )
    .await?;
    let resp: CertResp = serde_json::from_value(value)
        .map_err(|e| ProtonApiError::api(status, 0, format!("API Proton: разбор сертификата: {e}")))?;
    let expiration_unix = resp
        .expiration_time
        .as_ref()
        .and_then(Value::as_i64)
        .unwrap_or(0);
    let refresh_unix = resp
        .refresh_time
        .as_ref()
        .and_then(Value::as_i64)
        .unwrap_or(0);
    Ok(CertInfo {
        expiration_unix,
        refresh_unix,
    })
}

pub(super) async fn fetch_free_servers(
    fetch: &FetchClient,
    secrets: &ProtonSecrets,
    watched_endpoints: &BTreeSet<String>,
    route: Option<&(String, Vec<String>)>,
) -> Result<ParsedLogicals, ProtonApiError> {
    let (status, reply_body) = send_proton_raw(
        fetch,
        ProtonCall {
            method: "GET",
            path: PROTON_LOGICALS_PATH,
            uid: &secrets.uid,
            access_token: &secrets.access_token,
            body: None,
            route,
            timeout_sec: PROTON_LOGICALS_TIMEOUT_SEC,
            max_bytes: PROTON_LOGICALS_MAX_BYTES,
            stop_grace: None,
        },
    )
    .await?;
    stream_parse_free_servers(status, &reply_body, watched_endpoints)
}
