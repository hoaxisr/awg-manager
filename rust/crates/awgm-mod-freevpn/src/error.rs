//! Доменные ошибки и HTTP-статусы модуля `freevpn` (MODULES.md §0).

use thiserror::Error;

/// Доменные ошибки модуля `freevpn` (WARP).
///
/// Тексты ошибок никогда не содержат секретов (токенов, приватных ключей,
/// ключей лицензий и исходного пользовательского `relayUrl`).
#[derive(Debug, Clone, Error)]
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

    /// Ключ занят туннелями `tunnels` (имена) — они уходят в `details` ответа.
    #[error("{message}")]
    KeyInUse {
        message: String,
        tunnels: Vec<String>,
    },

    #[error("{0}")]
    AddressInUse(String),

    #[error("{0}")]
    TokenRequired(String),

    #[error("{0}")]
    LicenseDeviceLimit(String),

    #[error("{0}")]
    Conflict(String),

    #[error("{0}")]
    ScannerBusy(String),

    #[error("{0}")]
    RunIdMismatch(String),

    #[error("{0}")]
    NoWorkingAttempt(String),

    #[error("{0}")]
    ScannerUnavailable(String),

    #[error("{0}")]
    RateLimited(String),

    #[error("{0}")]
    Upstream(String),

    #[error("{0}")]
    TunnelsUnavailable(String),

    /// Ядро не подтвердило ни запись туннеля, ни его нынешнее состояние. Текст — для пользователя,
    /// подробности уходят в журнал.
    #[error("{0}")]
    OutcomeUnknown(String),

    #[error("{0}")]
    Storage(String),

    #[error("{0}")]
    UnknownEngine(String),

    #[error("{message}")]
    InvalidEngineConfig { message: String, reason: String },

    #[error("{0}")]
    EngineConfigTooLarge(String),

    #[error("{0}")]
    EngineRunning(String),

    #[error("{0}")]
    EngineCancelled(String),

    #[error("{message}")]
    EngineRejected { message: String, reason: String },

    #[error("{0}")]
    EngineUnavailable(String),

    #[error("{0}")]
    EngineStartTimeout(String),
}

impl FreeVpnError {
    /// Доменный код ошибки формата `freevpn.<snake_case>`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) => "freevpn.invalid_input",
            Self::IncompatibleProtocol(_) => "freevpn.incompatible_protocol",
            Self::InvalidLicense(_) => "freevpn.invalid_license",
            Self::NotOwned(_) => "freevpn.not_owned",
            Self::NoAccount(_) => "freevpn.no_account",
            Self::KeyInUse { .. } => "freevpn.key_in_use",
            Self::AddressInUse(_) => "freevpn.address_in_use",
            Self::TokenRequired(_) => "freevpn.token_required",
            Self::LicenseDeviceLimit(_) => "freevpn.license_device_limit",
            Self::Conflict(_) => "freevpn.conflict",
            Self::ScannerBusy(_) => "freevpn.scanner_busy",
            Self::RunIdMismatch(_) => "freevpn.run_id_mismatch",
            Self::NoWorkingAttempt(_) => "freevpn.no_working_attempt",
            Self::ScannerUnavailable(_) => "freevpn.scanner_unavailable",
            Self::RateLimited(_) => "freevpn.rate_limited",
            Self::Upstream(_) => "freevpn.upstream_error",
            Self::TunnelsUnavailable(_) => "freevpn.tunnels_unavailable",
            Self::OutcomeUnknown(_) => "freevpn.outcome_unknown",
            Self::Storage(_) => "freevpn.storage_error",
            Self::UnknownEngine(_) => "freevpn.unknown_engine",
            Self::InvalidEngineConfig { .. } => "freevpn.invalid_config",
            Self::EngineConfigTooLarge(_) => "freevpn.config_too_large",
            Self::EngineRunning(_) => "freevpn.engine_running",
            Self::EngineCancelled(_) => "freevpn.engine_cancelled",
            Self::EngineRejected { .. } => "freevpn.engine_rejected",
            Self::EngineUnavailable(_) => "freevpn.engine_unavailable",
            Self::EngineStartTimeout(_) => "freevpn.engine_start_timeout",
        }
    }

    /// HTTP-статус ответа по таблице `BEHAVIOR.md`.
    pub fn http_status(&self) -> u16 {
        match self {
            Self::InvalidInput(_)
            | Self::IncompatibleProtocol(_)
            | Self::InvalidLicense(_)
            | Self::InvalidEngineConfig { .. } => 400,
            Self::NotOwned(_) => 403,
            Self::UnknownEngine(_) => 404,
            Self::NoAccount(_)
            | Self::KeyInUse { .. }
            | Self::AddressInUse(_)
            | Self::TokenRequired(_)
            | Self::LicenseDeviceLimit(_)
            | Self::Conflict(_)
            | Self::ScannerBusy(_)
            | Self::RunIdMismatch(_)
            | Self::NoWorkingAttempt(_)
            | Self::EngineRunning(_)
            | Self::EngineCancelled(_) => 409,
            Self::EngineConfigTooLarge(_) => 413,
            Self::EngineRejected { .. } => 422,
            Self::RateLimited(_) => 429,
            Self::Storage(_) => 500,
            Self::Upstream(_) | Self::TunnelsUnavailable(_) | Self::OutcomeUnknown(_) => 502,
            Self::ScannerUnavailable(_) | Self::EngineUnavailable(_) => 503,
            Self::EngineStartTimeout(_) => 504,
        }
    }
}
