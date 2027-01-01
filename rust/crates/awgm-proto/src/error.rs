//! Коды ошибок контракта (MODULES.md §0): тело `{"code","message","details"?}`, HTTP-статус
//! выводится из кода.

use serde::{Deserialize, Serialize};
use serde_json::Value;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Code {
    NotFound,
    InvalidBody,
    BodyTooLarge,
    Conflict,
    /// Просят уже не то, что есть: `details.latest` — что есть теперь.
    Stale,
    Unavailable,
    Forbidden,
    Internal,
    MethodNotAllowed,
    CapabilityMissing,
    NotOwned,
    NdmsRejected,
    NdmsTimeout,
    UnknownResource,
    VersionMismatch,
    ModuleUnavailable,
    NoSpace,
    DownloadFailed,
    HashMismatch,
    BadArchive,
    HookFailed,
    AuthRequired,
    SessionExpired,
    AuthFailed,
    WeakPassword,
    /// `details.retryAfter` — через сколько секунд повторить.
    TooManyAttempts,
    RouterUnavailable,
    EntwareUnavailable,
    TunnelNotRunning,
    Iperf3Missing,
    /// Политика с устройствами осталась бы без выходов: повторить с `"empty":true`.
    #[serde(rename = "policies.last_exit")]
    LastExit,
}

impl Code {
    pub fn as_str(self) -> &'static str {
        match self {
            Code::NotFound => "not_found",
            Code::InvalidBody => "invalid_body",
            Code::BodyTooLarge => "body_too_large",
            Code::Conflict => "conflict",
            Code::Stale => "stale",
            Code::Unavailable => "unavailable",
            Code::Forbidden => "forbidden",
            Code::Internal => "internal",
            Code::MethodNotAllowed => "method_not_allowed",
            Code::CapabilityMissing => "capability_missing",
            Code::NotOwned => "not_owned",
            Code::NdmsRejected => "ndms_rejected",
            Code::NdmsTimeout => "ndms_timeout",
            Code::UnknownResource => "unknown_resource",
            Code::VersionMismatch => "version_mismatch",
            Code::ModuleUnavailable => "module_unavailable",
            Code::NoSpace => "no_space",
            Code::DownloadFailed => "download_failed",
            Code::HashMismatch => "hash_mismatch",
            Code::BadArchive => "bad_archive",
            Code::HookFailed => "hook_failed",
            Code::AuthRequired => "auth_required",
            Code::SessionExpired => "session_expired",
            Code::AuthFailed => "auth_failed",
            Code::WeakPassword => "weak_password",
            Code::TooManyAttempts => "too_many_attempts",
            Code::RouterUnavailable => "router_unavailable",
            Code::EntwareUnavailable => "entware_unavailable",
            Code::TunnelNotRunning => "tunnel_not_running",
            Code::Iperf3Missing => "iperf3_missing",
            Code::LastExit => "policies.last_exit",
        }
    }

    pub fn status(self) -> u16 {
        match self {
            Code::AuthRequired | Code::SessionExpired | Code::AuthFailed => 401,
            Code::NotFound => 404,
            Code::InvalidBody | Code::UnknownResource => 400,
            Code::BodyTooLarge => 413,
            Code::Conflict | Code::Stale | Code::VersionMismatch | Code::NoSpace | Code::TunnelNotRunning | Code::Iperf3Missing | Code::LastExit => 409,
            Code::Unavailable | Code::ModuleUnavailable | Code::RouterUnavailable | Code::EntwareUnavailable => 503,
            Code::Forbidden | Code::CapabilityMissing | Code::NotOwned | Code::WeakPassword => 403,
            Code::Internal | Code::HookFailed => 500,
            Code::MethodNotAllowed => 405,
            Code::NdmsRejected | Code::DownloadFailed | Code::HashMismatch | Code::BadArchive => 502,
            Code::NdmsTimeout => 504,
            Code::TooManyAttempts => 429,
        }
    }
}

/// Перечисление кодов без полей: на проводе — имя варианта. Только такое принимает `ErrorBody::new`,
/// строка не компилируется:
///
/// ```compile_fail,E0277
/// awgm_proto::error::ErrorBody::new("свой.код", "текст");
/// ```
///
/// Доменный строковый код модуля (`ingress.client_exists`) — структурой: `ErrorBody { code, .. }`.
pub trait WireCode: Copy + Serialize {}

impl WireCode for Code {}

fn wire(code: impl WireCode) -> String {
    // Вариант без полей сериализуется своим именем.
    serde_json::to_value(code).ok().and_then(|v| v.as_str().map(str::to_owned)).unwrap_or_default()
}

/// Тело ошибки и причина состояния (`reason` в ответах). `code` — строка, а не `Code`: доменные коды
/// модуля (`ingress.client_exists`) идут тем же телом, а новый код ядра не должен ломать читающего.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct ErrorBody {
    pub code: String,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub details: Option<Value>,
}

impl ErrorBody {
    pub fn new(code: impl WireCode, message: impl Into<String>) -> ErrorBody {
        ErrorBody { code: wire(code), message: message.into(), details: None }
    }

    pub fn is(&self, code: impl WireCode) -> bool {
        self.code == wire(code)
    }

    pub fn with_details(mut self, details: Value) -> ErrorBody {
        self.details = Some(details);
        self
    }
}

/// Готовая пара «код, текст» причины.
impl<C: WireCode> From<(C, &str)> for ErrorBody {
    fn from((code, message): (C, &str)) -> ErrorBody {
        ErrorBody::new(code, message)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Мутация: поменять местами два статуса → красный.
    #[test]
    fn code_status_table() {
        let table = [
            (Code::NotFound, 404, "not_found"),
            (Code::InvalidBody, 400, "invalid_body"),
            (Code::BodyTooLarge, 413, "body_too_large"),
            (Code::Conflict, 409, "conflict"),
            (Code::Stale, 409, "stale"),
            (Code::Unavailable, 503, "unavailable"),
            (Code::Forbidden, 403, "forbidden"),
            (Code::Internal, 500, "internal"),
            (Code::MethodNotAllowed, 405, "method_not_allowed"),
            (Code::CapabilityMissing, 403, "capability_missing"),
            (Code::NotOwned, 403, "not_owned"),
            (Code::NdmsRejected, 502, "ndms_rejected"),
            (Code::NdmsTimeout, 504, "ndms_timeout"),
            (Code::UnknownResource, 400, "unknown_resource"),
            (Code::VersionMismatch, 409, "version_mismatch"),
            (Code::ModuleUnavailable, 503, "module_unavailable"),
            (Code::NoSpace, 409, "no_space"),
            (Code::DownloadFailed, 502, "download_failed"),
            (Code::HashMismatch, 502, "hash_mismatch"),
            (Code::BadArchive, 502, "bad_archive"),
            (Code::HookFailed, 500, "hook_failed"),
            (Code::TunnelNotRunning, 409, "tunnel_not_running"),
            (Code::Iperf3Missing, 409, "iperf3_missing"),
            (Code::LastExit, 409, "policies.last_exit"),
        ];
        check(&table);
    }

    fn check(table: &[(Code, u16, &str)]) {
        for &(code, status, s) in table {
            assert_eq!((code.status(), code.as_str()), (status, s), "{code:?}");
            assert_eq!(serde_json::to_value(code).unwrap(), json!(s));
        }
    }

    // Мутация: `AuthFailed` → 403 → красный.
    #[test]
    fn auth_codes_wire_names_and_statuses() {
        let table = [
            (Code::AuthRequired, 401, "auth_required"),
            (Code::SessionExpired, 401, "session_expired"),
            (Code::AuthFailed, 401, "auth_failed"),
            (Code::WeakPassword, 403, "weak_password"),
            (Code::TooManyAttempts, 429, "too_many_attempts"),
            (Code::RouterUnavailable, 503, "router_unavailable"),
            (Code::EntwareUnavailable, 503, "entware_unavailable"),
        ];
        check(&table);
    }

    // Мутация: снять `skip_serializing_if` → `"details":null`, красный.
    #[test]
    fn error_body_omits_empty_details() {
        let b = ErrorBody::new(Code::NotFound, "нет");
        assert_eq!(serde_json::to_string(&b).unwrap(), r#"{"code":"not_found","message":"нет"}"#);
        let b = b.with_details(json!({"capability": "ndms.write"}));
        assert_eq!(
            serde_json::to_string(&b).unwrap(),
            r#"{"code":"not_found","message":"нет","details":{"capability":"ndms.write"}}"#
        );
    }
}
