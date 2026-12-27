//! Отказы Cloudflare API и разбор ответа о лицензии.

use super::*;

/// Предупреждения при переносе лицензии WARP+ на новый туннель.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum LicenseWarning {
    DeviceLimit,
    InvalidKey,
    NotApplied,
    Unverified,
    FreeTier,
    NoKey,
}

/// Ошибка обращения к Cloudflare WARP API (HTTP, транспорт `awgm-fetch` или разбор ответа).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CloudflareApiError {
    Http {
        status: u16,
        cf_code: i32,
        cf_message: String,
        is_license_request: bool,
    },
    Transport {
        message: String,
        retryable: bool,
        ambiguous: bool,
        cancelled: bool,
    },
    Parse(String),
}

impl CloudflareApiError {
    pub fn from_response(status: u16, raw_body: &[u8], is_license_request: bool) -> Self {
        let (cf_code, cf_message) = parse_cf_api_error(raw_body);
        Self::Http {
            status,
            cf_code,
            cf_message,
            is_license_request,
        }
    }

    pub fn from_fetch_error(err: FetchError) -> Self {
        Self::Transport {
            retryable: err.is_retryable(),
            ambiguous: err.is_ambiguous(),
            cancelled: matches!(err, FetchError::Cancelled),
            message: err.message().to_owned(),
        }
    }

    pub fn is_not_found(&self) -> bool {
        matches!(self, Self::Http { status: 404, .. })
    }

    pub fn is_cancelled(&self) -> bool {
        matches!(self, Self::Transport { cancelled: true, .. })
    }

    /// Могла ли удалённая мутация (`PATCH`) уже примениться на сервере до этой ошибки.
    pub fn is_ambiguous_mutation(&self) -> bool {
        match self {
            Self::Transport { ambiguous, .. } => *ambiguous,
            Self::Http { status, .. } => *status >= 500,
            Self::Parse(_) => true,
        }
    }

    pub fn is_applicable_license_status(&self) -> bool {
        matches!(
            self,
            Self::Http {
                status,
                is_license_request: true,
                ..
            } if (400..500).contains(status) && *status != 429
        )
    }

    pub fn is_permanent_license_error(&self) -> bool {
        match self {
            Self::Http {
                cf_code,
                cf_message,
                ..
            } if self.is_applicable_license_status() => {
                is_license_device_limit_error(*cf_code, cf_message)
                    || is_invalid_license_error(*cf_code, cf_message)
            }
            _ => false,
        }
    }

    /// Допустим ли переход на запасной хост Cloudflare (`api.cloudflareclient.com`):
    /// сеть/TLS, 403 (кроме явной ошибки лицензии), 429, 5xx.
    pub fn should_retry_fallback(&self) -> bool {
        match self {
            Self::Transport { retryable, .. } => *retryable,
            Self::Parse(_) => false,
            Self::Http { status, .. } => {
                if *status == 403 && self.is_permanent_license_error() {
                    return false;
                }
                *status == 403 || *status == 429 || *status >= 500
            }
        }
    }

    pub fn short_reason(&self) -> String {
        match self {
            Self::Http { status, .. } => format!("HTTP {status}"),
            Self::Transport { message, .. } | Self::Parse(message) => message.clone(),
        }
    }

    pub fn to_domain_error(&self) -> FreeVpnError {
        match self {
            Self::Transport { message, .. } => FreeVpnError::Upstream(message.clone()),
            Self::Parse(message) => FreeVpnError::Upstream(message.clone()),
            Self::Http { status: 429, .. } => FreeVpnError::RateLimited(
                "превышен лимит запросов Cloudflare API (HTTP 429)".to_owned(),
            ),
            Self::Http {
                status,
                cf_code,
                cf_message,
                ..
            } => {
                if self.is_applicable_license_status() {
                    if is_license_device_limit_error(*cf_code, cf_message) {
                        return FreeVpnError::LicenseDeviceLimit(format!(
                            "достигнут лимит устройств по ключу WARP+ (максимум 5) (HTTP {status})"
                        ));
                    }
                    if is_invalid_license_error(*cf_code, cf_message) {
                        return FreeVpnError::InvalidLicense(format!(
                            "неверный ключ лицензии WARP+ (HTTP {status})"
                        ));
                    }
                }
                if *cf_code != 0 {
                    FreeVpnError::Upstream(format!(
                        "Cloudflare API: HTTP {status} (код {cf_code})"
                    ))
                } else {
                    FreeVpnError::Upstream(format!("Cloudflare API: HTTP {status}"))
                }
            }
        }
    }

    pub fn license_warning(&self) -> LicenseWarning {
        if let Self::Http {
            cf_code,
            cf_message,
            ..
        } = self
            && self.is_applicable_license_status()
        {
            if is_license_device_limit_error(*cf_code, cf_message) {
                return LicenseWarning::DeviceLimit;
            }
            if is_invalid_license_error(*cf_code, cf_message) {
                return LicenseWarning::InvalidKey;
            }
        }
        LicenseWarning::NotApplied
    }
}

pub fn parse_cf_api_error(raw: &[u8]) -> (i32, String) {
    #[derive(Deserialize)]
    struct Item {
        #[serde(default)]
        code: i32,
        #[serde(default)]
        message: String,
    }
    #[derive(Deserialize)]
    struct Env {
        #[serde(default)]
        errors: Vec<Item>,
    }
    match serde_json::from_slice::<Env>(raw) {
        Ok(env) if !env.errors.is_empty() => {
            (env.errors[0].code, env.errors[0].message.trim().to_owned())
        }
        _ => (0, String::new()),
    }
}

pub fn is_license_device_limit_error(code: i32, msg: &str) -> bool {
    if code == 1014 {
        return true;
    }
    let low = msg.to_ascii_lowercase();
    (low.contains("too many") && low.contains("device"))
        || low.contains("device limit")
        || low.contains("maximum number of devices")
}

pub fn is_invalid_license_error(code: i32, msg: &str) -> bool {
    code == 1046 || msg.to_ascii_lowercase().contains("invalid license")
}

pub fn should_carry_license(primary: Option<&WarpAccount>) -> bool {
    let Some(primary) = primary else {
        return false;
    };
    if primary.license.trim().is_empty() {
        return false;
    }
    if primary.warp_plus || primary.license_unverified || primary.imported {
        return true;
    }
    !primary.account_type.trim().eq_ignore_ascii_case("free")
}

/// Двухфазная фиксация тарифа: только подтверждённый `GET /account` снимает `license_unverified`.
pub fn apply_license_meta(
    account: &mut WarpAccount,
    license: &str,
    get_meta: Option<&AccountMeta>,
) {
    account.license = license.trim().to_owned();
    if let Some(gm) = get_meta
        && let Some(plus) = gm.definite_tier()
    {
        account.account_type = gm.account_type.clone();
        account.warp_plus = plus;
        account.license_unverified = false;
        return;
    }
    account.account_type.clear();
    account.warp_plus = false;
    account.license_unverified = true;
}
