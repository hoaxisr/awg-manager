//! Валидация портов MTProto/веб-прокси, переходов прямого порта и проверка коллизий.
//!
//! Покрывает пункты `B5`, `B6`, `B7`, `B8`, `B50`. Общий входящий порт принадлежит
//! ядру и в состав модуля не входит (`Q5`, `Q9`).

use std::collections::BTreeMap;

use thiserror::Error;

use crate::address::{parse_loopback_http_upstream, parse_loopback_socket_addr};
use crate::config::{DEFAULT_BACKEND, TelegramConfig, WebProxyEndpoint};

/// Порт мультиплексора веб-прокси по умолчанию (`B8`).
pub const DEFAULT_LISTEN_PORT: u16 = 8085;
/// Служебный порт веб-прокси по умолчанию (см. `Q14`).
pub const DEFAULT_ADMIN_PORT: u16 = 8086;
/// Прямой TCP-порт MTProto Fake-TLS по умолчанию (`B5`).
pub const DEFAULT_DIRECT_PORT: u16 = 8443;
/// Локальный порт сырого MTProto-бэкенда по умолчанию (`B8`).
pub const DEFAULT_RAW_PORT: u16 = 2398;
/// Внутренний порт первичного эндпоинта веб-прокси по умолчанию.
pub const DEFAULT_ENDPOINT_LISTEN_PORT: u16 = 8084;
/// Минимальный допустимый прямой порт MTProto (`B5`).
pub const DIRECT_PORT_MIN: u16 = 1024;
/// Максимальный допустимый прямой порт MTProto (`B5`).
pub const DIRECT_PORT_MAX: u16 = 65535;

/// Запись зарезервированного порта в политике проверки (`B5`, `Q9`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReservedPort {
    /// Номер TCP-порта.
    pub port: u16,
    /// Владелец или назначение порта.
    pub owner: String,
}

/// Политика зарезервированных портов для проверки прямого порта MTProto (`B5`, `Q9`).
///
/// В 3.0 модуль не зашивает фиксированные порты сторонних или отсутствующих модулей:
/// ядро при необходимости передаёт свои занятые порты явно через политику.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PortPolicy {
    reserved: BTreeMap<u16, String>,
}

impl Default for PortPolicy {
    fn default() -> Self {
        Self::module_internal()
    }
}

impl PortPolicy {
    /// Политика с собственными внутренними портами модуля `telegram` (`Q9`).
    pub fn module_internal() -> Self {
        Self::with_reserved([
            (DEFAULT_RAW_PORT, "локальный MTProto-бэкенд"),
            (DEFAULT_ENDPOINT_LISTEN_PORT, "локальный слушатель веб-прокси"),
            (DEFAULT_LISTEN_PORT, "веб-прокси Telegram"),
            (DEFAULT_ADMIN_PORT, "служебный порт веб-прокси"),
        ])
    }

    /// Создаёт политику из произвольного набора `(port, owner)`.
    pub fn with_reserved<I, S>(entries: I) -> Self
    where
        I: IntoIterator<Item = (u16, S)>,
        S: Into<String>,
    {
        let reserved = entries
            .into_iter()
            .map(|(port, owner)| (port, owner.into()))
            .collect();
        Self { reserved }
    }

    /// Добавляет внешний зарезервированный порт (например, порт панели или общего входа от ядра).
    pub fn with_extra_reserved(mut self, port: u16, owner: impl Into<String>) -> Self {
        self.reserved.insert(port, owner.into());
        self
    }

    /// Справочный список `directReservedPorts` из Go 2.x — только для сравнительных тестов
    /// и проверки совместимости с эталоном (`Q9`).
    pub fn go_reference_reserved() -> Self {
        Self::with_reserved([
            (1099, "Mihomo mixed-port"),
            (2222, "AWG Manager Web UI"),
            (2398, "telemt raw backend"),
            (3553, "DNS-прокси"),
            (8084, "Telegram Web Proxy backend"),
            (8085, "Telegram Web Proxy"),
            (8086, "Telegram Web Proxy admin"),
            (9007, "VLESS compat inbound"),
            (9008, "VLESS XHTTP backend"),
            (9009, "CDN-диспетчер"),
            (51820, "WireGuard (AWGM сервер)"),
        ])
    }

    /// Возвращает владельца зарезервированного порта, если порт занят.
    pub fn reserved_owner(&self, port: u16) -> Option<&str> {
        self.reserved.get(&port).map(String::as_str)
    }
}

/// Ошибка проверки портов и локальных upstreams (`B5`, `B6`, `B8`).
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PortError {
    /// Прямой порт вне диапазона `1024..=65535`.
    #[error("порт MTProto ({port}) вне допустимого диапазона 1024–65535")]
    OutOfRange { port: u16 },
    /// Прямой порт совпадает с зарезервированным портом.
    #[error("порт {port} зарезервирован: {owner}")]
    Reserved { port: u16, owner: String },
    /// Сохранённый недопустимый прямой порт не позволяет включить прямой режим или открыть WAN (`B6`).
    #[error("{cause}. Смените прямой порт MTProto в настройках Telegram и запустите снова")]
    StoredInvalidDirectPort {
        #[source]
        cause: Box<PortError>,
    },
    /// Два компонента модуля претендуют на один порт (`B8`).
    #[error("конфликт портов на :{port} между {first} и {second}")]
    Conflict {
        port: u16,
        first: String,
        second: String,
    },
    /// Внешний бэкенд эндпоинта ссылается на порт мультиплексора (`B8`).
    #[error("внешний бэкенд эндпоинта '{hostname}' на порту :{port} ссылается сам на себя")]
    ExternalBackendSelfLoop { hostname: String, port: u16 },
    /// Недопустимый адрес `cover_upstream` / `public_upstream` (`B8`).
    #[error("некорректный cover_upstream '{upstream}'")]
    InvalidCoverUpstream { upstream: String },
    /// `cover_upstream` образует петлю с веб-прокси (`B8`).
    #[error("cover_upstream '{upstream}' образует петлю с веб-прокси на порту :{port}")]
    CoverUpstreamLoop { upstream: String, port: u16 },
    /// `cover_upstream` конфликтует с другим портом модуля (`B8`).
    #[error("cover_upstream '{upstream}' конфликтует с {owner} на порту :{port}")]
    CoverUpstreamConflict {
        upstream: String,
        owner: String,
        port: u16,
    },
}

/// Проверяет прямой TCP-порт MTProto по диапазону `1024..=65535` и политике резервов (`B5`).
pub fn validate_direct_port(port: u16, policy: &PortPolicy) -> Result<(), PortError> {
    if port < DIRECT_PORT_MIN {
        return Err(PortError::OutOfRange { port });
    }
    if let Some(owner) = policy.reserved_owner(port) {
        return Err(PortError::Reserved {
            port,
            owner: owner.to_owned(),
        });
    }
    Ok(())
}

/// Возвращает `true`, если `next` впервые открывает прямой порт на WAN либо меняет открытый порт (`B50`).
pub fn opens_direct_wan_anew(old: &TelegramConfig, next: &TelegramConfig) -> bool {
    next.opens_direct_wan()
        && (!old.opens_direct_wan() || next.effective_direct_port() != old.effective_direct_port())
}

/// Проверяет переход прямого порта между `old` и `next` (`B6`, `B7`).
///
/// Недопустимый прямой порт отклоняется только при его изменении, включении прямого режима
/// либо первом открытии на WAN. Ранее сохранённый недопустимый порт не блокирует правки
/// пользователей, остановку, откат и работу в сценарии `cdn_http`.
pub fn validate_direct_port_transition(
    old: &TelegramConfig,
    next: &TelegramConfig,
    policy: &PortPolicy,
) -> Result<(), PortError> {
    if next.direct_port != old.direct_port && next.direct_port != 0 {
        return validate_direct_port(next.direct_port, policy);
    }
    if ((next.is_direct_enabled() && !old.is_direct_enabled()) || opens_direct_wan_anew(old, next))
        && let Err(err) = validate_direct_port(next.effective_direct_port(), policy)
    {
        return Err(PortError::StoredInvalidDirectPort {
            cause: Box::new(err),
        });
    }
    Ok(())
}

/// Проверяет отсутствие совпадений портов и петель `cover_upstream` для включённой конфигурации (`B8`).
pub fn validate_ports_and_upstreams(cfg: &TelegramConfig) -> Result<(), PortError> {
    if !cfg.enabled {
        return Ok(());
    }

    let mux_port = if cfg.listen_port == 0 {
        DEFAULT_LISTEN_PORT
    } else {
        cfg.listen_port
    };
    let direct_port = cfg.effective_direct_port();

    let mut used: BTreeMap<u16, String> = BTreeMap::new();

    if cfg.is_direct_enabled() {
        reserve_port(&mut used, direct_port, "MTProto Fake-TLS (direct)".to_owned())?;
    }
    if cfg.is_raw_enabled() {
        let raw_addr = cfg.backend.trim();
        let raw_addr = if raw_addr.is_empty() {
            DEFAULT_BACKEND
        } else {
            raw_addr
        };
        let raw_port = parse_loopback_socket_addr(raw_addr)
            .map(|addr| addr.port())
            .unwrap_or(DEFAULT_RAW_PORT);
        reserve_port(&mut used, raw_port, "MTProto raw backend".to_owned())?;
    }
    if cfg.is_web_enabled() {
        reserve_port(&mut used, mux_port, "Telegram Web Proxy Mux".to_owned())?;

        let synthetic_primary = if cfg.endpoints.is_empty() && !cfg.public_hostname.trim().is_empty()
        {
            Some(WebProxyEndpoint {
                id: "ep-primary".to_owned(),
                hostname: cfg.public_hostname.clone(),
                listen_port: DEFAULT_ENDPOINT_LISTEN_PORT,
                admin_port: if cfg.admin_port == 0 {
                    DEFAULT_ADMIN_PORT
                } else {
                    cfg.admin_port
                },
                description: String::new(),
                preset: cfg.network_preset,
                carrier_mode: Some(cfg.carrier_mode),
                is_cdn: false,
                enabled: true,
                external_backend: false,
                public_upstream: String::new(),
                base_path: String::new(),
            })
        } else {
            None
        };
        let endpoints = synthetic_primary
            .as_ref()
            .map_or(cfg.endpoints.as_slice(), std::slice::from_ref);

        for (idx, ep) in endpoints.iter().enumerate() {
            // #1489: встроенный первичный сервер работает и при enabled=false.
            if !ep.enabled && (idx > 0 || ep.external_backend) {
                continue;
            }
            let ep_listen = if ep.listen_port == 0 {
                DEFAULT_ENDPOINT_LISTEN_PORT
            } else {
                ep.listen_port
            };
            if !ep.external_backend {
                reserve_port(&mut used, ep_listen, format!("tproxy endpoint {} listen", idx + 1))?;
                let ep_admin = if ep.admin_port == 0 {
                    DEFAULT_ADMIN_PORT
                } else {
                    ep.admin_port
                };
                reserve_port(&mut used, ep_admin, format!("tproxy endpoint {} admin", idx + 1))?;
            }

            let upstream = ep.public_upstream.trim();
            let effective_upstream = if upstream.is_empty() {
                cfg.cover_upstream.trim()
            } else {
                upstream
            };
            if !effective_upstream.is_empty() && !effective_upstream.eq_ignore_ascii_case("none") {
                let addr = parse_loopback_http_upstream(effective_upstream).map_err(|_| {
                    PortError::InvalidCoverUpstream {
                        upstream: effective_upstream.to_owned(),
                    }
                })?;
                let up_port = addr.port();
                if up_port == mux_port || (!ep.external_backend && up_port == ep_listen) {
                    return Err(PortError::CoverUpstreamLoop {
                        upstream: effective_upstream.to_owned(),
                        port: up_port,
                    });
                }
                if let Some(owner) = used.get(&up_port) {
                    return Err(PortError::CoverUpstreamConflict {
                        upstream: effective_upstream.to_owned(),
                        owner: owner.clone(),
                        port: up_port,
                    });
                }
            }
        }

        // #1489: порт внешнего бэкенда не попадает в `used` (один бэкенд может обслуживать
        // несколько доменов), но не может совпадать ни с одним портом самого модуля.
        for ep in endpoints {
            if !ep.enabled || !ep.external_backend {
                continue;
            }
            let ep_listen = if ep.listen_port == 0 {
                DEFAULT_ENDPOINT_LISTEN_PORT
            } else {
                ep.listen_port
            };
            if ep_listen == mux_port {
                return Err(PortError::ExternalBackendSelfLoop {
                    hostname: ep.hostname.clone(),
                    port: mux_port,
                });
            }
            if let Some(owner) = used.get(&ep_listen) {
                return Err(PortError::Conflict {
                    port: ep_listen,
                    first: owner.clone(),
                    second: format!("внешний бэкенд эндпоинта '{}'", ep.hostname),
                });
            }
        }

        let global_cover = cfg.cover_upstream.trim();
        if !global_cover.is_empty() && !global_cover.eq_ignore_ascii_case("none") {
            let addr = parse_loopback_http_upstream(global_cover).map_err(|_| {
                PortError::InvalidCoverUpstream {
                    upstream: global_cover.to_owned(),
                }
            })?;
            let up_port = addr.port();
            if let Some(owner) = used.get(&up_port) {
                return Err(PortError::CoverUpstreamConflict {
                    upstream: global_cover.to_owned(),
                    owner: owner.clone(),
                    port: up_port,
                });
            }
        }
    }

    Ok(())
}

fn reserve_port(used: &mut BTreeMap<u16, String>, port: u16, owner: String) -> Result<(), PortError> {
    if port == 0 {
        return Ok(());
    }
    if let Some(prev) = used.get(&port) {
        return Err(PortError::Conflict {
            port,
            first: prev.clone(),
            second: owner,
        });
    }
    used.insert(port, owner);
    Ok(())
}
