//! Исходящие каналы (`direct` / `socks5`), взвешенный пул выбора без повторений
//! с 20-секундным охлаждением (`B32`, `B35`) и асинхронный `EgressOutbound`.

use std::future::Future;
use std::net::{IpAddr, SocketAddr};
use std::pin::Pin;
use std::sync::Mutex;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

use crate::config::SecretString;
use crate::dial::dial_upstream;
use crate::util::TargetAddr;

/// Максимальная длина имени интерфейса в настройках upstream (`B32`).
pub const MAX_UPSTREAM_DEVICE_LEN: usize = 32;
/// Длительность охлаждения отказавшего канала (`B35`).
pub const UPSTREAM_COOLDOWN_SECS: i64 = 20;
/// Таймаут одной попытки при одном канале (`B35`).
pub const UPSTREAM_SINGLE_ATTEMPT_TIMEOUT_SECS: u64 = 10;
/// Таймаут одной попытки при нескольких каналах (`B35`).
pub const UPSTREAM_MULTI_ATTEMPT_TIMEOUT_SECS: u64 = 5;
/// Максимальный вес канала (`B32`, `B35`).
pub const MAX_UPSTREAM_POOL_WEIGHT: u32 = 65_535;
/// Верхняя граница числа записей в пуле (`B35`).
pub const MAX_UPSTREAM_POOL_ENTRIES: usize = 64;

/// Тип исходящего канала (`B32`).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum UpstreamKind {
    Direct,
    Socks5,
}

/// Описание исходящего канала в `mtproto-runtime.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub struct UpstreamSpec {
    #[serde(default)]
    pub id: String,
    pub kind: UpstreamKind,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub device: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub address: String,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub username: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub password: Option<SecretString>,
    #[serde(default)]
    pub weight: u32,
    #[serde(default)]
    pub enabled: bool,
}

pub(crate) fn is_valid_upstream_device_name(dev: &str) -> bool {
    !dev.is_empty()
        && dev.len() <= MAX_UPSTREAM_DEVICE_LEN
        && !dev
            .chars()
            .any(|c| matches!(c, ' ' | '\t' | '\r' | '\n' | '/'))
}

fn is_valid_host_port(raw: &str) -> bool {
    if raw.is_empty() {
        return false;
    }
    let (host, port_str) = if let Some(rest) = raw.strip_prefix('[') {
        let Some((ipv6, after)) = rest.split_once(']') else {
            return false;
        };
        if ipv6.parse::<IpAddr>().is_err() {
            return false;
        }
        let Some(port_str) = after.strip_prefix(':') else {
            return false;
        };
        (ipv6, port_str)
    } else {
        let Some((host, port_str)) = raw.rsplit_once(':') else {
            return false;
        };
        if host.is_empty() || host.contains(':') || host.chars().any(|c| c.is_whitespace()) {
            return false;
        }
        (host, port_str)
    };
    if host.is_empty() || port_str.is_empty() {
        return false;
    }
    matches!(port_str.parse::<u16>(), Ok(1..=65535))
}

/// Нормализует список исходящих каналов (`B32`).
pub fn normalize_upstreams(list: &[UpstreamSpec]) -> Vec<UpstreamSpec> {
    list.iter()
        .enumerate()
        .map(|(idx, u)| {
            let mut dev = u.device.trim().to_owned();
            if dev == "direct" {
                dev.clear();
            }
            let id = {
                let trimmed = u.id.trim();
                if trimmed.is_empty() {
                    format!("up-{}", idx + 1)
                } else {
                    trimmed.to_owned()
                }
            };
            let weight = if u.weight == 0 { 1 } else { u.weight };
            let password = u.password.clone().filter(|p| !p.is_empty());
            UpstreamSpec {
                id,
                kind: u.kind,
                device: dev,
                address: u.address.trim().to_owned(),
                username: u.username.trim().to_owned(),
                password,
                weight,
                enabled: u.enabled,
            }
        })
        .collect()
}

/// Строго проверяет список исходящих каналов (`B32`).
pub fn validate_upstreams(list: &[UpstreamSpec]) -> Result<(), &'static str> {
    if list.is_empty() {
        return Ok(());
    }
    let mut enabled_count = 0usize;
    for u in list {
        let weight = if u.weight == 0 { 1 } else { u.weight };
        if !(1..=MAX_UPSTREAM_POOL_WEIGHT).contains(&weight) {
            return Err("invalid_config");
        }
        match u.kind {
            UpstreamKind::Direct => {
                let dev = u.device.trim();
                if !dev.is_empty() && dev != "direct" && !is_valid_upstream_device_name(dev) {
                    return Err("invalid_config");
                }
            }
            UpstreamKind::Socks5 => {
                if !is_valid_host_port(u.address.trim()) {
                    return Err("invalid_config");
                }
            }
        }
        if u.enabled {
            enabled_count += 1;
        }
    }
    if enabled_count == 0 {
        return Err("invalid_config");
    }
    Ok(())
}

/// Запись активного канала в пуле выбора (`B35`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamPoolEntry {
    spec: UpstreamSpec,
    cooldown_until_secs: Option<i64>,
}

impl UpstreamPoolEntry {
    pub fn spec(&self) -> &UpstreamSpec {
        &self.spec
    }

    pub fn effective_weight(&self) -> u32 {
        self.spec.weight.clamp(1, MAX_UPSTREAM_POOL_WEIGHT)
    }

    pub fn is_cooling(&self, now_secs: i64) -> bool {
        self.cooldown_until_secs
            .is_some_and(|until| until > now_secs)
    }
}

/// Взвешенный пул выбора исходящих каналов без повторений (`B35`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct UpstreamSelectionPool {
    entries: Vec<UpstreamPoolEntry>,
}

impl UpstreamSelectionPool {
    pub fn new(upstreams: &[UpstreamSpec]) -> Self {
        let mut entries: Vec<UpstreamPoolEntry> = normalize_upstreams(upstreams)
            .into_iter()
            .filter(|u| u.enabled)
            .take(MAX_UPSTREAM_POOL_ENTRIES)
            .map(|mut spec| {
                spec.weight = spec.weight.clamp(1, MAX_UPSTREAM_POOL_WEIGHT);
                UpstreamPoolEntry {
                    spec,
                    cooldown_until_secs: None,
                }
            })
            .collect();

        if entries.is_empty() {
            entries.push(UpstreamPoolEntry {
                spec: UpstreamSpec {
                    id: "up-1".to_owned(),
                    kind: UpstreamKind::Direct,
                    device: String::new(),
                    address: String::new(),
                    username: String::new(),
                    password: None,
                    weight: 1,
                    enabled: true,
                },
                cooldown_until_secs: None,
            });
        }

        Self { entries }
    }

    pub fn entries(&self) -> &[UpstreamPoolEntry] {
        &self.entries
    }

    pub fn per_attempt_timeout_secs(&self) -> u64 {
        if self.entries.len() <= 1 {
            UPSTREAM_SINGLE_ATTEMPT_TIMEOUT_SECS
        } else {
            UPSTREAM_MULTI_ATTEMPT_TIMEOUT_SECS
        }
    }

    pub fn mark_failure(&mut self, index: usize, now_secs: i64) {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.cooldown_until_secs = Some(now_secs.saturating_add(UPSTREAM_COOLDOWN_SECS));
        }
    }

    pub fn mark_success(&mut self, index: usize) {
        if let Some(entry) = self.entries.get_mut(index) {
            entry.cooldown_until_secs = None;
        }
    }

    pub fn select_order<F>(&self, now_secs: i64, mut pick_weight: F) -> Vec<usize>
    where
        F: FnMut(u64) -> u64,
    {
        if self.entries.len() <= 1 {
            return (0..self.entries.len()).collect();
        }

        let mut healthy = Vec::with_capacity(self.entries.len());
        let mut cooling = Vec::with_capacity(self.entries.len());
        for (idx, entry) in self.entries.iter().enumerate() {
            if entry.is_cooling(now_secs) {
                cooling.push(idx);
            } else {
                healthy.push(idx);
            }
        }

        let mut ordered = Vec::with_capacity(self.entries.len());
        while !healthy.is_empty() {
            let total_weight: u64 = healthy
                .iter()
                .map(|&idx| u64::from(self.entries[idx].effective_weight()))
                .fold(0u64, u64::saturating_add);
            let pick = pick_weight(total_weight) % total_weight;
            let mut acc = 0u64;
            let mut chosen_pos = healthy.len() - 1;
            for (pos, &idx) in healthy.iter().enumerate() {
                acc = acc.saturating_add(u64::from(self.entries[idx].effective_weight()));
                if pick < acc {
                    chosen_pos = pos;
                    break;
                }
            }
            ordered.push(healthy.remove(chosen_pos));
        }

        cooling.sort_by_key(|&idx| self.entries[idx].cooldown_until_secs);
        ordered.extend(cooling);
        ordered
    }
}

pub type BoxFuture<'a, T> = Pin<Box<dyn Future<Output = T> + Send + 'a>>;

pub trait AsyncReadWrite: AsyncRead + AsyncWrite + Send + Unpin + 'static {}

impl<T: AsyncRead + AsyncWrite + Send + Unpin + 'static> AsyncReadWrite for T {}

pub type ProxyStream = Box<dyn AsyncReadWrite>;

/// Контракт исходящего TCP-транспорта до Telegram DC / домена прикрытия.
pub trait Outbound: Send + Sync {
    fn dial_tcp<'a>(&'a self, target: &'a TargetAddr) -> BoxFuture<'a, Result<ProxyStream, String>>;
}

/// Исходящий транспорт `B35` с взвешенным failover, охлаждением и SOCKS5/SO_BINDTODEVICE.
pub struct EgressOutbound {
    pool: Mutex<UpstreamSelectionPool>,
    per_attempt_timeout: Duration,
}

impl EgressOutbound {
    pub fn new(upstreams: &[UpstreamSpec]) -> Self {
        let pool = UpstreamSelectionPool::new(upstreams);
        let per_attempt_timeout = Duration::from_secs(pool.per_attempt_timeout_secs());
        Self {
            pool: Mutex::new(pool),
            per_attempt_timeout,
        }
    }
}

impl Outbound for EgressOutbound {
    fn dial_tcp<'a>(&'a self, target: &'a TargetAddr) -> BoxFuture<'a, Result<ProxyStream, String>> {
        Box::pin(async move {
            let addrs = resolve_target(target).await?;
            let order: Vec<(usize, UpstreamSpec)> = {
                let pool = self
                    .pool
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                let now_secs = unix_now_secs();
                pool.select_order(now_secs, random_weight_pick)
                    .into_iter()
                    .filter_map(|index| {
                        pool.entries()
                            .get(index)
                            .map(|entry| (index, entry.spec().clone()))
                    })
                    .collect()
            };
            if order.is_empty() {
                return Err("нет доступных исходящих каналов".to_owned());
            }

            let mut last_error: Option<String> = None;
            for (index, spec) in order {
                let mut attempt_error: Option<String> = None;
                for addr in &addrs {
                    let spec_for_task = spec.clone();
                    let addr_for_task = *addr;
                    let timeout = self.per_attempt_timeout;
                    let joined = tokio::task::spawn_blocking(move || {
                        dial_upstream(&spec_for_task, addr_for_task, timeout)
                    })
                    .await;
                    match joined {
                        Ok(Ok(std_stream)) => {
                            let prepared = (|| -> std::io::Result<TcpStream> {
                                std_stream.set_nodelay(true)?;
                                std_stream.set_nonblocking(true)?;
                                TcpStream::from_std(std_stream)
                            })();
                            match prepared {
                                Ok(stream) => {
                                    let mut pool = self
                                        .pool
                                        .lock()
                                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                                    pool.mark_success(index);
                                    return Ok(Box::new(stream) as ProxyStream);
                                }
                                Err(err) => {
                                    attempt_error = Some(format!("ошибка сокета: {err}"));
                                    break;
                                }
                            }
                        }
                        Ok(Err(err)) => {
                            attempt_error = Some(err.to_string());
                        }
                        Err(err) => {
                            attempt_error = Some(format!("задача подключения: {err}"));
                        }
                    }
                }
                if let Some(err) = attempt_error {
                    last_error = Some(err);
                }
                let mut pool = self
                    .pool
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                pool.mark_failure(index, unix_now_secs());
            }

            Err(last_error.unwrap_or_else(|| "исходящее подключение не удалось".to_owned()))
        })
    }
}

async fn resolve_target(target: &TargetAddr) -> Result<Vec<SocketAddr>, String> {
    match target {
        TargetAddr::Ip(addr) => {
            if addr.port() == 0 {
                return Err("нулевой порт назначения".to_owned());
            }
            Ok(vec![*addr])
        }
        TargetAddr::Domain(host, port) => {
            if *port == 0 {
                return Err("нулевой порт назначения".to_owned());
            }
            let addrs: Vec<SocketAddr> = tokio::net::lookup_host((host.as_str(), *port))
                .await
                .map_err(|e| format!("DNS: {e}"))?
                .collect();
            if addrs.is_empty() {
                return Err("домен не имеет адресов".to_owned());
            }
            Ok(addrs)
        }
    }
}

fn random_weight_pick(total: u64) -> u64 {
    if total == 0 {
        return 0;
    }
    let mut bytes = [0u8; 8];
    if getrandom::getrandom(&mut bytes).is_ok() {
        u64::from_le_bytes(bytes) % total
    } else {
        0
    }
}

fn unix_now_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

#[cfg(test)]
mod tests {
    use super::{UpstreamKind, UpstreamSelectionPool, UpstreamSpec, validate_upstreams};

    fn direct(id: &str, weight: u32) -> UpstreamSpec {
        UpstreamSpec {
            id: id.to_owned(),
            kind: UpstreamKind::Direct,
            device: String::new(),
            address: String::new(),
            username: String::new(),
            password: None,
            weight,
            enabled: true,
        }
    }

    #[test]
    fn pool_prefers_healthy_then_orders_cooling_and_sets_timeouts() {
        let single = UpstreamSelectionPool::new(&[direct("a", 1)]);
        assert_eq!(single.per_attempt_timeout_secs(), 10);

        let mut pool = UpstreamSelectionPool::new(&[direct("a", 10), direct("b", 1)]);
        assert_eq!(pool.per_attempt_timeout_secs(), 5);
        assert_eq!(pool.select_order(100, |_| 0), vec![0, 1]);

        pool.mark_failure(0, 100);
        assert_eq!(pool.select_order(105, |_| 0), vec![1, 0]);
        assert_eq!(pool.select_order(125, |_| 0), vec![0, 1]);

        pool.mark_failure(0, 200);
        pool.mark_success(0);
        assert_eq!(pool.select_order(205, |_| 0), vec![0, 1]);
    }

    #[test]
    fn validate_upstreams_rejects_disabled_all_and_bad_socks5() {
        let mut disabled = direct("a", 1);
        disabled.enabled = false;
        assert!(validate_upstreams(&[disabled]).is_err());

        let bad_socks = UpstreamSpec {
            id: "s1".to_owned(),
            kind: UpstreamKind::Socks5,
            device: String::new(),
            address: "127.0.0.1:0".to_owned(),
            username: String::new(),
            password: None,
            weight: 1,
            enabled: true,
        };
        assert!(validate_upstreams(&[bad_socks]).is_err());
    }
}
