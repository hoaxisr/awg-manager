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

    /// Не разобран файл импорта; номер (с 1) уходит в `details` ответа.
    #[error("конфиг {conf}: {message}")]
    BadConf { conf: usize, message: String },

    #[error("{0}")]
    IncompatibleProtocol(String),

    #[error("{0}")]
    InvalidLicense(String),

    #[error("{0}")]
    NotOwned(String),

    /// Туннеля, с которым просили работать, у ядра нет.
    #[error("{0}")]
    TunnelGone(String),

    /// Ядро отвергло запись туннеля (4xx) — она точно не применена. Текст ядра.
    #[error("{0}")]
    RouterRefused(String),

    #[error("{0}")]
    NoAccount(String),

    /// Ключ занят туннелями `tunnels` (имена) — они уходят в `details` ответа.
    #[error("{message}")]
    KeyInUse {
        message: String,
        tunnels: Vec<String>,
    },

    /// Адрес занят; чем, если известно, — в `tunnels` (имена), они уходят в `details` ответа.
    #[error("{message}")]
    AddressInUse {
        message: String,
        tunnels: Vec<String>,
    },

    #[error("{0}")]
    TokenRequired(String),

    #[error("{0}")]
    LicenseDeviceLimit(String),

    #[error("{0}")]
    Conflict(String),

    /// Туннелем уже управляет модуль `holder` — он уходит в `details` ответа.
    #[error("{message}")]
    Held { message: String, holder: String },

    #[error("{0}")]
    ScannerBusy(String),

    #[error("{0}")]
    RunIdMismatch(String),

    #[error("{0}")]
    NoWorkingAttempt(String),

    /// Туннель работает, а сервера заметно быстрее нынешнего нет (B88).
    #[error("{0}")]
    NoFaster(String),

    #[error("{0}")]
    ScannerUnavailable(String),

    /// Задержку до серверов ProtonVPN (B83) или до нынешнего сервера туннеля (B88) мерить нечем, негде либо ответа нет.
    #[error("{0}")]
    PingFailed(String),

    /// Подключения, выбранного для поиска, нет или оно не работает (B40).
    #[error("{0}")]
    ScanRouteUnavailable(String),

    #[error("{0}")]
    RateLimited(String),

    #[error("{0}")]
    Upstream(String),

    /// Proton ограничил запросы (HTTP 429). У отказов Proton свои коды: по общим страница называет Cloudflare.
    #[error("{0}")]
    ProtonRateLimited(String),

    /// API Proton не ответил или отказал.
    #[error("{0}")]
    ProtonUpstream(String),

    /// Под именем API Proton отвечает не он, либо соединение с ним рвут по дороге (B84).
    #[error("{0}")]
    ProtonSpoofed(String),

    #[error("{0}")]
    TunnelsUnavailable(String),

    /// Ядро не подтвердило ни запись туннеля, ни его нынешнее состояние. Текст — для пользователя,
    /// подробности уходят в журнал.
    #[error("{0}")]
    OutcomeUnknown(String),

    /// Ядро не подняло туннель (`state: error`) — текст его, либо не применило запись в срок.
    #[error("{0}")]
    TunnelError(String),

    /// Туннель записан, но ни с одним из найденных серверов связи нет.
    #[error("{0}")]
    NotConnected(String),

    /// Cloudflare не принимает ключ туннеля, а новый получить не удалось (B68).
    #[error("{0}")]
    KeyNotRenewed(String),

    #[error("{0}")]
    Storage(String),

    #[error("{0}")]
    ProtonNoSession(String),

    #[error("{0}")]
    ProtonKeyExpired(String),
}

impl FreeVpnError {
    /// Доменный код ошибки формата `freevpn.<snake_case>`.
    pub fn code(&self) -> &'static str {
        match self {
            Self::InvalidInput(_) | Self::BadConf { .. } => "freevpn.invalid_input",
            Self::IncompatibleProtocol(_) => "freevpn.incompatible_protocol",
            Self::InvalidLicense(_) => "freevpn.invalid_license",
            Self::NotOwned(_) => "freevpn.not_owned",
            Self::TunnelGone(_) => "freevpn.tunnel_gone",
            Self::RouterRefused(_) => "freevpn.router_refused",
            Self::NoAccount(_) => "freevpn.no_account",
            Self::KeyInUse { .. } => "freevpn.key_in_use",
            Self::AddressInUse { .. } => "freevpn.address_in_use",
            Self::TokenRequired(_) => "freevpn.token_required",
            Self::LicenseDeviceLimit(_) => "freevpn.license_device_limit",
            Self::Conflict(_) | Self::Held { .. } => "freevpn.conflict",
            Self::ScannerBusy(_) => "freevpn.scanner_busy",
            Self::RunIdMismatch(_) => "freevpn.run_id_mismatch",
            Self::NoWorkingAttempt(_) => "freevpn.no_working_attempt",
            Self::NoFaster(_) => "freevpn.no_faster_server",
            Self::ScannerUnavailable(_) => "freevpn.scanner_unavailable",
            Self::PingFailed(_) => "freevpn.ping_failed",
            Self::ScanRouteUnavailable(_) => "freevpn.scan_route_unavailable",
            Self::RateLimited(_) => "freevpn.rate_limited",
            Self::Upstream(_) => "freevpn.upstream_error",
            Self::ProtonRateLimited(_) => "freevpn.proton_rate_limited",
            Self::ProtonUpstream(_) => "freevpn.proton_upstream_error",
            Self::ProtonSpoofed(_) => "freevpn.proton_spoofed",
            Self::TunnelsUnavailable(_) => "freevpn.tunnels_unavailable",
            Self::OutcomeUnknown(_) => "freevpn.outcome_unknown",
            Self::TunnelError(_) => "freevpn.tunnel_error",
            Self::NotConnected(_) => "freevpn.not_connected",
            Self::KeyNotRenewed(_) => "freevpn.key_not_renewed",
            Self::Storage(_) => "freevpn.storage_error",
            Self::ProtonNoSession(_) => "freevpn.proton_no_session",
            Self::ProtonKeyExpired(_) => "freevpn.proton_key_expired",
        }
    }

    /// HTTP-статус ответа по таблице `BEHAVIOR.md`.
    pub fn http_status(&self) -> u16 {
        match self {
            Self::InvalidInput(_)
            | Self::BadConf { .. }
            | Self::IncompatibleProtocol(_)
            | Self::InvalidLicense(_)
            | Self::RouterRefused(_) => 400,
            Self::NotOwned(_) => 403,
            Self::TunnelGone(_) => 404,
            Self::NoAccount(_)
            | Self::KeyInUse { .. }
            | Self::AddressInUse { .. }
            | Self::TokenRequired(_)
            | Self::LicenseDeviceLimit(_)
            | Self::Conflict(_)
            | Self::Held { .. }
            | Self::ScannerBusy(_)
            | Self::RunIdMismatch(_)
            | Self::NoWorkingAttempt(_)
            | Self::NoFaster(_)
            | Self::ScanRouteUnavailable(_)
            | Self::ProtonNoSession(_)
            | Self::ProtonKeyExpired(_) => 409,
            Self::RateLimited(_) | Self::ProtonRateLimited(_) => 429,
            Self::Storage(_) => 500,
            Self::Upstream(_)
            | Self::ProtonUpstream(_)
            | Self::ProtonSpoofed(_)
            | Self::TunnelsUnavailable(_)
            | Self::OutcomeUnknown(_)
            | Self::TunnelError(_)
            | Self::NotConnected(_)
            | Self::KeyNotRenewed(_) => 502,
            Self::ScannerUnavailable(_) | Self::PingFailed(_) => 503,
        }
    }
}
