//! Чистая валидация параметров мастера настройки `telegram`, профили CDN,
//! read-only предварительная проверка портов через `/proc` (`B96`)
//! и классификация проверок `preflight`/`verify` без сетевых вызовов и без связи с `servers`.
//!
//! Покрывает пункты `B94`, `B95`, `B96`, `B97`, `B104`, `B105`, `B112`.

use std::collections::{BTreeMap, HashMap};
use std::net::IpAddr;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::address::{
    AddressError, KeenDnsPolicyContext, PolicySeverity, evaluate_direct_host_policy,
    validate_direct_host, validate_public_hostnames, validate_tls_domain,
};
use crate::config::{CarrierMode, ConfigError, Scenario, TelegramConfig, parse_strict_json};
use crate::egress::{
    EgressError, ResolvedEgress, TunnelSnapshot, is_firc_router_egress,
    is_internal_or_unsafe_egress_name, is_legacy_egress, is_valid_upstream_device_name,
    resolve_egress,
};
use crate::ports::{
    DEFAULT_ADMIN_PORT, DEFAULT_DIRECT_PORT, DEFAULT_ENDPOINT_LISTEN_PORT, DEFAULT_LISTEN_PORT,
    DEFAULT_RAW_PORT, PortError, PortPolicy, validate_direct_port,
};
use crate::procport::{PortOccupancy, ProcPortProbe, SocketProto, parse_listen_host_port};
use crate::wan_firewall::DirectWanFirewallState;

/// Максимальный размер тела запроса мастера (`64 KiB`, `B112`).
pub const MAX_WIZARD_BODY_BYTES: usize = 64 * 1024;

/// Поддерживаемые идентификаторы CDN-профилей мастера (`B94`, `B95`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum CdnProfileId {
    /// Прямое подключение без проксирующего CDN.
    Direct,
    /// CDN GET-only.
    CdnGet,
    /// CDN WebSocket.
    CdnWs,
    /// CDN Full / HTTP/2.
    CdnFull,
}

impl CdnProfileId {
    /// Строковое имя профиля.
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Direct => "direct",
            Self::CdnGet => "cdn_get",
            Self::CdnWs => "cdn_ws",
            Self::CdnFull => "cdn_full",
        }
    }
}

/// Описание CDN-профиля для справочника мастера (`B94`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CdnProfile {
    pub id: CdnProfileId,
    pub name: &'static str,
    pub description: &'static str,
    pub capabilities: &'static [&'static str],
    pub instructions: &'static str,
    pub proxied: bool,
    pub recommended: bool,
}

/// Возвращает полный список CDN-профилей мастера для модуля `telegram` (`B94`).
pub fn list_cdn_profiles() -> Vec<CdnProfile> {
    vec![
        CdnProfile {
            id: CdnProfileId::Direct,
            name: "Прямое подключение (Direct / Port Forward)",
            description: "Прямой доступ к роутеру по белому IP или DDNS (без промежуточных CDN-прокси). Минимальная задержка.",
            capabilities: &["direct", "get_post", "websocket"],
            instructions: "Настройте проброс портов на роутере. В DNS укажите A-запись без проксирования (DNS only / серый значок).",
            proxied: false,
            recommended: false,
        },
        CdnProfile {
            id: CdnProfileId::CdnGet,
            name: "CDN GET-only (CDN с агрессивным кешированием)",
            description: "Совместимо с бесплатными тарифами CDN, где разрешён только HTTP GET или POST блокируется.",
            capabilities: &["get_only"],
            instructions: "В панели CDN создайте DNS-запись (проксированную / включён режим CDN). Отключите кеширование для рабочего пути или создайте правило Cache Bypass.",
            proxied: true,
            recommended: true,
        },
        CdnProfile {
            id: CdnProfileId::CdnWs,
            name: "CDN WebSocket (Стандартные CDN с поддержкой WS)",
            description: "Широкая совместимость со всеми CDN провайдерами, поддерживающими туннелирование WebSocket.",
            capabilities: &["websocket", "get_post"],
            instructions: "В настройках CDN включите поддержку WebSockets.",
            proxied: true,
            recommended: false,
        },
        CdnProfile {
            id: CdnProfileId::CdnFull,
            name: "CDN Full / Advanced (XHTTP Streaming / HTTP/2)",
            description: "Максимальная скорость и низкий оверхед при наличии CDN с поддержкой HTTP/2, gRPC или потокового XHTTP.",
            capabilities: &["direct", "get_only", "get_post", "websocket", "xhttp_streaming"],
            instructions: "В настройках CDN включите поддержку HTTP/2 или gRPC, а также отключите буферизацию ответов.",
            proxied: true,
            recommended: false,
        },
    ]
}

/// Ищет CDN-профиль мастера по строковому идентификатору (`B94`).
pub fn get_cdn_profile(id: &str) -> Option<CdnProfile> {
    list_cdn_profiles()
        .into_iter()
        .find(|p| p.id.as_str() == id)
}

/// DNS-запись, рассчитываемая мастером по CDN-профилю (`B94`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DnsRecordSuggestion {
    /// `"A"`, `"AAAA"` или `"CNAME"`.
    pub record_type: &'static str,
    /// Имя домена.
    pub name: String,
    /// Целевой IP или хост.
    pub content: String,
    /// Признак проксирования через CDN.
    pub proxied: bool,
    /// TTL записи (`1` — Auto).
    pub ttl: u32,
    /// Пояснение для пользователя.
    pub note: &'static str,
}

/// Рассчитывает рекомендуемую DNS-запись для домена и цели origin (`B94`).
pub fn suggest_dns_record(
    profile: CdnProfileId,
    domain: &str,
    origin_target: &str,
) -> Result<DnsRecordSuggestion, WizardError> {
    let domain = domain.trim();
    let origin = origin_target.trim();
    if domain.is_empty() {
        return Err(WizardError::MissingField { field: "domain" });
    }
    if origin.is_empty() {
        return Err(WizardError::MissingField {
            field: "originTarget",
        });
    }
    let proxied = profile != CdnProfileId::Direct;
    let (record_type, note) = match origin.parse::<IpAddr>() {
        Ok(ip) => {
            let is_ipv4 = match ip {
                IpAddr::V4(_) => true,
                IpAddr::V6(v6) => v6.to_ipv4_mapped().is_some(),
            };
            let rec_type = if is_ipv4 { "A" } else { "AAAA" };
            let rec_note = if proxied {
                "Проксированная запись через CDN"
            } else {
                "Прямая запись без проксирования CDN (DNS-only)"
            };
            (rec_type, rec_note)
        }
        Err(_) => {
            let rec_note = if proxied {
                "Проксированная CNAME запись через CDN"
            } else {
                "Прямая CNAME запись без проксирования CDN (DNS-only)"
            };
            ("CNAME", rec_note)
        }
    };
    Ok(DnsRecordSuggestion {
        record_type,
        name: domain.to_owned(),
        content: origin.to_owned(),
        proxied,
        ttl: 1,
        note,
    })
}

/// Проверяет и нормализует короткую метку поддомена 4-го уровня KeenDNS (`[a-z0-9]`, дефисы внутри, длина `1..=63`).
pub fn validate_keendns_label(raw: &str) -> Result<String, WizardError> {
    let label = raw.trim().to_ascii_lowercase();
    if label.is_empty()
        || label.len() > 63
        || label.starts_with('-')
        || label.ends_with('-')
        || !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
    {
        return Err(WizardError::InvalidKeenDnsLabel {
            label: raw.trim().to_owned(),
        });
    }
    Ok(label)
}

/// Ошибка валидации запроса мастера (`B95`, `B112`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum WizardError {
    /// Превышен лимит тела запроса мастера (`64 KiB`, `B112`).
    #[error("размер тела запроса превышает предел 64 KiB")]
    BodyTooLarge,
    /// Ошибка строгого разбора JSON (`B112`).
    #[error(transparent)]
    InvalidJson(#[from] ConfigError),
    /// Отсутствует обязательное поле.
    #[error("обязательное поле '{field}' не задано")]
    MissingField { field: &'static str },
    /// В сценарии `direct_fake_tls` запрещена публикация KeenDNS (`B95`).
    #[error("домен KeenDNS поддерживает только HTTP/HTTPS (Web Proxy) и не используется для direct_fake_tls")]
    KeenDnsForbiddenForDirectOnly,
    /// Некорректная короткая метка поддомена KeenDNS (`B95`).
    #[error("некорректная метка KeenDNS '{label}' (ожидается одиночная DNS-метка a-z, 0-9, дефис, 1..63)")]
    InvalidKeenDnsLabel { label: String },
    /// Несовместимый профиль CDN со сценарием или способом подключения (`B95`).
    #[error("профиль CDN несовместим с выбранным сценарием или способом подключения: {reason}")]
    IncompatibleCdnProfile { reason: &'static str },
    /// Ошибка проверки адреса (`B95`).
    #[error(transparent)]
    Address(#[from] AddressError),
    /// Ошибка проверки порта или коллизии портов (`B95`).
    #[error(transparent)]
    Port(#[from] PortError),
    /// Ошибка разрешения исходящего канала (`B37`, `B95`).
    #[error(transparent)]
    Egress(#[from] EgressError),
    /// План мастера не найден (`B99`).
    #[error("план мастера не найден")]
    PlanNotFound,
    /// Срок действия плана мастера истёк (`B99`).
    #[error("срок действия плана мастера истёк")]
    PlanExpired,
    /// План мастера уже использован (`B99`).
    #[error("план мастера уже использован")]
    PlanAlreadyUsed,
    /// План мастера зарезервирован другим заданием (`B99`).
    #[error("план мастера уже зарезервирован заданием '{job_id}'")]
    PlanReservedByOther { job_id: String },
    /// Попытка фиксации незарезервированного плана (`B99`).
    #[error("план мастера должен быть зарезервирован перед фиксацией")]
    PlanNotReserved,
    /// Задание мастера не найдено (`B101`).
    #[error("задание мастера не найдено")]
    JobNotFound,
    /// Отмена задания отклонена после точки невозврата или в терминальной фазе (`B102`).
    #[error("отмена задания невозможна в фазе {phase:?}")]
    CannotCancel { phase: TelegramJobPhase },
}

/// Входной запрос мастера для модуля `telegram` (`B95`, `B112`).
///
/// По решению 5 (`BEHAVIOR.md`) мастер модуля обслуживает только `telegram`
/// без режима `both`, без `disable_other_service` и без ссылок на VLESS.
#[derive(Debug, Clone, Default, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct WizardDesiredRequest {
    /// Сценарий (`dual` по умолчанию).
    #[serde(default)]
    pub scenario: Scenario,
    /// Прямой адрес MTProto (IP или FQDN).
    #[serde(default)]
    pub direct_host: String,
    /// Прямой TCP-порт MTProto (`0` → `8443`).
    #[serde(default)]
    pub direct_port: u16,
    /// Домен маскировки Fake-TLS SNI.
    #[serde(default)]
    pub tls_domain: String,
    /// Локальный порт веб-прокси (`0` → `8085`).
    #[serde(default)]
    pub listen_port: u16,
    /// Публичный домен или список доменов через запятую.
    #[serde(default)]
    pub public_domain: String,
    /// Способ подключения (`"direct"` или `"cdn"`).
    #[serde(default)]
    pub connection_way: String,
    /// Профиль CDN.
    #[serde(default)]
    pub cdn_profile: Option<CdnProfileId>,
    /// Способ передачи веб-прокси.
    #[serde(default)]
    pub carrier_mode: Option<CarrierMode>,
    /// Идентификатор исходящего канала (`""` или `"direct"` — прямой WAN).
    #[serde(default)]
    pub upstream_device: String,
    /// Метка KeenDNS (передаётся ядру только для `cdn_http`/`dual`, запрещена для `direct_fake_tls`).
    #[serde(default)]
    pub keendns_label: String,
    /// Режим KeenDNS (`"manual"`, `"auto"` и т. п.).
    #[serde(default)]
    pub keendns_mode: String,
}

impl WizardDesiredRequest {
    /// Разбирает запрос мастера с проверкой лимита `64 KiB` и запретом неизвестных полей (`B112`).
    pub fn from_strict_json(raw: &str) -> Result<Self, WizardError> {
        if raw.len() > MAX_WIZARD_BODY_BYTES {
            return Err(WizardError::BodyTooLarge);
        }
        Ok(parse_strict_json(raw)?)
    }
}

/// Нормализованная желаемая конфигурация мастера без секретов (`B95`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DesiredTelegramConfig {
    pub scenario: Scenario,
    pub direct_host: String,
    pub direct_port: u16,
    pub tls_domain: String,
    pub listen_port: u16,
    pub public_hostnames: Vec<String>,
    pub connection_way: String,
    pub cdn_profile: Option<CdnProfileId>,
    pub carrier_mode: CarrierMode,
    pub egress: ResolvedEgress,
    pub keendns_label: String,
    pub opens_direct_wan: bool,
}

/// Проверяет и нормализует желаемую конфигурацию мастера для модуля `telegram` (`B95`).
pub fn validate_wizard_desired(
    req: &WizardDesiredRequest,
    port_policy: &PortPolicy,
    tunnels: &[TunnelSnapshot],
) -> Result<DesiredTelegramConfig, WizardError> {
    let scenario = req.scenario;
    let direct_enabled = scenario.includes_direct();
    let web_enabled = scenario.includes_web();

    let mut connection_way = req.connection_way.trim().to_ascii_lowercase();
    let kd_mode = req.keendns_mode.trim().to_ascii_lowercase();
    let mut keendns_label = req.keendns_label.trim().to_ascii_lowercase();

    if scenario == Scenario::DirectFakeTls {
        if !keendns_label.is_empty() || (!kd_mode.is_empty() && kd_mode != "manual") {
            return Err(WizardError::KeenDnsForbiddenForDirectOnly);
        }
        connection_way = "direct".to_owned();
        keendns_label.clear();
    } else if !keendns_label.is_empty() {
        keendns_label = validate_keendns_label(&keendns_label)?;
    }

    let direct_port = if req.direct_port == 0 {
        DEFAULT_DIRECT_PORT
    } else {
        req.direct_port
    };
    if direct_enabled {
        validate_direct_port(direct_port, port_policy)?;
    }

    let listen_port = if req.listen_port == 0 {
        DEFAULT_LISTEN_PORT
    } else {
        req.listen_port
    };

    if web_enabled
        && matches!(
            listen_port,
            DEFAULT_ENDPOINT_LISTEN_PORT | DEFAULT_ADMIN_PORT | DEFAULT_RAW_PORT
        )
    {
        return Err(WizardError::Port(PortError::Reserved {
            port: listen_port,
            owner: "внутренний компонент Telegram Web Proxy".to_owned(),
        }));
    }
    if direct_enabled
        && matches!(
            direct_port,
            DEFAULT_ENDPOINT_LISTEN_PORT | DEFAULT_ADMIN_PORT | DEFAULT_RAW_PORT
        )
    {
        return Err(WizardError::Port(PortError::Reserved {
            port: direct_port,
            owner: "внутренний компонент Telegram".to_owned(),
        }));
    }
    if web_enabled && direct_enabled && listen_port == direct_port {
        return Err(WizardError::Port(PortError::Conflict {
            port: listen_port,
            first: "Telegram Web Proxy".to_owned(),
            second: "MTProto Direct".to_owned(),
        }));
    }

    let direct_host = req.direct_host.trim().to_owned();
    if direct_enabled {
        if direct_host.is_empty() {
            return Err(WizardError::MissingField {
                field: "directHost",
            });
        }
        validate_direct_host(&direct_host)?;
    }

    let public_hostnames = if web_enabled {
        if req.public_domain.trim().is_empty() {
            return Err(WizardError::MissingField {
                field: "publicDomain",
            });
        }
        validate_public_hostnames(&req.public_domain)?
    } else {
        Vec::new()
    };

    let tls_domain = if direct_enabled {
        if req.tls_domain.trim().is_empty() {
            return Err(WizardError::MissingField { field: "tlsDomain" });
        }
        validate_tls_domain(&req.tls_domain)?
    } else {
        String::new()
    };

    if let Some(profile) = req.cdn_profile {
        if scenario == Scenario::DirectFakeTls && profile != CdnProfileId::Direct {
            return Err(WizardError::IncompatibleCdnProfile {
                reason: "для сценария direct_fake_tls допустим только профиль direct",
            });
        }
        if web_enabled && connection_way == "cdn" && profile == CdnProfileId::Direct {
            return Err(WizardError::IncompatibleCdnProfile {
                reason: "способ подключения cdn требует проксирующий профиль (cdn_get, cdn_ws или cdn_full)",
            });
        }
    }

    // #1443: cdn_ws → websocket; прямой способ/профиль без явного режима или с https-lanes → websocket-lanes.
    let carrier_mode = if req.cdn_profile == Some(CdnProfileId::CdnWs) {
        CarrierMode::WebSocket
    } else if (connection_way == "direct" || req.cdn_profile == Some(CdnProfileId::Direct))
        && matches!(req.carrier_mode, None | Some(CarrierMode::HttpsLanes))
    {
        CarrierMode::WebSocketLanes
    } else {
        req.carrier_mode.unwrap_or(CarrierMode::WebSocket)
    };

    let egress = resolve_egress(&req.upstream_device, tunnels)?;
    let opens_direct_wan = direct_enabled && !direct_host.is_empty();

    Ok(DesiredTelegramConfig {
        scenario,
        direct_host,
        direct_port,
        tls_domain,
        listen_port,
        public_hostnames,
        connection_way,
        cdn_profile: req.cdn_profile,
        carrier_mode,
        egress,
        keendns_label,
        opens_direct_wan,
    })
}

/// Статус отдельной проверки `preflight`/`verify` (`B96`, `B97`, `B104`, `B105`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum VerificationStatus {
    /// Проверка пройдена.
    Ok,
    /// Проверка не применима в текущей конфигурации/среде.
    NotApplicable,
    /// Есть предупреждение (не блокирует работу).
    Warning,
    /// Критическая блокирующая проблема.
    Blocked,
}

/// Запись проверки `preflight`/`verify` без секретов (`B97`, `B104`, `B105`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct VerificationCheck {
    pub id: String,
    pub status: VerificationStatus,
    pub message: String,
}

/// Вычисляет итоговый статус отчёта проверок по приоритету `Blocked > Warning > Ok` (`B105`).
pub fn overall_verification_status(checks: &[VerificationCheck]) -> VerificationStatus {
    let mut has_warning = false;
    for chk in checks {
        match chk.status {
            VerificationStatus::Blocked => return VerificationStatus::Blocked,
            VerificationStatus::Warning => has_warning = true,
            VerificationStatus::Ok | VerificationStatus::NotApplicable => {}
        }
    }
    if has_warning {
        VerificationStatus::Warning
    } else {
        VerificationStatus::Ok
    }
}

/// Формирует проверку `port_direct_wan` на этапе `preflight` (`B97`).
///
/// Явно сообщает, будет ли открыт прямой TCP-порт на WAN, и предупреждает при
/// отсутствии `direct_host` или недопустимом порте.
pub fn evaluate_direct_wan_preflight_check(
    scenario: Scenario,
    direct_host: &str,
    direct_port: u16,
    port_policy: &PortPolicy,
) -> VerificationCheck {
    if !scenario.includes_direct() {
        return VerificationCheck {
            id: "port_direct_wan".to_owned(),
            status: VerificationStatus::NotApplicable,
            message: "прямой MTProto отключён в выбранном сценарии, WAN-порт не открывается"
                .to_owned(),
        };
    }
    if direct_host.trim().is_empty() {
        return VerificationCheck {
            id: "port_direct_wan".to_owned(),
            status: VerificationStatus::Warning,
            message: format!(
                "TCP-порт {direct_port} на WAN не будет открыт: прямой адрес не задан (доступ только из LAN)"
            ),
        };
    }
    if let Err(err) = validate_direct_port(direct_port, port_policy) {
        return VerificationCheck {
            id: "port_direct_wan".to_owned(),
            status: VerificationStatus::Warning,
            message: format!("прямой порт {direct_port} на WAN открыть нельзя: {err}"),
        };
    }
    VerificationCheck {
        id: "port_direct_wan".to_owned(),
        status: VerificationStatus::Ok,
        message: format!(
            "TCP-порт {direct_port} будет открыт на WAN-файрволе роутера для прямого MTProto"
        ),
    }
}

/// Формирует проверку состояния WAN-файрвола на этапе `verify` (`B104`).
pub fn evaluate_wan_firewall_verify_check(
    direct_host: &str,
    direct_port: u16,
    state: DirectWanFirewallState,
    last_sync_error: &str,
) -> VerificationCheck {
    if direct_host.trim().is_empty() {
        return VerificationCheck {
            id: "tg_mtproto_wan_firewall".to_owned(),
            status: VerificationStatus::NotApplicable,
            message: format!(
                "TCP-порт {direct_port} на WAN не открывается: прямой адрес не задан"
            ),
        };
    }
    match state {
        DirectWanFirewallState::Open => VerificationCheck {
            id: "tg_mtproto_wan_firewall".to_owned(),
            status: VerificationStatus::Ok,
            message: format!("TCP-порт {direct_port} открыт в WAN-файрволе роутера"),
        },
        DirectWanFirewallState::NotApplicable => VerificationCheck {
            id: "tg_mtproto_wan_firewall".to_owned(),
            status: VerificationStatus::NotApplicable,
            message: "проверка WAN-файрвола неприменима вне Keenetic".to_owned(),
        },
        DirectWanFirewallState::Unknown => {
            let mut msg = "не удалось проверить правила WAN-файрвола".to_owned();
            if !last_sync_error.trim().is_empty() {
                msg.push_str(": ");
                msg.push_str(last_sync_error.trim());
            }
            VerificationCheck {
                id: "tg_mtproto_wan_firewall".to_owned(),
                status: VerificationStatus::Warning,
                message: msg,
            }
        }
        DirectWanFirewallState::Closed => {
            let mut msg = format!("TCP-порт {direct_port} не обнаружен в правилах WAN-файрвола");
            if !last_sync_error.trim().is_empty() {
                msg.push_str(": ");
                msg.push_str(last_sync_error.trim());
            }
            VerificationCheck {
                id: "tg_mtproto_wan_firewall".to_owned(),
                status: VerificationStatus::Warning,
                message: msg,
            }
        }
    }
}

/// Преобразует наблюдения политики прямого адреса в проверки `verify` (`B97`, `B104`).
pub fn evaluate_direct_host_verify_checks(
    direct_host: &str,
    resolved_addrs: &[IpAddr],
    keendns: Option<&KeenDnsPolicyContext>,
) -> Vec<VerificationCheck> {
    evaluate_direct_host_policy(direct_host, resolved_addrs, keendns)
        .into_iter()
        .map(|f| {
            let status = match f.severity {
                PolicySeverity::Ok => VerificationStatus::Ok,
                PolicySeverity::Warning => VerificationStatus::Warning,
                PolicySeverity::Blocked => VerificationStatus::Blocked,
            };
            VerificationCheck {
                id: format!("{:?}", f.code),
                status,
                message: f.message,
            }
        })
        .collect()
}

/// Входной read-only контекст предварительной проверки мастера (`B96`, `B97`).
///
/// Не выполняет сетевых вызовов, IPC к `core.sock` и мутаций состояния:
/// все внешние сведения передаются явным снимком.
#[derive(Debug, Clone)]
pub struct WizardPreflightContext<'a> {
    /// Текущая сохранённая конфигурация модуля `telegram`.
    pub current: &'a TelegramConfig,
    /// PID текущего процесса модуля (для исключения собственного слушателя на текущем активном порту; `0` отключает исключение).
    pub own_pid: u32,
    /// Политика зарезервированных портов (`B5`, `Q9`).
    pub port_policy: &'a PortPolicy,
    /// Снимок туннелей для проверки исходящего канала (`B37`).
    pub tunnels: &'a [TunnelSnapshot],
    /// Опциональный контекст KeenDNS от ядра (`B97`, `B104`).
    pub keendns: Option<&'a KeenDnsPolicyContext>,
    /// Опционально разрешённые IP-адреса `direct_host` для проверки политики адресов (`B96`, `B104`).
    pub direct_host_addrs: &'a [IpAddr],
    /// Признак режима восстановления (`B96`; судьба флага в 3.0 остаётся открытой в `Q3`).
    pub recovery_required: bool,
    /// Причина режима восстановления (если `recovery_required == true`).
    pub recovery_reason: &'a str,
}

impl<'a> WizardPreflightContext<'a> {
    /// Создаёт базовый read-only контекст без внешних опциональных снимков.
    pub fn new(current: &'a TelegramConfig, own_pid: u32, port_policy: &'a PortPolicy) -> Self {
        Self {
            current,
            own_pid,
            port_policy,
            tunnels: &[],
            keendns: None,
            direct_host_addrs: &[],
            recovery_required: false,
            recovery_reason: "",
        }
    }
}

/// Read-only отчёт предварительной проверки мастера без секретов (`B96`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WizardPreflightReport {
    /// Можно ли переходить к планированию/применению (`overall_status != Blocked`).
    pub can_proceed: bool,
    /// Есть ли неблокирующие предупреждения (`Warning`).
    pub has_warnings: bool,
    /// Итоговый статус по приоритету `Blocked > Warning > Ok`.
    pub overall_status: VerificationStatus,
    /// Подробные результаты проверок без секретов.
    pub checks: Vec<VerificationCheck>,
}

struct PortPreflightTarget<'a> {
    check_id: &'a str,
    label: &'a str,
    host: &'a str,
    port: u16,
    allow_own_pid: bool,
}

/// Выполняет read-only предварительную проверку параметров мастера и занятости портов через `/proc` (`B96`, `B97`).
///
/// Гарантии контракта `B96`:
/// - не изменяет состояние системы и не создаёт сокетов/процессов;
/// - закрытый отказ (`Blocked`) при любой ошибке чтения `procfs`;
/// - допускает занятый порт **только** если он соответствует текущему активному порту
///   этой роли в `ctx.current` и все конфликтующие сокеты принадлежат исключительно `ctx.own_pid`;
/// - при уже невалидном `direct_port` не выполняет `/proc`-проверку прямого порта и не
///   дублирует конфликт занятости/коллизии.
pub fn evaluate_wizard_preflight<P: ProcPortProbe>(
    req: &WizardDesiredRequest,
    ctx: &WizardPreflightContext<'_>,
    probe: &P,
) -> WizardPreflightReport {
    let mut checks = Vec::new();

    if ctx.recovery_required {
        let mut message = "модуль находится в режиме восстановления (recovery_required)".to_owned();
        if !ctx.recovery_reason.trim().is_empty() {
            message.push_str(": ");
            message.push_str(ctx.recovery_reason.trim());
        }
        checks.push(VerificationCheck {
            id: "recovery_required".to_owned(),
            status: VerificationStatus::Blocked,
            message,
        });
    }

    let scenario = req.scenario;
    let direct_enabled = scenario.includes_direct();
    let web_enabled = scenario.includes_web();
    let raw_enabled = scenario.includes_raw();

    let connection_way = req.connection_way.trim().to_ascii_lowercase();
    let kd_mode = req.keendns_mode.trim().to_ascii_lowercase();
    let keendns_label = req.keendns_label.trim().to_ascii_lowercase();
    let direct_host = req.direct_host.trim();
    let direct_port = if req.direct_port == 0 {
        DEFAULT_DIRECT_PORT
    } else {
        req.direct_port
    };
    let listen_port = if req.listen_port == 0 {
        DEFAULT_LISTEN_PORT
    } else {
        req.listen_port
    };

    if scenario == Scenario::DirectFakeTls
        && (!keendns_label.is_empty() || (!kd_mode.is_empty() && kd_mode != "manual"))
    {
        checks.push(VerificationCheck {
            id: "keendns_policy".to_owned(),
            status: VerificationStatus::Blocked,
            message: WizardError::KeenDnsForbiddenForDirectOnly.to_string(),
        });
    } else if scenario != Scenario::DirectFakeTls && !keendns_label.is_empty() {
        match validate_keendns_label(&keendns_label) {
            Ok(label) => checks.push(VerificationCheck {
                id: "keendns_label".to_owned(),
                status: VerificationStatus::Ok,
                message: format!("метка KeenDNS '{label}' корректна"),
            }),
            Err(err) => checks.push(VerificationCheck {
                id: "keendns_label".to_owned(),
                status: VerificationStatus::Blocked,
                message: err.to_string(),
            }),
        }
    }

    if let Some(profile) = req.cdn_profile {
        if scenario == Scenario::DirectFakeTls && profile != CdnProfileId::Direct {
            checks.push(VerificationCheck {
                id: "cdn_profile".to_owned(),
                status: VerificationStatus::Blocked,
                message: WizardError::IncompatibleCdnProfile {
                    reason: "для сценария direct_fake_tls допустим только профиль direct",
                }
                .to_string(),
            });
        } else if web_enabled && connection_way == "cdn" && profile == CdnProfileId::Direct {
            checks.push(VerificationCheck {
                id: "cdn_profile".to_owned(),
                status: VerificationStatus::Blocked,
                message: WizardError::IncompatibleCdnProfile {
                    reason: "способ подключения cdn требует проксирующий профиль (cdn_get, cdn_ws или cdn_full)",
                }
                .to_string(),
            });
        } else {
            checks.push(VerificationCheck {
                id: "cdn_profile".to_owned(),
                status: VerificationStatus::Ok,
                message: format!("профиль CDN '{}' совместим со сценарием", profile.as_str()),
            });
        }
    }

    if web_enabled {
        if req.public_domain.trim().is_empty() {
            checks.push(VerificationCheck {
                id: "public_domain".to_owned(),
                status: VerificationStatus::Blocked,
                message: WizardError::MissingField {
                    field: "publicDomain",
                }
                .to_string(),
            });
        } else {
            match validate_public_hostnames(&req.public_domain) {
                Ok(hosts) => checks.push(VerificationCheck {
                    id: "public_domain".to_owned(),
                    status: VerificationStatus::Ok,
                    message: format!("публичные домены проверены ({})", hosts.join(", ")),
                }),
                Err(err) => checks.push(VerificationCheck {
                    id: "public_domain".to_owned(),
                    status: VerificationStatus::Blocked,
                    message: err.to_string(),
                }),
            }
        }
    }

    if direct_enabled {
        if req.tls_domain.trim().is_empty() {
            checks.push(VerificationCheck {
                id: "tls_domain".to_owned(),
                status: VerificationStatus::Blocked,
                message: WizardError::MissingField { field: "tlsDomain" }.to_string(),
            });
        } else {
            match validate_tls_domain(&req.tls_domain) {
                Ok(domain) => checks.push(VerificationCheck {
                    id: "tls_domain".to_owned(),
                    status: VerificationStatus::Ok,
                    message: format!("домен маскировки Fake-TLS '{domain}' корректен"),
                }),
                Err(err) => checks.push(VerificationCheck {
                    id: "tls_domain".to_owned(),
                    status: VerificationStatus::Blocked,
                    message: err.to_string(),
                }),
            }
        }

        if direct_host.is_empty() {
            checks.push(VerificationCheck {
                id: "direct_host".to_owned(),
                status: VerificationStatus::Blocked,
                message: WizardError::MissingField {
                    field: "directHost",
                }
                .to_string(),
            });
        } else if let Err(err) = validate_direct_host(direct_host) {
            checks.push(VerificationCheck {
                id: "direct_host".to_owned(),
                status: VerificationStatus::Blocked,
                message: err.to_string(),
            });
        } else {
            let host_checks =
                evaluate_direct_host_verify_checks(direct_host, ctx.direct_host_addrs, ctx.keendns);
            if host_checks.is_empty() {
                checks.push(VerificationCheck {
                    id: "direct_host".to_owned(),
                    status: VerificationStatus::Ok,
                    message: format!("прямой адрес '{direct_host}' прошёл проверку политики"),
                });
            } else {
                checks.extend(host_checks);
            }
        }
    }

    let trimmed_egress = req.upstream_device.trim();
    match resolve_egress(&req.upstream_device, ctx.tunnels) {
        Ok(ResolvedEgress::Direct) => checks.push(VerificationCheck {
            id: "egress".to_owned(),
            status: VerificationStatus::Ok,
            message: "исходящий канал корректен".to_owned(),
        }),
        Ok(ResolvedEgress::Interface(iface)) => checks.push(VerificationCheck {
            id: "egress".to_owned(),
            status: VerificationStatus::Ok,
            message: format!("исходящий интерфейс '{iface}' активен и готов"),
        }),
        Err(err) => {
            let is_preview_warning = matches!(
                &err,
                EgressError::TunnelDegraded { status, .. } if status == "unavailable"
            ) && !matches_any_catalog_tunnel(trimmed_egress, ctx.tunnels)
                && is_previewable_literal_iface(trimmed_egress, ctx);
            if is_preview_warning {
                checks.push(VerificationCheck {
                    id: "egress".to_owned(),
                    status: VerificationStatus::Warning,
                    message: format!(
                        "указанный исходящий интерфейс '{trimmed_egress}' не найден в каталоге туннелей (только предпросмотр; применение потребует активный туннель в каталоге)"
                    ),
                });
            } else {
                checks.push(VerificationCheck {
                    id: "egress".to_owned(),
                    status: VerificationStatus::Blocked,
                    message: err.to_string(),
                });
            }
        }
    }

    checks.push(evaluate_direct_wan_preflight_check(
        scenario,
        direct_host,
        direct_port,
        ctx.port_policy,
    ));

    let mut direct_port_invalid = false;
    if direct_enabled {
        let direct_port_err = validate_direct_port(direct_port, ctx.port_policy)
            .err()
            .or_else(|| {
                matches!(
                    direct_port,
                    DEFAULT_ENDPOINT_LISTEN_PORT | DEFAULT_ADMIN_PORT | DEFAULT_RAW_PORT
                )
                .then(|| PortError::Reserved {
                    port: direct_port,
                    owner: "внутренний компонент Telegram".to_owned(),
                })
            });

        if let Some(err) = direct_port_err {
            direct_port_invalid = true;
            // B96: при уже невалидном прямом порте проверку занятости /proc пропускаем,
            // чтобы не дублировать конфликт порта.
            checks.push(VerificationCheck {
                id: "port_direct".to_owned(),
                status: VerificationStatus::Blocked,
                message: err.to_string(),
            });
        } else {
            let allow_own_direct = ctx.current.is_direct_enabled()
                && ctx.current.effective_direct_port() == direct_port;
            checks.push(check_proc_port_occupancy(
                probe,
                PortPreflightTarget {
                    check_id: "port_direct",
                    label: "прямой TCP-порт MTProto",
                    host: "0.0.0.0",
                    port: direct_port,
                    allow_own_pid: allow_own_direct,
                },
                ctx.own_pid,
            ));
        }
    }

    let direct_web_collision =
        web_enabled && direct_enabled && !direct_port_invalid && listen_port == direct_port;
    if direct_web_collision {
        checks.push(VerificationCheck {
            id: "port_collision".to_owned(),
            status: VerificationStatus::Blocked,
            message: PortError::Conflict {
                port: listen_port,
                first: "Telegram Web Proxy".to_owned(),
                second: "MTProto Direct".to_owned(),
            }
            .to_string(),
        });
    }

    if web_enabled {
        if matches!(
            listen_port,
            DEFAULT_ENDPOINT_LISTEN_PORT | DEFAULT_ADMIN_PORT | DEFAULT_RAW_PORT
        ) {
            checks.push(VerificationCheck {
                id: "port_web_proxy".to_owned(),
                status: VerificationStatus::Blocked,
                message: PortError::Reserved {
                    port: listen_port,
                    owner: "внутренний компонент Telegram Web Proxy".to_owned(),
                }
                .to_string(),
            });
        } else if !direct_web_collision {
            let current_listen = if ctx.current.listen_port == 0 {
                DEFAULT_LISTEN_PORT
            } else {
                ctx.current.listen_port
            };
            let allow_own_web = ctx.current.is_web_enabled() && current_listen == listen_port;
            checks.push(check_proc_port_occupancy(
                probe,
                PortPreflightTarget {
                    check_id: "port_web_proxy",
                    label: "локальный TCP-порт веб-прокси",
                    host: "127.0.0.1",
                    port: listen_port,
                    allow_own_pid: allow_own_web,
                },
                ctx.own_pid,
            ));
        }

        let allow_own_backend = ctx.current.is_web_enabled()
            && current_uses_endpoint_listen_port(ctx.current, DEFAULT_ENDPOINT_LISTEN_PORT);
        checks.push(check_proc_port_occupancy(
            probe,
            PortPreflightTarget {
                check_id: "port_web_backend",
                label: "внутренний TCP-порт веб-прокси",
                host: "127.0.0.1",
                port: DEFAULT_ENDPOINT_LISTEN_PORT,
                allow_own_pid: allow_own_backend,
            },
            ctx.own_pid,
        ));
    }

    if raw_enabled {
        let allow_own_raw = ctx.current.is_raw_enabled()
            && current_raw_backend_port(ctx.current) == Some(DEFAULT_RAW_PORT);
        checks.push(check_proc_port_occupancy(
            probe,
            PortPreflightTarget {
                check_id: "port_raw_backend",
                label: "локальный TCP-порт MTProto-бэкенда",
                host: "127.0.0.1",
                port: DEFAULT_RAW_PORT,
                allow_own_pid: allow_own_raw,
            },
            ctx.own_pid,
        ));
    }

    let overall_status = overall_verification_status(&checks);
    let can_proceed = overall_status != VerificationStatus::Blocked;
    let has_warnings = checks
        .iter()
        .any(|chk| chk.status == VerificationStatus::Warning);

    WizardPreflightReport {
        can_proceed,
        has_warnings,
        overall_status,
        checks,
    }
}

/// Максимальная длина имени сетевого интерфейса ядра Linux (`IFNAMSIZ - 1`).
const MAX_LINUX_IFACE_LEN: usize = 15;

/// Проверяет, совпадает ли запрос с какой-либо записью каталога туннелей
/// (по `id`, `iface`, `kernel_iface` или короткому `system:<short>`, без учёта регистра).
fn matches_any_catalog_tunnel(query: &str, tunnels: &[TunnelSnapshot]) -> bool {
    tunnels.iter().any(|t| {
        let raw_iface = t.iface.trim();
        let is_system = t.kind.trim().eq_ignore_ascii_case("system");
        let kernel_iface = t
            .kernel_iface
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty());
        let matches_system_short = is_system
            && t.id
                .strip_prefix("system:")
                .is_some_and(|short| short.eq_ignore_ascii_case(query));
        t.id.eq_ignore_ascii_case(query)
            || (!raw_iface.is_empty() && raw_iface.eq_ignore_ascii_case(query))
            || kernel_iface.is_some_and(|k| k.eq_ignore_ascii_case(query))
            || matches_system_short
    })
}

/// Распознаёт синтаксически корректное буквальное имя Linux-интерфейса для
/// неавторизующего preview-предупреждения в `evaluate_wizard_preflight`.
///
/// Отклоняет (переводит в `Blocked`):
/// - отсутствующие идентификаторы туннелей (`system:*`, `firc:*`, `t-*`, любые имена с `:` или `-`);
/// - устаревшие/символьные алиасы (NDMS-имена в CamelCase, `wireguardN`/`proxyN`/`openvpnN`/`l2tpN`/`sstpN`,
///   а также ранее настроенные в `ctx.current.upstreams` и исчезнувшие из каталога устройства);
/// - некорректные, служебные, локальные (`lo`, `brN`) и снятые (`firc:router`, `mihomo:1099`) имена;
/// - имена короче 2 или длиннее `IFNAMSIZ - 1` (15) байт.
fn is_previewable_literal_iface(trimmed: &str, ctx: &WizardPreflightContext<'_>) -> bool {
    if !(2..=MAX_LINUX_IFACE_LEN).contains(&trimmed.len()) {
        return false;
    }
    if trimmed == "direct"
        || is_firc_router_egress(trimmed)
        || is_legacy_egress(trimmed)
        || is_internal_or_unsafe_egress_name(trimmed)
        || !is_valid_upstream_device_name(trimmed)
    {
        return false;
    }
    if ctx.current.upstreams.iter().any(|u| {
        let dev = u.device.trim();
        !dev.is_empty() && dev.eq_ignore_ascii_case(trimmed)
    }) {
        return false;
    }
    let bytes = trimmed.as_bytes();
    let (Some(&first), Some(&last)) = (bytes.first(), bytes.last()) else {
        return false;
    };
    if !first.is_ascii_lowercase() || !(last.is_ascii_lowercase() || last.is_ascii_digit()) {
        return false;
    }
    if !bytes
        .iter()
        .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'_')
    {
        return false;
    }
    !["wireguard", "proxy", "openvpn", "l2tp", "sstp"]
        .iter()
        .any(|prefix| {
            trimmed
                .strip_prefix(prefix)
                .is_some_and(|rest| rest.is_empty() || rest.bytes().all(|b| b.is_ascii_digit()))
        })
}

fn check_proc_port_occupancy<P: ProcPortProbe>(
    probe: &P,
    target: PortPreflightTarget<'_>,
    own_pid: u32,
) -> VerificationCheck {
    match probe.inspect(target.host, target.port, SocketProto::Tcp) {
        Err(err) => VerificationCheck {
            id: target.check_id.to_owned(),
            status: VerificationStatus::Blocked,
            message: format!(
                "не удалось проверить занятость {} :{} через /proc (закрытый отказ): {err}",
                target.label, target.port
            ),
        },
        Ok(occ) if !occ.open => VerificationCheck {
            id: target.check_id.to_owned(),
            status: VerificationStatus::Ok,
            message: format!("{} :{} свободен", target.label, target.port),
        },
        Ok(occ) if target.allow_own_pid && occ.is_exclusively_owned_by(own_pid) => {
            VerificationCheck {
                id: target.check_id.to_owned(),
                status: VerificationStatus::Ok,
                message: format!(
                    "{} :{} занят текущим активным процессом (PID {own_pid})",
                    target.label, target.port
                ),
            }
        }
        Ok(occ) => VerificationCheck {
            id: target.check_id.to_owned(),
            status: VerificationStatus::Blocked,
            message: format_port_occupancy_conflict(&target, &occ, own_pid),
        },
    }
}

fn format_port_occupancy_conflict(
    target: &PortPreflightTarget<'_>,
    occ: &PortOccupancy,
    own_pid: u32,
) -> String {
    if occ.owners.is_empty() {
        return format!(
            "{} :{} уже занят неизвестным процессом (владелец сокета не виден в /proc)",
            target.label, target.port
        );
    }
    if occ.is_exclusively_owned_by(own_pid) && !target.allow_own_pid {
        return format!(
            "{} :{} уже занят текущим процессом (PID {own_pid}), но не является текущим активным портом этой роли",
            target.label, target.port
        );
    }
    let owners_desc: Vec<String> = occ
        .owners
        .iter()
        .map(|owner| {
            if owner.comm.is_empty() {
                format!("PID {}", owner.pid)
            } else {
                format!("PID {} ({})", owner.pid, owner.comm)
            }
        })
        .collect();
    if !occ.unaccounted_inodes.is_empty() {
        return format!(
            "{} :{} уже занят ({}) и дополнительным сокетом без видимого владельца",
            target.label,
            target.port,
            owners_desc.join(", ")
        );
    }
    format!(
        "{} :{} уже занят другим процессом: {}",
        target.label,
        target.port,
        owners_desc.join(", ")
    )
}

fn current_raw_backend_port(cfg: &TelegramConfig) -> Option<u16> {
    let trimmed = cfg.backend.trim();
    if trimmed.is_empty() {
        return Some(DEFAULT_RAW_PORT);
    }
    parse_listen_host_port(trimmed, "127.0.0.1").map(|(_, port)| port)
}

fn current_uses_endpoint_listen_port(cfg: &TelegramConfig, port: u16) -> bool {
    if cfg.endpoints.is_empty() {
        return port == DEFAULT_ENDPOINT_LISTEN_PORT;
    }
    cfg.endpoints.iter().any(|ep| {
        if !ep.enabled || ep.external_backend {
            return false;
        }
        let ep_port = if ep.listen_port == 0 {
            DEFAULT_ENDPOINT_LISTEN_PORT
        } else {
            ep.listen_port
        };
        ep_port == port
    })
}

/// Срок действия одноразового плана мастера по умолчанию (`10 мин`, `B98`).
pub const DEFAULT_WIZARD_PLAN_TTL_SEC: u64 = 10 * 60;

/// Срок хранения завершённых заданий мастера в памяти (`1 ч`, `jobs.go:433`).
const TELEGRAM_FINISHED_JOB_TTL_SEC: u64 = 60 * 60;

/// Отдельный шаг локального плана изменений мастера Telegram без секретов (`B98`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramPlanItem {
    /// Действие (`"enable"`, `"disable"`, `"modify"`).
    pub action: String,
    /// Целевой компонент (`"mtproto_direct"`, `"wan_firewall"`, `"direct_host"`, `"web_proxy"`, `"public_domain"`, `"upstream_egress"`).
    pub target: String,
    /// Человекочитаемое описание шага.
    pub description: String,
    /// Предыдущее значение (если применимо).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub old_value: String,
    /// Новое значение (если применимо).
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub new_value: String,
}

/// Локальный план изменений мастера Telegram без секретов и без межмодульных действий (`B98`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramChangePlan {
    pub summary: String,
    pub items: Vec<TelegramPlanItem>,
    pub restart_required: bool,
    pub state_fingerprint: String,
}

/// Строит детерминированный локальный план изменений мастера Telegram (`B98`).
///
/// Шаг `wan_firewall` (`action = "enable"`) включается только при непустом `direct_host`
/// в сценарии с прямым режимом, а `action = "disable"` — только при переходе в `cdn_http`
/// с ранее открытого прямого WAN-порта.
pub fn build_telegram_change_plan(
    desired: &DesiredTelegramConfig,
    current: &TelegramConfig,
    state_fingerprint: impl Into<String>,
) -> TelegramChangePlan {
    let direct_port = if desired.direct_port == 0 {
        DEFAULT_DIRECT_PORT
    } else {
        desired.direct_port
    };
    let listen_port = if desired.listen_port == 0 {
        DEFAULT_LISTEN_PORT
    } else {
        desired.listen_port
    };

    let mut items = Vec::new();

    if desired.scenario.includes_direct() {
        items.push(TelegramPlanItem {
            action: "enable".to_owned(),
            target: "mtproto_direct".to_owned(),
            description: format!("MTProto Fake-TLS direct прокси на порту {direct_port}"),
            old_value: String::new(),
            new_value: format!(":{direct_port}"),
        });
        if !desired.direct_host.trim().is_empty() {
            items.push(TelegramPlanItem {
                action: "enable".to_owned(),
                target: "wan_firewall".to_owned(),
                description: format!(
                    "Автоматическое открытие TCP-порта {direct_port} в WAN-файрволе Keenetic для MTProto"
                ),
                old_value: String::new(),
                new_value: format!("tcp/{direct_port}"),
            });
            items.push(TelegramPlanItem {
                action: "modify".to_owned(),
                target: "direct_host".to_owned(),
                description: format!("Прямой хост подключения: {}", desired.direct_host),
                old_value: String::new(),
                new_value: desired.direct_host.clone(),
            });
        }
    }

    if desired.scenario == Scenario::CdnHttp && current.opens_direct_wan() {
        let old_port = current.effective_direct_port();
        items.push(TelegramPlanItem {
            action: "disable".to_owned(),
            target: "wan_firewall".to_owned(),
            description: format!(
                "Закрытие TCP-порта {old_port} MTProto в WAN-файрволе Keenetic"
            ),
            old_value: format!("tcp/{old_port}"),
            new_value: String::new(),
        });
    }

    if desired.scenario.includes_web() {
        items.push(TelegramPlanItem {
            action: "enable".to_owned(),
            target: "web_proxy".to_owned(),
            description: format!("Локальный веб-прокси Telegram на порту {listen_port}"),
            old_value: String::new(),
            new_value: format!("127.0.0.1:{listen_port}"),
        });
        if !desired.public_hostnames.is_empty() {
            let joined = desired.public_hostnames.join(", ");
            items.push(TelegramPlanItem {
                action: "modify".to_owned(),
                target: "public_domain".to_owned(),
                description: format!("Публичный домен веб-прокси Telegram: {joined}"),
                old_value: String::new(),
                new_value: joined,
            });
        }
    }

    let upstream_val = match &desired.egress {
        ResolvedEgress::Direct => "direct",
        ResolvedEgress::Interface(iface) => iface.as_str(),
    };
    items.push(TelegramPlanItem {
        action: "modify".to_owned(),
        target: "upstream_egress".to_owned(),
        description: format!("Маршрутизация исходящего трафика Telegram через {upstream_val}"),
        old_value: String::new(),
        new_value: upstream_val.to_owned(),
    });

    let summary = match desired.scenario {
        Scenario::DirectFakeTls => "Настройка прокси Telegram (MTProto Fake-TLS)",
        Scenario::CdnHttp => "Настройка сервера Telegram Web Proxy (Web CDN)",
        Scenario::Dual => "Настройка сервера Telegram (MTProto Fake-TLS + Web CDN)",
    };

    TelegramChangePlan {
        summary: summary.to_owned(),
        items,
        restart_required: true,
        state_fingerprint: state_fingerprint.into(),
    }
}

/// Состояние одноразового плана мастера Telegram (`B98`, `B99`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelegramPlanState {
    Available,
    Reserved,
    Consumed,
}

/// Запись одноразового плана мастера Telegram в памяти без секретов (`B98`, `B99`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TelegramPlanRecord {
    pub plan_id: String,
    pub desired: DesiredTelegramConfig,
    pub plan: TelegramChangePlan,
    pub state: TelegramPlanState,
    pub reserved_job_id: Option<String>,
    pub consumed_job_id: Option<String>,
    pub expires_at_sec: u64,
}

/// Хранилище одноразовых планов мастера Telegram с явным временем (без таймеров, `B98`, `B99`).
#[derive(Debug, Default)]
pub struct TelegramPlanStore {
    plans: BTreeMap<String, TelegramPlanRecord>,
}

impl TelegramPlanStore {
    pub fn new() -> Self {
        Self::default()
    }

    /// Сохраняет новый план и лениво удаляет просроченные незарезервированные планы (`B98`).
    pub fn save_plan(
        &mut self,
        plan_id: impl Into<String>,
        desired: DesiredTelegramConfig,
        plan: TelegramChangePlan,
        now_sec: u64,
        ttl_sec: u64,
    ) -> TelegramPlanRecord {
        self.prune_expired(now_sec);
        let ttl = if ttl_sec == 0 {
            DEFAULT_WIZARD_PLAN_TTL_SEC
        } else {
            ttl_sec
        };
        let rec = TelegramPlanRecord {
            plan_id: plan_id.into(),
            desired,
            plan,
            state: TelegramPlanState::Available,
            reserved_job_id: None,
            consumed_job_id: None,
            expires_at_sec: now_sec.saturating_add(ttl),
        };
        self.plans.insert(rec.plan_id.clone(), rec.clone());
        rec
    }

    /// Возвращает актуальный план с проверкой истечения срока (`B98`, `B99`).
    pub fn get_plan(
        &self,
        plan_id: &str,
        now_sec: u64,
    ) -> Result<&TelegramPlanRecord, WizardError> {
        let rec = self.plans.get(plan_id).ok_or(WizardError::PlanNotFound)?;
        if now_sec > rec.expires_at_sec {
            return Err(WizardError::PlanExpired);
        }
        Ok(rec)
    }

    /// Атомарно резервирует доступный план за заданием `job_id` (`B99`).
    pub fn reserve(
        &mut self,
        plan_id: &str,
        job_id: &str,
        now_sec: u64,
    ) -> Result<&TelegramPlanRecord, WizardError> {
        let rec = self
            .plans
            .get_mut(plan_id)
            .ok_or(WizardError::PlanNotFound)?;
        if now_sec > rec.expires_at_sec {
            return Err(WizardError::PlanExpired);
        }
        match rec.state {
            TelegramPlanState::Consumed => Err(WizardError::PlanAlreadyUsed),
            TelegramPlanState::Reserved => {
                if rec.reserved_job_id.as_deref() == Some(job_id) {
                    Ok(rec)
                } else {
                    Err(WizardError::PlanReservedByOther {
                        job_id: rec.reserved_job_id.clone().unwrap_or_default(),
                    })
                }
            }
            TelegramPlanState::Available => {
                rec.state = TelegramPlanState::Reserved;
                rec.reserved_job_id = Some(job_id.to_owned());
                Ok(rec)
            }
        }
    }

    /// Освобождает резерв плана при отказе или отмене до точки невозврата (`B100`).
    pub fn release(&mut self, plan_id: &str, job_id: &str) {
        if let Some(rec) = self.plans.get_mut(plan_id)
            && rec.state == TelegramPlanState::Reserved
            && rec.reserved_job_id.as_deref() == Some(job_id)
        {
            rec.state = TelegramPlanState::Available;
            rec.reserved_job_id = None;
        }
    }

    /// Помечает зарезервированный план использованным (идемпотентно для того же `job_id`, `B100`).
    pub fn mark_consumed(
        &mut self,
        plan_id: &str,
        job_id: &str,
    ) -> Result<&TelegramPlanRecord, WizardError> {
        let rec = self
            .plans
            .get_mut(plan_id)
            .ok_or(WizardError::PlanNotFound)?;
        match rec.state {
            TelegramPlanState::Consumed => {
                if rec.consumed_job_id.as_deref() == Some(job_id)
                    || rec.reserved_job_id.as_deref() == Some(job_id)
                {
                    Ok(rec)
                } else {
                    Err(WizardError::PlanAlreadyUsed)
                }
            }
            TelegramPlanState::Available => Err(WizardError::PlanNotReserved),
            TelegramPlanState::Reserved => {
                if rec.reserved_job_id.as_deref() != Some(job_id) {
                    return Err(WizardError::PlanReservedByOther {
                        job_id: rec.reserved_job_id.clone().unwrap_or_default(),
                    });
                }
                rec.state = TelegramPlanState::Consumed;
                rec.consumed_job_id = Some(job_id.to_owned());
                Ok(rec)
            }
        }
    }

    /// Удаляет истёкшие планы, сохраняя зарезервированные активным заданием (`B99`).
    pub fn prune_expired(&mut self, now_sec: u64) {
        self.plans.retain(|_, rec| {
            !(now_sec > rec.expires_at_sec && rec.state != TelegramPlanState::Reserved)
        });
    }
}

/// Фаза задания мастера Telegram (`B101`, `B102`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TelegramJobPhase {
    Pending,
    Preparing,
    Applying,
    Verifying,
    Committing,
    Succeeded,
    Cancelling,
    RollingBack,
    Cancelled,
    Failed,
}

impl TelegramJobPhase {
    /// Является ли фаза конечной (уведомление об окончании отправляется только на них).
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Succeeded | Self::Cancelled | Self::Failed)
    }

    /// Допустима ли отмена задания до точки невозврата (`B102`).
    pub fn is_cancellable(self) -> bool {
        matches!(
            self,
            Self::Pending | Self::Preparing | Self::Applying | Self::Verifying
        )
    }
}

/// Несекретный статус задания мастера Telegram (`B101`, `MODULES.md` §8).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TelegramJobStatus {
    pub id: String,
    pub phase: TelegramJobPhase,
    pub progress: u8,
    pub current_step: String,
    pub error: String,
    pub error_code: String,
    pub cancel_requested: bool,
    pub result_available: bool,
}

struct TelegramJobEntry {
    view: TelegramJobStatus,
    updated_at_sec: u64,
}

/// Локальный трекер заданий мастера Telegram с отменой до точки невозврата (`B100`–`B102`).
///
/// Не хранит паролей/секретов и не использует фоновые таймеры: время передаётся явно.
#[derive(Default)]
pub struct TelegramJobTracker {
    jobs: HashMap<String, TelegramJobEntry>,
    finished_notifications: Vec<String>,
}

impl TelegramJobTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Регистрирует новое задание и лениво очищает завершённые задания старше 1 часа (`B101`).
    pub fn create_job(&mut self, job_id: impl Into<String>, now_sec: u64) -> TelegramJobStatus {
        self.prune_expired(now_sec);
        let id = job_id.into();
        let view = TelegramJobStatus {
            id: id.clone(),
            phase: TelegramJobPhase::Pending,
            progress: 0,
            current_step: "Задача поставлена в очередь".to_owned(),
            error: String::new(),
            error_code: String::new(),
            cancel_requested: false,
            result_available: false,
        };
        self.jobs.insert(
            id,
            TelegramJobEntry {
                view: view.clone(),
                updated_at_sec: now_sec,
            },
        );
        view
    }

    /// Обновляет промежуточный шаг задания без генерации терминального уведомления (`B101`).
    pub fn update_step(
        &mut self,
        job_id: &str,
        phase: TelegramJobPhase,
        progress: u8,
        step: impl Into<String>,
        now_sec: u64,
    ) -> Result<(), WizardError> {
        let entry = self.jobs.get_mut(job_id).ok_or(WizardError::JobNotFound)?;
        entry.view.phase = phase;
        entry.view.progress = progress;
        entry.view.current_step = step.into();
        entry.updated_at_sec = now_sec;
        Ok(())
    }

    /// Переводит задание в точку невозврата (`Committing`): последующая отмена отклоняется (`B102`).
    pub fn enter_commit_boundary(
        &mut self,
        job_id: &str,
        now_sec: u64,
    ) -> Result<(), WizardError> {
        self.update_step(
            job_id,
            TelegramJobPhase::Committing,
            80,
            "Фиксация конфигурации (точка невозврата)...",
            now_sec,
        )
    }

    /// Запрашивает отмену задания до точки невозврата (`B102`).
    ///
    /// - В фазах `Pending`/`Preparing`/`Applying`/`Verifying` переводит в `Cancelling`.
    /// - В фазах `Cancelling`/`RollingBack` идемпотентен (`Ok(())`).
    /// - В `Committing` выставляет `cancel_requested = true` и возвращает `CannotCancel`.
    /// - В конечных фазах возвращает `CannotCancel`.
    pub fn cancel_job(&mut self, job_id: &str, now_sec: u64) -> Result<(), WizardError> {
        let entry = self.jobs.get_mut(job_id).ok_or(WizardError::JobNotFound)?;
        match entry.view.phase {
            TelegramJobPhase::Succeeded
            | TelegramJobPhase::Cancelled
            | TelegramJobPhase::Failed => Err(WizardError::CannotCancel {
                phase: entry.view.phase,
            }),
            TelegramJobPhase::Committing => {
                entry.view.cancel_requested = true;
                Err(WizardError::CannotCancel {
                    phase: TelegramJobPhase::Committing,
                })
            }
            TelegramJobPhase::Cancelling | TelegramJobPhase::RollingBack => Ok(()),
            TelegramJobPhase::Pending
            | TelegramJobPhase::Preparing
            | TelegramJobPhase::Applying
            | TelegramJobPhase::Verifying => {
                entry.view.cancel_requested = true;
                entry.view.phase = TelegramJobPhase::Cancelling;
                entry.view.current_step = "Отмена операции...".to_owned();
                entry.updated_at_sec = now_sec;
                Ok(())
            }
        }
    }

    /// Переводит отменяемое задание в конечную фазу `Cancelled` и фиксирует уведомление (`B102`).
    pub fn mark_cancelled(&mut self, job_id: &str, now_sec: u64) -> Result<(), WizardError> {
        let entry = self.jobs.get_mut(job_id).ok_or(WizardError::JobNotFound)?;
        let was_terminal = entry.view.phase.is_terminal();
        entry.view.phase = TelegramJobPhase::Cancelled;
        entry.view.current_step = "Операция отменена пользователем".to_owned();
        entry.updated_at_sec = now_sec;
        if !was_terminal {
            self.finished_notifications.push(job_id.to_owned());
        }
        Ok(())
    }

    /// Завершает задание успешно и фиксирует терминальное уведомление (`B101`).
    pub fn succeed_job(
        &mut self,
        job_id: &str,
        result_available: bool,
        now_sec: u64,
    ) -> Result<(), WizardError> {
        let entry = self.jobs.get_mut(job_id).ok_or(WizardError::JobNotFound)?;
        let was_terminal = entry.view.phase.is_terminal();
        entry.view.phase = TelegramJobPhase::Succeeded;
        entry.view.progress = 100;
        entry.view.current_step = "Конфигурация успешно применена и проверена".to_owned();
        entry.view.result_available = result_available;
        entry.updated_at_sec = now_sec;
        if !was_terminal {
            self.finished_notifications.push(job_id.to_owned());
        }
        Ok(())
    }

    /// Завершает задание с ошибкой и фиксирует терминальное уведомление (`B101`).
    pub fn fail_job(
        &mut self,
        job_id: &str,
        error_code: impl Into<String>,
        error_msg: impl Into<String>,
        now_sec: u64,
    ) -> Result<(), WizardError> {
        let entry = self.jobs.get_mut(job_id).ok_or(WizardError::JobNotFound)?;
        let was_terminal = entry.view.phase.is_terminal();
        entry.view.phase = TelegramJobPhase::Failed;
        entry.view.progress = 100;
        entry.view.error_code = error_code.into();
        entry.view.error = error_msg.into();
        entry.view.current_step = "Применение настроек завершилось ошибкой".to_owned();
        entry.updated_at_sec = now_sec;
        if !was_terminal {
            self.finished_notifications.push(job_id.to_owned());
        }
        Ok(())
    }

    /// Возвращает несекретный статус задания (`B101`).
    pub fn status(&self, job_id: &str) -> Result<TelegramJobStatus, WizardError> {
        self.jobs
            .get(job_id)
            .map(|e| e.view.clone())
            .ok_or(WizardError::JobNotFound)
    }

    /// Проверяет, была ли запрошена отмена задания (`B102`).
    pub fn is_cancel_requested(&self, job_id: &str) -> bool {
        self.jobs
            .get(job_id)
            .is_some_and(|e| e.view.cancel_requested)
    }

    /// Список идентификаторов заданий, завершившихся в терминальной фазе.
    pub fn finished_notifications(&self) -> &[String] {
        &self.finished_notifications
    }

    /// Удаляет завершённые задания старше 1 часа, сохраняя активные (`jobs.go:433`).
    pub fn prune_expired(&mut self, now_sec: u64) {
        self.jobs.retain(|_, entry| {
            !entry.view.phase.is_terminal()
                || now_sec.saturating_sub(entry.updated_at_sec) <= TELEGRAM_FINISHED_JOB_TTL_SEC
        });
    }
}
