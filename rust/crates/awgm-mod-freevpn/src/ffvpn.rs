//! Строгая проверка конфигурации и статических кодов ошибок исполнителя Firefox VPN.
//!
//! Контракт схемы совпадает 1:1 с `bin/awgm-firefox`:
//! - loopback-адрес `listen` (по умолчанию `127.0.0.1:0`);
//! - транспорт `h2`/`h1`, страна, `poolSize` (`1..=8`), `quotaThresholdPct` (`50..=99`),
//!   `tlsFragment`, парные `username`/`password` без `:`, `email`, `uid`;
//! - необязательный строгий флаг `no_activation`/`noActivation` (режим проверки только
//!   действующего `access_token` без активации и refresh);
//! - три secret-safe пути `oauth`: `access_token`, `refresh_token`, чётный hex `session_token`;
//! - запрет неизвестных полей (в т.ч. путей профилей браузера и подмены URL) и дублей алиасов.

use std::collections::BTreeSet;
use std::net::SocketAddr;
use std::time::{SystemTime, UNIX_EPOCH};

use serde_json::{Map, Value};

const MAX_TOKEN_BYTES: usize = 8 * 1024;
const MAX_TOKEN_LIFETIME_SECS: i64 = 366 * 24 * 60 * 60;
const MAX_IDENTITY_BYTES: usize = 256;
const MAX_AUTH_BYTES: usize = 255;
const MAX_COUNTRY_BYTES: usize = 64;

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

fn take_alias<'a>(
    obj: &'a Map<String, Value>,
    seen: &mut BTreeSet<&'a str>,
    names: &[&'static str],
    duplicate_code: &'static str,
) -> Result<Option<&'a Value>, &'static str> {
    let mut found = None;
    for &name in names {
        if let Some((key, value)) = obj.get_key_value(name) {
            if found.is_some() {
                return Err(duplicate_code);
            }
            seen.insert(key.as_str());
            found = Some(value);
        }
    }
    Ok(found)
}

fn is_valid_transport(raw: &str) -> bool {
    raw.len() <= 16
        && matches!(
            raw.trim().to_ascii_lowercase().as_str(),
            "" | "h2" | "http2" | "auto" | "h1" | "http1" | "http1.1"
        )
}

fn validate_optional_identity(
    value: Option<&Value>,
    code: &'static str,
) -> Result<(), &'static str> {
    match value {
        None | Some(Value::Null) => Ok(()),
        Some(Value::String(text)) => {
            if text.len() > MAX_IDENTITY_BYTES || text.bytes().any(|b| b < 0x20 || b == 0x7f) {
                Err(code)
            } else {
                Ok(())
            }
        }
        Some(_) => Err(code),
    }
}

fn validate_optional_proxy_auth(value: Option<&Value>) -> Result<bool, &'static str> {
    match value {
        None | Some(Value::Null) => Ok(false),
        Some(Value::String(text)) => {
            if text.len() > MAX_AUTH_BYTES
                || text
                    .bytes()
                    .any(|b| b < 0x20 || b == 0x7f || b == b':')
            {
                Err("invalid_auth")
            } else {
                Ok(!text.is_empty())
            }
        }
        Some(_) => Err("invalid_auth"),
    }
}

fn validate_printable_token(raw: &str, allow_empty: bool) -> Result<(), &'static str> {
    if raw.is_empty() {
        return if allow_empty {
            Ok(())
        } else {
            Err("invalid_oauth")
        };
    }
    if raw.len() > MAX_TOKEN_BYTES || !raw.bytes().all(|b| (0x21..=0x7e).contains(&b)) {
        return Err("invalid_oauth");
    }
    Ok(())
}

fn validate_session_token_hex(raw: &str) -> Result<(), &'static str> {
    if raw.is_empty() {
        return Ok(());
    }
    if raw.len() < 16
        || raw.len() > 512
        || !raw.len().is_multiple_of(2)
        || !raw.bytes().all(|b| b.is_ascii_hexdigit())
    {
        return Err("invalid_oauth");
    }
    Ok(())
}

/// Проверяет конфигурацию Firefox VPN перед сохранением профиля или запуском исполнителя.
/// Возвращает статический код причины, совпадающий с кодами исполнителя, без отражения секретов.
pub fn validate_firefox_config(config: &Value) -> Result<(), &'static str> {
    validate_firefox_config_at(config, unix_now_secs())
}

pub(crate) fn validate_firefox_config_at(
    config: &Value,
    now_unix: i64,
) -> Result<(), &'static str> {
    let Some(obj) = config.as_object() else {
        return Err("invalid_config");
    };

    let mut seen = BTreeSet::new();
    let listen_val = take_alias(obj, &mut seen, &["listen"], "invalid_config")?;
    let country_val = take_alias(obj, &mut seen, &["country"], "invalid_config")?;
    let transport_val = take_alias(obj, &mut seen, &["transport"], "invalid_config")?;
    let pool_val = take_alias(obj, &mut seen, &["poolSize", "pool_size"], "invalid_config")?;
    let quota_val = take_alias(
        obj,
        &mut seen,
        &["quotaThresholdPct", "quota_threshold_pct"],
        "invalid_config",
    )?;
    let tls_fragment_val = take_alias(
        obj,
        &mut seen,
        &["tlsFragment", "tls_fragment"],
        "invalid_config",
    )?;
    let username_val = take_alias(obj, &mut seen, &["username"], "invalid_auth")?;
    let password_val = take_alias(obj, &mut seen, &["password"], "invalid_auth")?;
    let email_val = take_alias(obj, &mut seen, &["email"], "invalid_config")?;
    let uid_val = take_alias(obj, &mut seen, &["uid"], "invalid_config")?;
    let no_activation_val = take_alias(
        obj,
        &mut seen,
        &["no_activation", "noActivation"],
        "invalid_config",
    )?;
    let oauth_val = take_alias(
        obj,
        &mut seen,
        &["oauth", "vpn_oauth", "vpnOauth"],
        "invalid_config",
    )?;

    if seen.len() != obj.len() {
        return Err("invalid_config");
    }

    let no_activation = match no_activation_val {
        None | Some(Value::Null) => false,
        Some(Value::Bool(v)) => *v,
        Some(_) => return Err("invalid_config"),
    };

    if let Some(listen) = listen_val.filter(|v| !v.is_null()) {
        let Some(s) = listen.as_str() else {
            return Err("invalid_listen");
        };
        if s.is_empty()
            || s.len() > 128
            || s.bytes()
                .any(|b| b.is_ascii_whitespace() || b.is_ascii_control())
        {
            return Err("invalid_listen");
        }
        let Ok(addr) = s.parse::<SocketAddr>() else {
            return Err("invalid_listen");
        };
        if !addr.ip().is_loopback() {
            return Err("listen_not_loopback");
        }
    }

    if let Some(country) = country_val.filter(|v| !v.is_null()) {
        let Some(raw) = country.as_str() else {
            return Err("invalid_country");
        };
        if raw.len() > MAX_IDENTITY_BYTES
            || raw.bytes().any(|b| b < 0x20 || b == 0x7f)
            || raw.trim().len() > MAX_COUNTRY_BYTES
        {
            return Err("invalid_country");
        }
    }

    if let Some(transport) = transport_val.filter(|v| !v.is_null()) {
        let Some(s) = transport.as_str() else {
            return Err("invalid_transport");
        };
        if !is_valid_transport(s) {
            return Err("invalid_transport");
        }
    }

    if let Some(pool) = pool_val.filter(|v| !v.is_null()) {
        let Some(v) = pool.as_u64() else {
            return Err("invalid_pool_size");
        };
        if !(1..=8).contains(&v) {
            return Err("invalid_pool_size");
        }
    }

    if let Some(pct) = quota_val.filter(|v| !v.is_null()) {
        let Some(v) = pct.as_u64() else {
            return Err("invalid_quota_threshold");
        };
        if !(50..=99).contains(&v) {
            return Err("invalid_quota_threshold");
        }
    }

    if let Some(frag) = tls_fragment_val.filter(|v| !v.is_null())
        && !frag.is_boolean()
    {
        return Err("invalid_tls_fragment");
    }

    let has_user = validate_optional_proxy_auth(username_val)?;
    let has_pass = validate_optional_proxy_auth(password_val)?;
    if has_user != has_pass {
        return Err("invalid_auth");
    }

    validate_optional_identity(email_val, "invalid_email")?;
    validate_optional_identity(uid_val, "invalid_uid")?;

    let oauth = oauth_val.ok_or("invalid_config")?;
    match oauth {
        Value::String(token) => {
            validate_printable_token(token, false)?;
        }
        Value::Object(oauth_obj) => {
            let mut oauth_seen = BTreeSet::new();
            let access_val = take_alias(
                oauth_obj,
                &mut oauth_seen,
                &["access_token", "accessToken"],
                "invalid_oauth",
            )?;
            let refresh_val = take_alias(
                oauth_obj,
                &mut oauth_seen,
                &["refresh_token", "refreshToken"],
                "invalid_oauth",
            )?;
            let session_val = take_alias(
                oauth_obj,
                &mut oauth_seen,
                &["session_token", "sessionToken"],
                "invalid_oauth",
            )?;
            let expires_in_val = take_alias(
                oauth_obj,
                &mut oauth_seen,
                &["expires_in", "expiresIn"],
                "invalid_oauth",
            )?;
            let expires_at_val = take_alias(
                oauth_obj,
                &mut oauth_seen,
                &["expires_at_unix", "expiresAtUnix"],
                "invalid_oauth",
            )?;
            let scope_val = take_alias(oauth_obj, &mut oauth_seen, &["scope"], "invalid_oauth")?;
            let token_type_val = take_alias(
                oauth_obj,
                &mut oauth_seen,
                &["token_type", "tokenType"],
                "invalid_oauth",
            )?;

            if oauth_seen.len() != oauth_obj.len() {
                return Err("invalid_oauth");
            }

            let access = match access_val {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => {
                    validate_printable_token(s, true)?;
                    s.as_str()
                }
                Some(_) => return Err("invalid_oauth"),
            };

            let refresh = match refresh_val {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => {
                    validate_printable_token(s, true)?;
                    s.as_str()
                }
                Some(_) => return Err("invalid_oauth"),
            };

            let session = match session_val {
                None | Some(Value::Null) => "",
                Some(Value::String(s)) => {
                    validate_session_token_hex(s)?;
                    s.as_str()
                }
                Some(_) => return Err("invalid_oauth"),
            };

            if access.is_empty() && refresh.is_empty() && session.is_empty() {
                return Err("invalid_oauth");
            }
            if no_activation && (access.is_empty() || !refresh.is_empty() || !session.is_empty()) {
                return Err("invalid_oauth");
            }

            let expires_in = match expires_in_val {
                None | Some(Value::Null) => 0i64,
                Some(v) => v.as_i64().ok_or("invalid_oauth")?,
            };
            if !(0..=MAX_TOKEN_LIFETIME_SECS).contains(&expires_in) {
                return Err("invalid_oauth");
            }

            let expires_at_unix = match expires_at_val {
                None | Some(Value::Null) => 0i64,
                Some(v) => v.as_i64().ok_or("invalid_oauth")?,
            };
            if expires_at_unix < 0 {
                return Err("invalid_oauth");
            }

            if !access.is_empty()
                && expires_at_unix > 0
                && expires_at_unix <= now_unix
                && (no_activation || (refresh.is_empty() && session.is_empty()))
            {
                return Err("invalid_oauth");
            }

            validate_optional_identity(scope_val, "invalid_oauth")?;
            validate_optional_identity(token_type_val, "invalid_oauth")?;
        }
        _ => return Err("invalid_oauth"),
    }

    Ok(())
}

/// Человекочитаемое русское сообщение для статического кода причины (без технических имён и секретов).
pub fn error_message_ru(code: &str) -> &'static str {
    match code {
        "invalid_json" => "некорректный JSON в запросе",
        "invalid_config" => "некорректные параметры Firefox VPN",
        "invalid_listen" => "некорректный локальный адрес прослушивания",
        "listen_not_loopback" => "локальный прокси Firefox VPN может слушать только loopback-адрес",
        "invalid_country" => "некорректный код страны",
        "invalid_transport" => "некорректный транспорт подключения",
        "invalid_pool_size" => "размер пула соединений должен быть от 1 до 8",
        "invalid_quota_threshold" => "порог квоты должен быть от 50 до 99",
        "invalid_tls_fragment" => "флаг фрагментации TLS должен быть логическим значением",
        "invalid_auth" => "логин и пароль локального прокси должны задаваться парой без двоеточия",
        "invalid_oauth" => "некорректные или просроченные токены авторизации Firefox VPN",
        "invalid_email" => "некорректный адрес электронной почты",
        "invalid_uid" => "некорректный идентификатор учётной записи",
        "oauth_rejected" => "токен авторизации Firefox VPN отклонён сервером",
        "oauth_quota_exhausted" => "исчерпана квота учётной записи Firefox VPN",
        "fxa_refresh_failed" => "не удалось обновить токен авторизации Firefox",
        "fxa_exchange_failed" => "не удалось обменять сессию Firefox на токен VPN",
        "fxa_timeout" => "истекло время ожидания сервиса авторизации Firefox",
        "guardian_not_activated" => "доступ Firefox VPN не активирован для этой учётной записи",
        "guardian_unavailable" => "сервис Firefox VPN временно недоступен",
        "guardian_unreachable" => "не удалось связаться с сервисом Firefox VPN",
        "guardian_timeout" => "истекло время ожидания ответа сервиса Firefox VPN",
        "guardian_rejected" => "сервис Firefox VPN отклонил запрос",
        "listen_failed" => "не удалось открыть локальный порт прокси Firefox VPN",
        "account_setup_failed" | "account_unusable" => {
            "не удалось подготовить учётную запись Firefox VPN"
        }
        "controller_init_failed" | "temp_dir_failed" | "ready_failed" => {
            "не удалось подготовить запуск локального прокси Firefox VPN"
        }
        "proxy_failed" | "unexpected_exit" | "engine_exited" => {
            "локальный прокси Firefox VPN неожиданно остановился"
        }
        "start_timeout" => "превышено время запуска локального прокси Firefox VPN",
        "engine_unavailable" => "локальный прокси Firefox VPN недоступен",
        "store_failed" => "не удалось сохранить профиль Firefox VPN",
        "cancelled" => "операция с профилем Firefox VPN отменена",
        "already_running" => "локальный прокси Firefox VPN уже запущен",
        _ => "локальный прокси Firefox VPN отклонил запуск",
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn valid_configs_cover_all_three_oauth_paths_and_no_activation() {
        let full = json!({
            "listen": "127.0.0.1:0",
            "transport": "h2",
            "country": "DE",
            "poolSize": 2,
            "quotaThresholdPct": 95,
            "tlsFragment": false,
            "username": "u",
            "password": "p",
            "email": "user@example.test",
            "uid": "uid-1",
            "oauth": {
                "access_token": "tok-access-1",
                "refresh_token": "tok-refresh-1",
                "expires_in": 3600
            }
        });
        assert_eq!(validate_firefox_config_at(&full, 1_700_000_000), Ok(()));
        assert_eq!(
            validate_firefox_config_at(
                &json!({"listen": "[::1]:10810", "transport": "http1.1", "oauth": "tok-direct"}),
                1_700_000_000,
            ),
            Ok(())
        );
        assert_eq!(
            validate_firefox_config_at(
                &json!({"oauth": {"refresh_token": "ref-only-1"}}),
                1_700_000_000,
            ),
            Ok(())
        );
        assert_eq!(
            validate_firefox_config_at(
                &json!({"oauth": {"session_token": "0123456789abcdef"}}),
                1_700_000_000,
            ),
            Ok(())
        );
        // Просроченный access_token с refresh_token допускается для штатного обновления при старте.
        assert_eq!(
            validate_firefox_config_at(
                &json!({"oauth": {"access_token": "tok", "refresh_token": "ref", "expires_at_unix": 50}}),
                100,
            ),
            Ok(())
        );
        // Режим no_activation с действующим access_token допускается.
        assert_eq!(
            validate_firefox_config_at(
                &json!({
                    "no_activation": true,
                    "oauth": {"access_token": "tok-live", "expires_at_unix": 500}
                }),
                100,
            ),
            Ok(())
        );
        assert_eq!(
            validate_firefox_config_at(
                &json!({"noActivation": true, "oauth": "tok-live"}),
                100,
            ),
            Ok(())
        );
    }

    #[test]
    fn invalid_configs_return_exact_static_codes_and_enforce_no_activation() {
        assert_eq!(
            validate_firefox_config_at(&json!({"listen": "127.0.0.1:0"}), 100),
            Err("invalid_config")
        );
        for bad_listen in ["0.0.0.0:10810", "[::]:10810", "192.168.1.1:10810"] {
            assert_eq!(
                validate_firefox_config_at(&json!({"listen": bad_listen, "oauth": "tok"}), 100),
                Err("listen_not_loopback"),
                "{bad_listen}"
            );
        }
        assert_eq!(
            validate_firefox_config_at(&json!({"listen": "localhost:10810", "oauth": "tok"}), 100),
            Err("invalid_listen")
        );
        // Неизвестные поля (профиль браузера, подмена endpoint) и дубли алиасов запрещены.
        for bad in [
            json!({"oauth": "tok", "profilePath": "/home/u/.mozilla/firefox"}),
            json!({"oauth": "tok", "guardianEndpoint": "https://evil.example"}),
            json!({"oauth": "tok", "vpn_oauth": "tok"}),
            json!({"oauth": "tok", "no_activation": true, "noActivation": false}),
            json!({"oauth": "tok", "no_activation": "yes"}),
        ] {
            assert_eq!(
                validate_firefox_config_at(&bad, 100),
                Err("invalid_config"),
                "{bad}"
            );
        }
        assert_eq!(
            validate_firefox_config_at(&json!({"oauth": "tok", "username": "only-u"}), 100),
            Err("invalid_auth")
        );
        assert_eq!(
            validate_firefox_config_at(
                &json!({"oauth": "tok", "username": "u:1", "password": "p"}),
                100,
            ),
            Err("invalid_auth")
        );
        assert_eq!(
            validate_firefox_config_at(
                &json!({"oauth": "tok", "username": "u", "password": "p:1"}),
                100,
            ),
            Err("invalid_auth")
        );
        for bad_session in ["not-hex-session", "0123456789abcde", "0123456789abcd"] {
            assert_eq!(
                validate_firefox_config_at(&json!({"oauth": {"session_token": bad_session}}), 100),
                Err("invalid_oauth"),
                "{bad_session}"
            );
        }
        // Просроченный access_token без refresh/session отклоняется.
        assert_eq!(
            validate_firefox_config_at(
                &json!({"oauth": {"access_token": "tok", "expires_at_unix": 50}}),
                100,
            ),
            Err("invalid_oauth")
        );
        // В режиме no_activation refresh/session и просроченный access_token запрещены до сети.
        for bad_noact in [
            json!({"no_activation": true, "oauth": {"refresh_token": "ref"}}),
            json!({"no_activation": true, "oauth": {"access_token": "tok", "refresh_token": "ref"}}),
            json!({"no_activation": true, "oauth": {"access_token": "tok", "session_token": "0123456789abcdef"}}),
            json!({"no_activation": true, "oauth": {"access_token": "tok", "expires_at_unix": 50}}),
        ] {
            assert_eq!(
                validate_firefox_config_at(&bad_noact, 100),
                Err("invalid_oauth"),
                "{bad_noact}"
            );
        }
        // Пробелы в токене и пустой oauth отклоняются.
        assert_eq!(
            validate_firefox_config_at(&json!({"oauth": {"access_token": "Bearer space"}}), 100),
            Err("invalid_oauth")
        );
        assert_eq!(
            validate_firefox_config_at(&json!({"oauth": {}}), 100),
            Err("invalid_oauth")
        );
        // Человекочитаемые тексты не содержат внутренних имён бинаря.
        for code in [
            "invalid_config",
            "oauth_rejected",
            "fxa_refresh_failed",
            "guardian_not_activated",
            "engine_exited",
            "engine_unavailable",
        ] {
            let msg = error_message_ru(code);
            assert!(!msg.contains("awgm-firefox"), "{code}: {msg}");
            assert!(!msg.is_empty(), "{code}");
        }
    }
}
