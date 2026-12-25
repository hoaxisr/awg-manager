//! Сетевой runtime исходящих каналов (`B35`, `B36`): диагностика доступности
//! и упорядоченные попытки подключения через `UpstreamSelectionPool`.
//!
//! Реальные подключения выполняются только через [`crate::dial`] с литеральными
//! `SocketAddr`. Низкоуровневый слой не разрешает имена хостов: адрес SOCKS5-посредника
//! в `UpstreamSpec::address` обязан быть уже разрешённым литеральным `SocketAddr`
//! (`IP:port` или `[IPv6]:port`); имя хоста в этом поле отклоняется без DNS-запроса.
//! Дополнительный прямой канал сверх порядка пула никогда не подставляется.
//! Таймеров, фоновых опросов и повторов по времени здесь нет: момент времени
//! (`now_secs`), отмена и проверки передаются вызывающим или инъекцией.

use std::net::{Ipv4Addr, SocketAddr, SocketAddrV4, TcpStream};
use std::time::Duration;

use thiserror::Error;

use crate::config::TelegramConfig;
use crate::dial::{connect_device, dial_upstream};
use crate::egress::{
    UpstreamHealthStatus, UpstreamKind, UpstreamProbeOutcome, UpstreamSelectionPool, UpstreamSpec,
    classify_upstream_health, is_valid_upstream_device_name,
};

/// Таймаут одной проверки доступности исходящего канала (`B36`), `2 с`.
pub const UPSTREAM_HEALTH_TIMEOUT: Duration = Duration::from_secs(2);

/// Литеральный адрес Telegram DC для диагностики `upstream_status` (`B36`).
pub const TELEGRAM_DC_ADDR: SocketAddr = SocketAddr::V4(SocketAddrV4::new(
    Ipv4Addr::new(149, 154, 175, 50),
    443,
));

/// Инъекция проверок для диагностики исходящих каналов (`B36`).
///
/// Боевая реализация — [`SystemProbes`]; тесты подменяют методы сценарными
/// ответами без сети, сокетов, процессов и живых фикстур.
pub trait HealthProbes {
    /// Проверяет интерфейс `direct`-канала (существование, флаг `UP`, наличие адреса).
    fn interface_up(&mut self, device: &str) -> bool;

    /// Проверяет TCP-доступность SOCKS5-эндпоинта до проверки DC через него.
    fn socks_endpoint_up(&mut self, spec: &UpstreamSpec) -> bool;

    /// Проверяет TCP-доступность Telegram DC через канал (`direct` или `socks5`).
    fn dc_reachable(&mut self, spec: &UpstreamSpec) -> bool;
}

/// Системная реализация проб `B36` поверх настоящих TCP-подключений [`crate::dial`].
///
/// По умолчанию проверяет [`TELEGRAM_DC_ADDR`]; [`SystemProbes::with_target`] позволяет
/// подменить литеральный адрес DC для полностью loopback-проверки в QEMU.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SystemProbes {
    dc_target: SocketAddr,
}

impl Default for SystemProbes {
    fn default() -> Self {
        Self {
            dc_target: TELEGRAM_DC_ADDR,
        }
    }
}

impl SystemProbes {
    /// Создаёт системные пробы с заданным литеральным адресом DC (без DNS).
    pub fn with_target(dc_target: SocketAddr) -> Self {
        Self { dc_target }
    }
}

impl HealthProbes for SystemProbes {
    fn interface_up(&mut self, device: &str) -> bool {
        system_interface_up(device)
    }

    fn socks_endpoint_up(&mut self, spec: &UpstreamSpec) -> bool {
        let Some(endpoint) = parse_literal_endpoint(&spec.address) else {
            return false;
        };
        connect_device(
            endpoint,
            spec.device.trim(),
            UPSTREAM_HEALTH_TIMEOUT,
        )
        .is_ok()
    }

    fn dc_reachable(&mut self, spec: &UpstreamSpec) -> bool {
        match spec.kind {
            UpstreamKind::Socks5 => {
                let Some(resolved) = literal_upstream_spec(spec) else {
                    return false;
                };
                dial_upstream(&resolved, self.dc_target, UPSTREAM_HEALTH_TIMEOUT).is_ok()
            }
            UpstreamKind::Direct => connect_device(
                self.dc_target,
                spec.device.trim(),
                UPSTREAM_HEALTH_TIMEOUT,
            )
            .is_ok(),
        }
    }
}

/// Выполняет диагностику включённых исходящих каналов по правилам Go `checkUpstreamHealth` (`B36`).
///
/// В состоянии `recovery_required` проверка не запускается: возвращается `None`, а
/// вызывающий сохраняет ранее закэшированный статус без изменений. Иначе возвращается
/// новый статус для сохранения. Неисправный канал не заменяется прямым WAN.
///
/// Для `direct` с непустым устройством сначала проверяется интерфейс; при его отказе
/// проверка DC не выполняется. Для `socks5` сначала проверяется TCP-эндпоинт прокси,
/// затем доступность DC именно через этот канал. Адрес SOCKS5-посредника должен быть
/// литеральным `SocketAddr`: имена хостов не разрешаются и считаются отказом канала.
pub fn check_upstream_health<P: HealthProbes>(
    cfg: &TelegramConfig,
    recovery_required: bool,
    probes: &mut P,
) -> Option<UpstreamHealthStatus> {
    if recovery_required {
        return None;
    }

    let enabled = cfg.enabled_upstreams();
    let mut outcomes = Vec::with_capacity(enabled.len());
    for upstream in &enabled {
        match upstream.kind {
            UpstreamKind::Socks5 => {
                if !probes.socks_endpoint_up(upstream) {
                    outcomes.push(UpstreamProbeOutcome {
                        interface_up: false,
                        dc_reachable: false,
                    });
                    continue;
                }
                let dc_reachable = probes.dc_reachable(upstream);
                outcomes.push(UpstreamProbeOutcome {
                    interface_up: true,
                    dc_reachable,
                });
            }
            UpstreamKind::Direct => {
                let device = upstream.device.trim();
                if !device.is_empty() && device != "direct" && !probes.interface_up(device) {
                    outcomes.push(UpstreamProbeOutcome {
                        interface_up: false,
                        dc_reachable: false,
                    });
                    continue;
                }
                let dc_reachable = probes.dc_reachable(upstream);
                outcomes.push(UpstreamProbeOutcome {
                    interface_up: true,
                    dc_reachable,
                });
            }
        }
    }
    Some(classify_upstream_health(&outcomes))
}

/// Ошибка оркестрации подключений через пул исходящих каналов (`B35`).
///
/// Не содержит паролей, логинов, адресов с учётными данными и сырых ошибок
/// транспорта: только идентификатор канала и число выполненных попыток.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum PoolDialError {
    /// Подключение отменено до первой попытки.
    #[error("подключение отменено до начала попытки")]
    Cancelled,
    /// Все попытки в упорядоченном перечне завершились ошибкой.
    #[error("все исходящие каналы недоступны: последний '{last_upstream_id}', попыток {attempts}")]
    AllAttemptsFailed {
        /// Число фактически выполненных попыток.
        attempts: usize,
        /// Идентификатор последнего испробованного канала.
        last_upstream_id: String,
    },
}

/// Выполняет упорядоченные попытки подключения к литеральному `target` через пул (`B35`).
///
/// Порядок задаёт [`UpstreamSelectionPool::select_order`] от `now_secs` с переданным
/// выбором веса; каждый канал пробуется не более одного раза. Бюджет одной попытки —
/// `pool.per_attempt_timeout_secs()` (`10 с` при одном канале, `5 с` при нескольких).
/// Успех сбрасывает охлаждение канала, ошибка переводит канал в охлаждение на `20 с`
/// от `now_secs`. Отмена до первой попытки даёт [`PoolDialError::Cancelled`]; отмена
/// после ошибки возвращает последнюю ошибку и не ставит охлаждение за отменённую
/// попытку. Прямой WAN сверх каналов пула не добавляется.
pub fn dial_through_pool<S, E, F, C, P>(
    pool: &mut UpstreamSelectionPool,
    target: SocketAddr,
    now_secs: i64,
    mut pick_weight: P,
    mut is_cancelled: C,
    mut attempt: F,
) -> Result<S, PoolDialError>
where
    P: FnMut(u64) -> u64,
    C: FnMut() -> bool,
    F: FnMut(&UpstreamSpec, SocketAddr, Duration) -> Result<S, E>,
{
    let order = pool.select_order(now_secs, &mut pick_weight);
    let attempt_timeout = Duration::from_secs(pool.per_attempt_timeout_secs());
    let mut last_error: Option<PoolDialError> = None;

    for (offset, index) in order.into_iter().enumerate() {
        if is_cancelled() {
            return Err(last_error.unwrap_or(PoolDialError::Cancelled));
        }
        let spec = pool.entries()[index].spec().clone();
        let attempts = offset + 1;
        match attempt(&spec, target, attempt_timeout) {
            Ok(stream) => {
                pool.mark_success(index);
                return Ok(stream);
            }
            Err(_) => {
                let failure = PoolDialError::AllAttemptsFailed {
                    attempts,
                    last_upstream_id: spec.id.clone(),
                };
                if is_cancelled() {
                    return Err(failure);
                }
                pool.mark_failure(index, now_secs);
                last_error = Some(failure);
            }
        }
    }

    Err(last_error.unwrap_or(PoolDialError::Cancelled))
}

/// Боевое подключение через пул к литеральному `target` (`B35`).
///
/// Для SOCKS5-канала `UpstreamSpec::address` обязан быть литеральным `SocketAddr`
/// (имя хоста отклоняется без DNS-разрешения вне бюджета попытки); при ошибке
/// разбора попытка считается неуспешной без подстановки прямого канала. После
/// успеха включается `TCP_NODELAY`.
pub fn dial_pool<P>(
    pool: &mut UpstreamSelectionPool,
    target: SocketAddr,
    now_secs: i64,
    pick_weight: P,
) -> Result<TcpStream, PoolDialError>
where
    P: FnMut(u64) -> u64,
{
    let stream = dial_through_pool(
        pool,
        target,
        now_secs,
        pick_weight,
        || false,
        |spec, target, timeout| {
            let resolved = literal_upstream_spec(spec).ok_or(())?;
            dial_upstream(&resolved, target, timeout).map_err(|_| ())
        },
    )?;
    let _ = stream.set_nodelay(true);
    Ok(stream)
}

/// Разбирает литеральный `SocketAddr` без DNS-разрешения имён хостов.
///
/// Допустимы только числовые IPv4/IPv6 с портом (`10.0.0.2:1080`, `[::1]:1080`).
/// Строки с именем хоста возвращают `None`.
pub fn parse_literal_endpoint(address: &str) -> Option<SocketAddr> {
    address.trim().parse::<SocketAddr>().ok()
}

/// Разбирает шестнадцатеричные флаги Linux-интерфейса из sysfs (`0x1003` или `1003`).
pub fn parse_interface_flags(raw: &str) -> Option<u32> {
    let trimmed = raw.trim();
    let hex = trimmed
        .strip_prefix("0x")
        .or_else(|| trimmed.strip_prefix("0X"))
        .unwrap_or(trimmed);
    u32::from_str_radix(hex, 16).ok()
}

/// Приводит спецификацию канала к литеральному `SocketAddr`-виду без DNS.
fn literal_upstream_spec(spec: &UpstreamSpec) -> Option<UpstreamSpec> {
    if spec.kind == UpstreamKind::Direct {
        return Some(spec.clone());
    }
    let endpoint = parse_literal_endpoint(&spec.address)?;
    let mut resolved = spec.clone();
    resolved.address = endpoint.to_string();
    Some(resolved)
}

/// Проверяет существование и флаг `UP` Linux-интерфейса через sysfs.
fn system_interface_up(device: &str) -> bool {
    let dev = device.trim();
    if !is_valid_upstream_device_name(dev) || dev == "direct" {
        return false;
    }
    let Ok(raw) = std::fs::read_to_string(format!("/sys/class/net/{dev}/flags")) else {
        return false;
    };
    parse_interface_flags(&raw).is_some_and(|flags| flags & 0x1 != 0)
}
