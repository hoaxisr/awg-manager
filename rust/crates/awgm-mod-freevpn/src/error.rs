//! Доменные ошибки, HTTP-статусы и коды выхода модуля `freevpn`.

use serde::Serialize;
use thiserror::Error;

/// Коды выхода процесса модуля по контракту `MODULES.md` §4 и `BEHAVIOR.md`.
pub mod exit_code {
    /// Штатное завершение по `SIGTERM`/`SIGINT`.
    pub const OK: u8 = 0;
    /// Отсутствует обязательная зависимость (`POST /blocked`).
    pub const DEP_MISSING: u8 = 69;
    /// Ядро недоступно / поток событий не восстановился.
    pub const CORE_GONE: u8 = 75;
    /// Неисправимая ошибка конфигурации или повреждённый `AWGM_DATA_FILE`.
    pub const CONFIG_ERROR: u8 = 78;
}

/// Стандартный формат тела ошибки API модуля (`MODULES.md` §0).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ErrorBody {
    pub code: &'static str,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub details: Option<serde_json::Value>,
}

/// Доменные ошибки модуля `freevpn`.
///
/// Тексты ошибок никогда не содержат секретов (токенов, приватных ключей,
/// лицензий, паролей прокси или исходного `relay_url`).
#[derive(Debug, Error)]
pub enum FreeVpnError {
    #[error("{0}")]
    InvalidInput(String),

    #[error("{0}")]
    IncompatibleProtocol(String),

    #[error("{0}")]
    InvalidLicense(String),

    #[error("{0}")]
    NotOwned(String),

    #[error("{0}")]
    NoAccount(String),

    #[error("{0}")]
    KeyInUse(String),

    #[error("{0}")]
    AddressInUse(String),

    #[error("{0}")]
    TokenRequired(String),

    #[error("{0}")]
    LicenseDeviceLimit(String),

    #[error("{0}")]
    ScannerBusy(String),

    #[error("{0}")]
    RunIdMismatch(String),

    #[error("{0}")]
    NoWorkingAttempt(String),

    #[error("{0}")]
    ProtonNoSession(String),

    #[error("{0}")]
    Conflict(String),

    #[error("{0}")]
    RateLimited(String),

    #[error("{0}")]
    Upstream(String),

    #[error("{0}")]
    TunnelsUnavailable(String),

    #[error("{0}")]
    ScannerUnavailable(String),

    #[error("{0}")]
    Storage(String),

    #[error("{0}")]
    DisallowedAddress(String),
}

impl FreeVpnError {
    /// Доменный код ошибки формата `freevpn.<snake_case>`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) | Self::DisallowedAddress(_) => "freevpn.invalid_input",
            Self::IncompatibleProtocol(_) => "freevpn.incompatible_protocol",
            Self::InvalidLicense(_) => "freevpn.invalid_license",
            Self::NotOwned(_) => "freevpn.not_owned",
            Self::NoAccount(_) => "freevpn.no_account",
            Self::KeyInUse(_) => "freevpn.key_in_use",
            Self::AddressInUse(_) => "freevpn.address_in_use",
            Self::TokenRequired(_) => "freevpn.token_required",
            Self::LicenseDeviceLimit(_) => "freevpn.license_device_limit",
            Self::ScannerBusy(_) => "freevpn.scanner_busy",
            Self::RunIdMismatch(_) => "freevpn.run_id_mismatch",
            Self::NoWorkingAttempt(_) => "freevpn.no_working_attempt",
            Self::ProtonNoSession(_) => "freevpn.proton_no_session",
            Self::Conflict(_) => "freevpn.conflict",
            Self::RateLimited(_) => "freevpn.rate_limited",
            Self::Upstream(_) => "freevpn.upstream_error",
            Self::TunnelsUnavailable(_) => "freevpn.tunnels_unavailable",
            Self::ScannerUnavailable(_) => "freevpn.scanner_unavailable",
            Self::Storage(_) => "freevpn.storage_error",
        }
    }

    /// HTTP-статус ответа по таблице `BEHAVIOR.md`.
    pub fn http_status(&self) -> u16 {
        match self {
            Self::InvalidInput(_)
            | Self::IncompatibleProtocol(_)
            | Self::InvalidLicense(_)
            | Self::DisallowedAddress(_) => 400,
            Self::NotOwned(_) => 403,
            Self::NoAccount(_)
            | Self::KeyInUse(_)
            | Self::AddressInUse(_)
            | Self::TokenRequired(_)
            | Self::LicenseDeviceLimit(_)
            | Self::ScannerBusy(_)
            | Self::RunIdMismatch(_)
            | Self::NoWorkingAttempt(_)
            | Self::ProtonNoSession(_)
            | Self::Conflict(_) => 409,
            Self::RateLimited(_) => 429,
            Self::Storage(_) => 500,
            Self::Upstream(_) | Self::TunnelsUnavailable(_) => 502,
            Self::ScannerUnavailable(_) => 503,
        }
    }

    /// Преобразует ошибку в сериализуемое тело ответа без секретов.
    pub fn to_body(&self) -> ErrorBody {
        ErrorBody {
            code: self.code(),
            message: self.to_string(),
            details: None,
        }
    }
}
