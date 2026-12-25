//! Политики адресов, проверка доменов, IP-адресов, `base_path`, loopback и KeenDNS.
//!
//! Покрывает пункты `B3`, `B8`, `B25`, `B53`, `B54`, `B55`, `B95`, `B96`, `B97`, `B104`.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr};

use serde::{Deserialize, Serialize};
use thiserror::Error;

/// Домен маскировки Fake-TLS по умолчанию, совпадающий с поведением исполнителя (`B25`, `B38`, `B104`).
pub const DEFAULT_EFFECTIVE_TLS_DOMAIN: &str = "ya.ru";

/// Максимальная длина префикса `base_path` веб-прокси (`B54`).
pub const MAX_BASE_PATH_LENGTH: usize = 128;

/// Доменные зоны облачного KeenDNS и его аналогов (`B3`, `#1443`).
const KEENDNS_CLOUD_BRANDS: [&str; 3] = ["keenetic", "netcraze", "crazedns"];

/// Ошибка проверки адреса, домена или пути.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum AddressError {
    /// Пустое значение адреса или домена.
    #[error("значение не может быть пустым")]
    Empty,
    /// Доменное имя не соответствует правилам строгого ASCII/IDNA FQDN (`B53`).
    #[error("некорректное доменное имя: {reason}")]
    InvalidHostname { reason: &'static str },
    /// Вместо доменного имени передан IP-адрес.
    #[error("ожидается доменное имя, а не IP-адрес")]
    IpNotAllowed,
    /// Недопустимый формат `direct_host` (ни валидный IP, ни FQDN).
    #[error("некорректный прямой адрес (ожидается домен или IP-адрес)")]
    InvalidDirectHost,
    /// Недопустимый `base_path` (`B54`).
    #[error("некорректный base_path: {reason}")]
    InvalidBasePath { reason: &'static str },
    /// Адрес не является числовым loopback `ip:port` (`B53`).
    #[error("адрес должен быть числовым loopback-адресом с портом 1..65535")]
    InvalidLoopbackAddress,
    /// `public_upstream` / `cover_upstream` не соответствует виду `http://<loopback>:<port>` (`B8`, `B55`).
    #[error("cover_upstream/public_upstream должен иметь вид http://<числовой-loopback>:<порт> без пути и параметров")]
    InvalidLoopbackHttpUpstream,
}

/// Нормализованный прямой адрес MTProto (`B95`).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub enum DirectHost {
    /// Числовой IP-адрес.
    Ip(IpAddr),
    /// Доменное имя (FQDN).
    Domain(String),
}

/// Сведения об облачном KeenDNS, передаваемые из ядра для политики прямого адреса (`B97`, `B104`).
#[derive(Debug, Clone, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct KeenDnsPolicyContext {
    /// Состояние поддержки KeenDNS (например, `"supported"`).
    pub state: String,
    /// Режим доступа KeenDNS (`"cloud"` или `"direct"`).
    pub access_mode: String,
    /// Базовый FQDN роутера в KeenDNS.
    pub base_fqdn: String,
    /// Внешний WAN-адрес роутера, если известен.
    pub wan_address: String,
    /// Признак приватного/CGNAT адреса на WAN.
    pub wan_private: bool,
}

/// Уровень результата проверки политики адреса (`B96`, `B97`, `B104`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum PolicySeverity {
    /// Замечаний нет.
    Ok,
    /// Предупреждение, не блокирующее применение.
    Warning,
    /// Блокирующая проблема.
    Blocked,
}

/// Идентификатор проверки политики адреса.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum AddressFindingCode {
    /// Облачный KeenDNS запрещён для прямого TCP MTProto (`B97`, `B104`).
    CloudKeenDnsForbidden,
    /// Прямой адрес относится к приватной или CGNAT-подсети (`B96`, `B104`).
    PrivateOrCgnatDirectHost,
    /// На WAN роутера серый (приватный/CGNAT) IP (`B96`, `B104`).
    GrayWanAddress,
    /// У прямого адреса есть AAAA-запись при IPv4-правиле WAN-файрвола (`B104`).
    Ipv6OnIpv4OnlyWanRule,
    /// A-запись домена не совпадает с белым WAN IP роутера (`B104`).
    DnsWanIpMismatch,
}

/// Наблюдение политики адресов без секретных данных.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AddressFinding {
    /// Машиночитаемый код наблюдения.
    pub code: AddressFindingCode,
    /// Уровень критичности.
    pub severity: PolicySeverity,
    /// Человекочитаемое описание.
    pub message: String,
}

/// Возвращает нормализованный домен маскировки Fake-TLS (`ya.ru` при пустом входе, `B25`, `B38`, `B104`).
pub fn effective_tls_domain(tls_domain: &str) -> String {
    let trimmed = tls_domain.trim().to_ascii_lowercase();
    if trimmed.is_empty() {
        DEFAULT_EFFECTIVE_TLS_DOMAIN.to_owned()
    } else {
        trimmed
    }
}

/// Проверяет принадлежность имени или списка имён через запятую к облачным зонам KeenDNS (`B3`, `#1443`).
///
/// Повторяет единое правило Go `keenDNSCloudName`:
/// `^(?:[a-z]+://)?(?:[^\s.:/?#@\[\]]+\.)+(?:keenetic|netcraze|crazedns)\.[a-z]+\.?(?::\d+)?(?:[/?#].*)?$`
pub fn is_keendns_cloud_hostname(host: &str) -> bool {
    host.split(',').any(|part| is_single_keendns_cloud_name(part.trim()))
}

fn is_single_keendns_cloud_name(raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }
    let lower = raw.to_ascii_lowercase();
    let mut s = lower.as_str();

    // Опциональная схема `^[a-z]+://`
    if let Some(pos) = s.find("://") {
        let scheme = &s[..pos];
        if scheme.is_empty() || !scheme.bytes().all(|b| b.is_ascii_lowercase()) {
            return false;
        }
        s = &s[pos + 3..];
    }

    // Отрезаем путь/параметры/фрагмент `(?:[/?#].*)?$`
    if let Some(cut) = s.find(['/', '?', '#']) {
        s = &s[..cut];
    }

    // Опциональный порт `(?::\d+)?$`
    if let Some(colon) = s.rfind(':') {
        let port = &s[colon + 1..];
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return false;
        }
        s = &s[..colon];
    }

    // Опциональная конечная точка `\.?`
    if let Some(stripped) = s.strip_suffix('.') {
        s = stripped;
    }

    // В оставшемся имени не должно быть пробелов и запрещённых символов URL/IPv6.
    if s.is_empty()
        || s.bytes()
            .any(|b| b.is_ascii_whitespace() || matches!(b, b':' | b'/' | b'?' | b'#' | b'@' | b'[' | b']'))
    {
        return false;
    }

    let labels: Vec<&str> = s.split('.').collect();
    if labels.len() < 3 {
        return false;
    }
    let tld = labels[labels.len() - 1];
    let brand = labels[labels.len() - 2];
    if tld.is_empty() || !tld.bytes().all(|b| b.is_ascii_lowercase()) {
        return false;
    }
    if !KEENDNS_CLOUD_BRANDS.contains(&brand) {
        return false;
    }
    labels[..labels.len() - 2].iter().all(|l| !l.is_empty())
}

/// Проверяет, работает ли указанный хост через облачный режим KeenDNS (`B97`, `B104`).
pub fn is_cloud_keendns_host(host: &str, ctx: &KeenDnsPolicyContext) -> bool {
    if ctx.state != "supported" || !ctx.access_mode.trim().eq_ignore_ascii_case("cloud") {
        return false;
    }
    let base = ctx
        .base_fqdn
        .trim()
        .trim_end_matches('.')
        .to_ascii_lowercase();
    let candidate = host.trim().trim_end_matches('.').to_ascii_lowercase();
    if base.is_empty() || candidate.is_empty() {
        return false;
    }
    candidate == base || candidate.ends_with(&format!(".{base}"))
}

/// Проверяет, является ли строковый IP приватным, loopback, link-local, multicast,
/// unspecified, CGNAT (`100.64.0.0/10`) или benchmarking (`198.18.0.0/15`) (`B96`, `B104`).
pub fn is_private_or_cgnat_ip_str(raw: &str) -> bool {
    let trimmed = raw.trim();
    let Ok(ip) = trimmed.parse::<IpAddr>() else {
        return false;
    };
    is_private_or_cgnat_ip(ip)
}

/// Проверяет IP-адрес по правилам `IsPrivateOrCGNATIP` из Go-эталона (`B96`, `B104`).
pub fn is_private_or_cgnat_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_private_or_cgnat_v4(v4),
        IpAddr::V6(v6) => {
            if let Some(mapped) = v6.to_ipv4_mapped() {
                return is_private_or_cgnat_v4(mapped);
            }
            is_private_or_cgnat_v6(v6)
        }
    }
}

fn is_private_or_cgnat_v4(v4: Ipv4Addr) -> bool {
    let octets = v4.octets();
    v4.is_private()
        || v4.is_loopback()
        || v4.is_link_local()
        || v4.is_multicast()
        || v4.is_unspecified()
        // RFC 6598 Shared Address Space (CGNAT): 100.64.0.0/10
        || (octets[0] == 100 && (octets[1] & 0xc0) == 64)
        // RFC 2544 benchmarking: 198.18.0.0/15
        || (octets[0] == 198 && (octets[1] & 0xfe) == 18)
}

fn is_private_or_cgnat_v6(v6: Ipv6Addr) -> bool {
    let segments = v6.segments();
    v6.is_loopback()
        || v6.is_unspecified()
        || v6.is_multicast()
        // Unique Local Addresses fc00::/7 (соответствует Go net.IP.IsPrivate)
        || (segments[0] & 0xfe00) == 0xfc00
        // Link-local unicast fe80::/10
        || (segments[0] & 0xffc0) == 0xfe80
}

/// Строгая проверка `public_hostname` для конфигурации веб-прокси (`B53`).
///
/// Требуется строчный ASCII/IDNA FQDN длиной `<= 253` без схемы, порта, пути,
/// конечной точки и IP-адресов.
pub fn validate_tproxy_hostname(host: &str) -> Result<(), AddressError> {
    if host.is_empty()
        || host.len() > 253
        || host.ends_with('.')
        || host.chars().any(|c| matches!(c, ':' | '/' | '@' | '?' | '#' | '[' | ']'))
    {
        return Err(AddressError::InvalidHostname {
            reason: "ожидается DNS-имя без схемы, порта, пути, параметров, фрагмента и конечной точки",
        });
    }
    if host.parse::<IpAddr>().is_ok() || !host.contains('.') {
        return Err(AddressError::InvalidHostname {
            reason: "IP-адреса и одноуровневые имена не допускаются",
        });
    }
    if !host.is_ascii() {
        return Err(AddressError::InvalidHostname {
            reason: "используйте строчную ASCII IDNA A-label форму",
        });
    }
    for label in host.split('.') {
        if label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-') {
            return Err(AddressError::InvalidHostname {
                reason: "некорректная DNS-метка",
            });
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
        {
            return Err(AddressError::InvalidHostname {
                reason: "имя хоста должно быть в строчном ASCII/IDNA",
            });
        }
    }
    Ok(())
}

/// Проверяет каноническую форму префикса `base_path` (`B54`).
///
/// Пустое значение означает корень хоста. Иначе допускаются сегменты
/// `[A-Za-z0-9][A-Za-z0-9_-]*` через `/` без крайних `/` общей длиной `<= 128`.
pub fn validate_base_path(path: &str) -> Result<(), AddressError> {
    if path.is_empty() {
        return Ok(());
    }
    if path.len() > MAX_BASE_PATH_LENGTH {
        return Err(AddressError::InvalidBasePath {
            reason: "длина превышает 128 символов",
        });
    }
    if path.starts_with('/') || path.ends_with('/') {
        return Err(AddressError::InvalidBasePath {
            reason: "не должен начинаться или заканчиваться на '/'",
        });
    }
    for segment in path.split('/') {
        if segment.is_empty() {
            return Err(AddressError::InvalidBasePath {
                reason: "не должен содержать пустых сегментов",
            });
        }
        for (idx, b) in segment.bytes().enumerate() {
            let valid = b.is_ascii_alphanumeric() || ((b == b'-' || b == b'_') && idx > 0);
            if !valid {
                return Err(AddressError::InvalidBasePath {
                    reason: "сегменты должны соответствовать [A-Za-z0-9][A-Za-z0-9_-]*",
                });
            }
        }
    }
    Ok(())
}

/// Возвращает сетевой префикс веб-прокси, всегда ограниченный `/` с обеих сторон (`B54`).
pub fn wire_base(base_path: &str) -> String {
    if base_path.is_empty() {
        "/".to_owned()
    } else {
        format!("/{base_path}/")
    }
}

/// Разбивает одиночный домен или список доменов через запятую (`B26`, `B95`).
pub fn split_public_hostnames(raw: &str) -> Vec<String> {
    raw.split(',')
        .map(str::trim)
        .filter(|part| !part.is_empty())
        .map(ToOwned::to_owned)
        .collect()
}

/// Проверяет один или несколько публичных доменов через запятую (FQDN, не IP, `B95`).
pub fn validate_public_hostnames(raw: &str) -> Result<Vec<String>, AddressError> {
    let hosts = split_public_hostnames(raw);
    if hosts.is_empty() {
        return Err(AddressError::Empty);
    }
    for host in &hosts {
        if host.parse::<IpAddr>().is_ok() {
            return Err(AddressError::IpNotAllowed);
        }
        if !is_valid_wizard_fqdn(host) {
            return Err(AddressError::InvalidHostname {
                reason: "некорректный формат публичного домена",
            });
        }
    }
    Ok(hosts)
}

/// Проверяет прямой адрес MTProto: допускается валидный IP или FQDN (`B95`).
pub fn validate_direct_host(raw: &str) -> Result<DirectHost, AddressError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AddressError::Empty);
    }
    if let Ok(ip) = trimmed.parse::<IpAddr>() {
        return Ok(DirectHost::Ip(ip));
    }
    if is_valid_wizard_fqdn(trimmed) {
        return Ok(DirectHost::Domain(trimmed.to_owned()));
    }
    Err(AddressError::InvalidDirectHost)
}

/// Проверяет домен маскировки Fake-TLS SNI: обязателен FQDN, IP запрещён (`B95`, `B104`).
pub fn validate_tls_domain(raw: &str) -> Result<String, AddressError> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return Err(AddressError::Empty);
    }
    if trimmed.parse::<IpAddr>().is_ok() {
        return Err(AddressError::IpNotAllowed);
    }
    if !is_valid_wizard_fqdn(trimmed) {
        return Err(AddressError::InvalidHostname {
            reason: "некорректный домен маскировки TLS",
        });
    }
    Ok(trimmed.to_owned())
}

/// Проверяет числовой loopback-адрес вида `127.0.0.1:8084` или `[::1]:8084` (`B53`).
pub fn parse_loopback_socket_addr(raw: &str) -> Result<SocketAddr, AddressError> {
    let addr: SocketAddr = raw
        .trim()
        .parse()
        .map_err(|_| AddressError::InvalidLoopbackAddress)?;
    if !addr.ip().is_loopback() || addr.port() == 0 {
        return Err(AddressError::InvalidLoopbackAddress);
    }
    Ok(addr)
}

/// Проверяет голый loopback HTTP URL вида `http://<числовой-loopback>:<порт>` (`B8`, `B55`).
///
/// Путь, параметры запроса, фрагмент, логин/пароль и нечисловой хост (`localhost`) отклоняются.
pub fn parse_loopback_http_upstream(raw: &str) -> Result<SocketAddr, AddressError> {
    let trimmed = raw.trim();
    let Some(rest) = trimmed.strip_prefix("http://") else {
        return Err(AddressError::InvalidLoopbackHttpUpstream);
    };
    if rest.is_empty()
        || rest
            .chars()
            .any(|c| matches!(c, '/' | '?' | '#' | '@' | ' ' | '\t' | '\r' | '\n'))
    {
        return Err(AddressError::InvalidLoopbackHttpUpstream);
    }
    let addr: SocketAddr = rest
        .parse()
        .map_err(|_| AddressError::InvalidLoopbackHttpUpstream)?;
    if !addr.ip().is_loopback() || addr.port() == 0 {
        return Err(AddressError::InvalidLoopbackHttpUpstream);
    }
    Ok(addr)
}

/// Сверяет, указывают ли два loopback-адреса на один и тот же IP и порт (`B55`).
pub fn is_same_loopback_upstream(upstream_url: &str, listen_addr: &str) -> bool {
    let (Ok(up), Ok(listen)) = (
        parse_loopback_http_upstream(upstream_url),
        parse_loopback_socket_addr(listen_addr),
    ) else {
        return false;
    };
    up == listen
}

/// Оценивает политики адресов для прямого адреса MTProto без сетевых вызовов (`B96`, `B97`, `B104`).
///
/// Принимает заранее полученные DNS-адреса (при проверке домена) и контекст KeenDNS/WAN из ядра.
pub fn evaluate_direct_host_policy(
    direct_host: &str,
    resolved_addrs: &[IpAddr],
    keendns: Option<&KeenDnsPolicyContext>,
) -> Vec<AddressFinding> {
    let mut findings = Vec::new();
    let host = direct_host.trim();
    if host.is_empty() {
        return findings;
    }

    if let Some(ctx) = keendns
        && is_cloud_keendns_host(host, ctx)
    {
        findings.push(AddressFinding {
            code: AddressFindingCode::CloudKeenDnsForbidden,
            severity: PolicySeverity::Blocked,
            message: format!(
                "домен {host} работает в облачном режиме KeenDNS (только HTTP/HTTPS), прямой MTProto невозможен"
            ),
        });
    } else if is_private_or_cgnat_ip_str(host) {
        findings.push(AddressFinding {
            code: AddressFindingCode::PrivateOrCgnatDirectHost,
            severity: PolicySeverity::Warning,
            message: format!(
                "прямой адрес MTProto ({host}) относится к приватной или CGNAT-подсети"
            ),
        });
    } else {
        let is_domain = host.parse::<IpAddr>().is_err();
        let effective_addrs: Vec<IpAddr> = if is_domain {
            resolved_addrs.to_vec()
        } else {
            host.parse::<IpAddr>().into_iter().collect()
        };

        let mut v4_addrs = Vec::new();
        let mut has_v6 = false;
        for addr in effective_addrs {
            match addr {
                IpAddr::V4(v4) => v4_addrs.push(v4),
                IpAddr::V6(v6) => {
                    if let Some(mapped) = v6.to_ipv4_mapped() {
                        v4_addrs.push(mapped);
                    } else {
                        has_v6 = true;
                    }
                }
            }
        }

        if has_v6 {
            findings.push(AddressFinding {
                code: AddressFindingCode::Ipv6OnIpv4OnlyWanRule,
                severity: PolicySeverity::Warning,
                message: format!(
                    "у прямого адреса {host} есть IPv6, а правило WAN-файрвола открывается только для IPv4"
                ),
            });
        }

        if is_domain
            && let Some(ctx) = keendns
            && !ctx.wan_private
            && let Ok(wan_ip) = ctx.wan_address.trim().parse::<IpAddr>()
            && let IpAddr::V4(wan_v4) = wan_ip
            && !v4_addrs.is_empty()
            && !v4_addrs.contains(&wan_v4)
        {
            let listed = v4_addrs
                .iter()
                .map(ToString::to_string)
                .collect::<Vec<_>>()
                .join(", ");
            findings.push(AddressFinding {
                code: AddressFindingCode::DnsWanIpMismatch,
                severity: PolicySeverity::Warning,
                message: format!("домен {host} указывает на {listed}, а адрес WAN роутера — {wan_v4}"),
            });
        }
    }

    if let Some(ctx) = keendns
        && ctx.wan_private
    {
        findings.push(AddressFinding {
            code: AddressFindingCode::GrayWanAddress,
            severity: PolicySeverity::Warning,
            message: "на WAN-интерфейсе роутера серый (приватный/CGNAT) адрес".to_owned(),
        });
    }

    findings
}

/// Проверка FQDN по правилам мастера (`^([a-zA-Z0-9]([a-zA-Z0-9-]{0,61}[a-zA-Z0-9])?\.)+[a-zA-Z]{2,}$`).
fn is_valid_wizard_fqdn(host: &str) -> bool {
    if host.is_empty() || host.len() > 253 || !host.is_ascii() {
        return false;
    }
    let labels: Vec<&str> = host.split('.').collect();
    if labels.len() < 2 {
        return false;
    }
    let Some((tld, rest)) = labels.split_last() else {
        return false;
    };
    if tld.len() < 2 || !tld.bytes().all(|b| b.is_ascii_alphabetic()) {
        return false;
    }
    for label in rest {
        if label.is_empty() || label.len() > 63 || label.starts_with('-') || label.ends_with('-') {
            return false;
        }
        if !label
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        {
            return false;
        }
    }
    true
}
