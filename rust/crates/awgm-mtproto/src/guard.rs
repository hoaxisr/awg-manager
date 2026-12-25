//! Учёт активных клиентских соединений и немедленный отзыв сессий при остановке (`B40`, `B41`).
//!
//! Замок `inner` — строго листовой: все вызовы `CancellationToken::cancel()`
//! выполняются только после освобождения мьютекса.

use std::collections::HashMap;
use std::net::{IpAddr, Ipv6Addr, SocketAddr};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portable_atomic::{AtomicU64, Ordering};
use tokio_util::sync::CancellationToken;

/// Охлаждение вытесненного IP по умолчанию.
pub const DEFAULT_EVICT_COOLDOWN: Duration = Duration::from_secs(15);
const MAX_IP_SLOTS_PER_CLIENT: usize = 128;

/// Тип соединения (прямой Fake-TLS или локальный raw/web).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnKind {
    Direct,
    Web,
}

/// Спецификация допущенного клиента.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientSpec {
    pub id: String,
    /// `0` — без ограничения числа уникальных активных IP.
    pub max_ips: u32,
}

/// Нормализация идентификатора клиента (обрезанный нижний регистр).
pub fn normalize_client_id(id: &str) -> String {
    id.trim().to_ascii_lowercase()
}

fn parse_client_ip(raw: &str) -> Option<IpAddr> {
    let trimmed = raw.trim();
    if trimmed.is_empty() || trimmed.len() > 64 {
        return None;
    }
    if let Ok(sa) = trimmed.parse::<SocketAddr>() {
        return Some(sa.ip());
    }
    let clean = trimmed
        .strip_prefix('[')
        .and_then(|s| s.strip_suffix(']'))
        .unwrap_or(trimmed);
    if let Ok(ip) = clean.parse::<IpAddr>() {
        return Some(ip);
    }
    if let Some((host, port_s)) = clean.rsplit_once(':')
        && port_s.parse::<u16>().is_ok()
        && let Ok(ip) = host.parse::<IpAddr>()
    {
        return Some(ip);
    }
    None
}

fn normalize_client_ip(raw: &str) -> String {
    match parse_client_ip(raw) {
        Some(IpAddr::V4(v4)) => v4.to_string(),
        Some(IpAddr::V6(v6)) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4.to_string();
            }
            let oct = v6.octets();
            let is_link_local = oct[0] == 0xfe && (oct[1] & 0xc0) == 0x80;
            if v6.is_loopback() || is_link_local {
                return v6.to_string();
            }
            Ipv6Addr::from([
                oct[0], oct[1], oct[2], oct[3], oct[4], oct[5], oct[6], oct[7], 0, 0, 0, 0, 0, 0,
                0, 0,
            ])
            .to_string()
        }
        None => "unknown".to_owned(),
    }
}

#[derive(Debug)]
struct ActiveConnEntry {
    kind: ConnKind,
    cancel: CancellationToken,
}

#[derive(Debug)]
struct IpSlot {
    generation: u64,
    first_seen_ms: u64,
    last_seen_ms: u64,
    evicted_until_ms: u64,
    conns: HashMap<u64, ActiveConnEntry>,
}

impl IpSlot {
    fn is_active(&self) -> bool {
        !self.conns.is_empty()
    }
}

#[derive(Debug)]
struct ClientRecord {
    in_config: bool,
    max_ips: u32,
    direct_conns: u32,
    web_conns: u32,
    ip_slots: HashMap<String, IpSlot>,
    active_ip_count: usize,
}

impl ClientRecord {
    fn new(max_ips: u32) -> Self {
        Self {
            in_config: true,
            max_ips,
            direct_conns: 0,
            web_conns: 0,
            ip_slots: HashMap::new(),
            active_ip_count: 0,
        }
    }

    fn active_conns(&self) -> u32 {
        self.direct_conns.saturating_add(self.web_conns)
    }

    fn inc_kind(&mut self, kind: ConnKind) {
        match kind {
            ConnKind::Direct => self.direct_conns = self.direct_conns.saturating_add(1),
            ConnKind::Web => self.web_conns = self.web_conns.saturating_add(1),
        }
    }

    fn dec_kind(&mut self, kind: ConnKind) {
        match kind {
            ConnKind::Direct => self.direct_conns = self.direct_conns.saturating_sub(1),
            ConnKind::Web => self.web_conns = self.web_conns.saturating_sub(1),
        }
    }

    fn evict_slot_by_ip(
        &mut self,
        ip: &str,
        cd_until: u64,
        next_gen: &AtomicU64,
        to_cancel: &mut Vec<CancellationToken>,
    ) {
        let remove = if let Some(slot) = self.ip_slots.get_mut(ip) {
            if !slot.is_active() {
                false
            } else {
                let drained = std::mem::take(&mut slot.conns);
                self.active_ip_count = self.active_ip_count.saturating_sub(1);
                slot.generation = next_gen.fetch_add(1, Ordering::Relaxed) + 1;
                slot.evicted_until_ms = cd_until;
                for (_, entry) in drained {
                    self.dec_kind(entry.kind);
                    to_cancel.push(entry.cancel);
                }
                cd_until == 0
            }
        } else {
            false
        };
        if remove {
            self.ip_slots.remove(ip);
        }
    }

    fn evict_down_to(
        &mut self,
        target_active_ips: usize,
        cd_until: u64,
        next_gen: &AtomicU64,
        to_cancel: &mut Vec<CancellationToken>,
    ) {
        if self.active_ip_count <= target_active_ips {
            return;
        }
        if target_active_ips == 0 {
            let active_ips: Vec<String> = self
                .ip_slots
                .iter()
                .filter(|(_, s)| s.is_active())
                .map(|(ip, _)| ip.clone())
                .collect();
            for ip in active_ips {
                self.evict_slot_by_ip(&ip, cd_until, next_gen, to_cancel);
            }
            return;
        }
        let to_evict = self.active_ip_count - target_active_ips;
        let mut cands: Vec<(u64, u64, String)> = self
            .ip_slots
            .iter()
            .filter(|(_, s)| s.is_active())
            .map(|(ip, s)| (s.last_seen_ms, s.first_seen_ms, ip.clone()))
            .collect();
        if cands.len() > to_evict {
            cands.select_nth_unstable(to_evict - 1);
            cands.truncate(to_evict);
        }
        for (_, _, ip) in cands {
            self.evict_slot_by_ip(&ip, cd_until, next_gen, to_cancel);
        }
    }
}

/// Ошибка допуска соединения.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum AcquireError {
    UnknownClient,
    CooldownActive,
    CapacityExceeded,
}

/// RAII-аренда активного соединения; при `Drop` освобождает слот.
#[derive(Debug)]
pub struct ClientLease {
    guard: Arc<ServerClientGuard>,
    client_id: String,
    norm_ip: String,
    slot_gen: u64,
    conn_id: u64,
    cancel: CancellationToken,
    released: bool,
}

impl ClientLease {
    pub fn cancel_token(&self) -> CancellationToken {
        self.cancel.clone()
    }

    pub fn touch(&self) {
        self.guard
            .touch_slot(&self.client_id, &self.norm_ip, self.slot_gen);
    }
}

impl Drop for ClientLease {
    fn drop(&mut self) {
        if !self.released {
            self.released = true;
            self.guard
                .release(&self.client_id, &self.norm_ip, self.slot_gen, self.conn_id);
        }
    }
}

/// Листовой предохранитель и счётчик активных соединений исполнителя MTProto.
pub struct ServerClientGuard {
    cooldown_ms: u64,
    origin: Instant,
    next_gen: AtomicU64,
    next_conn_id: AtomicU64,
    clients: Mutex<HashMap<String, ClientRecord>>,
}

impl std::fmt::Debug for ServerClientGuard {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ServerClientGuard")
            .field("cooldown_ms", &self.cooldown_ms)
            .finish()
    }
}

impl ServerClientGuard {
    pub fn new(cooldown: Duration) -> Arc<Self> {
        Arc::new(Self {
            cooldown_ms: cooldown.as_millis().min(u64::MAX as u128) as u64,
            origin: Instant::now(),
            next_gen: AtomicU64::new(1),
            next_conn_id: AtomicU64::new(1),
            clients: Mutex::new(HashMap::new()),
        })
    }

    fn now_ms(&self) -> u64 {
        self.origin.elapsed().as_millis().min(u64::MAX as u128) as u64 + 1
    }

    /// Синхронизирует список разрешённых клиентов; удалённые немедленно отменяются.
    pub fn sync_clients(&self, specs: &[ClientSpec]) {
        let now_ms = self.now_ms();
        let mut to_cancel = Vec::new();
        {
            let mut clients = self
                .clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for rec in clients.values_mut() {
                rec.in_config = false;
            }
            for spec in specs {
                let cid = normalize_client_id(&spec.id);
                if cid.is_empty() {
                    continue;
                }
                let rec = clients
                    .entry(cid)
                    .or_insert_with(|| ClientRecord::new(spec.max_ips));
                rec.in_config = true;
                rec.max_ips = spec.max_ips;
                if rec.max_ips == 0 {
                    for slot in rec.ip_slots.values_mut() {
                        slot.evicted_until_ms = 0;
                    }
                    rec.ip_slots.retain(|_, s| s.is_active());
                }
            }
            for rec in clients.values_mut() {
                if !rec.in_config {
                    rec.evict_down_to(0, 0, &self.next_gen, &mut to_cancel);
                } else if rec.max_ips > 0 {
                    let cd_until = now_ms.saturating_add(self.cooldown_ms);
                    rec.evict_down_to(rec.max_ips as usize, cd_until, &self.next_gen, &mut to_cancel);
                }
            }
            clients.retain(|_, rec| rec.in_config || rec.active_conns() > 0);
        }
        for tok in to_cancel {
            tok.cancel();
        }
    }

    /// Допускает новое соединение и возвращает RAII-аренду с токеном отмены.
    pub fn acquire(
        self: &Arc<Self>,
        client_id: &str,
        raw_ip: &str,
        kind: ConnKind,
    ) -> Result<ClientLease, AcquireError> {
        let cid = normalize_client_id(client_id);
        let norm_ip = normalize_client_ip(raw_ip);
        let now_ms = self.now_ms();
        let conn_id = self.next_conn_id.fetch_add(1, Ordering::Relaxed);
        let cancel = CancellationToken::new();
        let mut to_cancel = Vec::new();

        let slot_gen = {
            let mut clients = self
                .clients
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let Some(rec) = clients.get_mut(&cid) else {
                return Err(AcquireError::UnknownClient);
            };
            if !rec.in_config {
                return Err(AcquireError::UnknownClient);
            }
            rec.ip_slots
                .retain(|_, slot| slot.is_active() || slot.evicted_until_ms > now_ms);

            if let Some(existing) = rec.ip_slots.get_mut(&norm_ip) {
                if !existing.is_active() && rec.max_ips > 0 && existing.evicted_until_ms > now_ms {
                    return Err(AcquireError::CooldownActive);
                }
                let became_active = !existing.is_active();
                if became_active {
                    existing.generation = self.next_gen.fetch_add(1, Ordering::Relaxed) + 1;
                    existing.first_seen_ms = now_ms;
                    existing.evicted_until_ms = 0;
                }
                existing.last_seen_ms = now_ms;
                existing.conns.insert(
                    conn_id,
                    ActiveConnEntry {
                        kind,
                        cancel: cancel.clone(),
                    },
                );
                let slot_gen = existing.generation;
                if became_active {
                    rec.active_ip_count += 1;
                }
                rec.inc_kind(kind);
                slot_gen
            } else {
                if rec.max_ips > 0 {
                    let cd_until = now_ms.saturating_add(self.cooldown_ms);
                    rec.evict_down_to(
                        (rec.max_ips as usize).saturating_sub(1),
                        cd_until,
                        &self.next_gen,
                        &mut to_cancel,
                    );
                }
                if rec.ip_slots.len() >= MAX_IP_SLOTS_PER_CLIENT {
                    if let Some(oldest_cd_ip) = rec
                        .ip_slots
                        .iter()
                        .filter(|(_, s)| !s.is_active())
                        .min_by_key(|(_, s)| s.evicted_until_ms)
                        .map(|(ip, _)| ip.clone())
                    {
                        rec.ip_slots.remove(&oldest_cd_ip);
                    } else if rec.max_ips == 0 {
                        rec.evict_down_to(
                            MAX_IP_SLOTS_PER_CLIENT - 1,
                            0,
                            &self.next_gen,
                            &mut to_cancel,
                        );
                    } else {
                        return Err(AcquireError::CapacityExceeded);
                    }
                }
                let slot_gen = self.next_gen.fetch_add(1, Ordering::Relaxed) + 1;
                let mut conns = HashMap::with_capacity(1);
                conns.insert(
                    conn_id,
                    ActiveConnEntry {
                        kind,
                        cancel: cancel.clone(),
                    },
                );
                rec.ip_slots.insert(
                    norm_ip.clone(),
                    IpSlot {
                        generation: slot_gen,
                        first_seen_ms: now_ms,
                        last_seen_ms: now_ms,
                        evicted_until_ms: 0,
                        conns,
                    },
                );
                rec.active_ip_count += 1;
                rec.inc_kind(kind);
                slot_gen
            }
        };

        for tok in to_cancel {
            tok.cancel();
        }

        Ok(ClientLease {
            guard: Arc::clone(self),
            client_id: cid,
            norm_ip,
            slot_gen,
            conn_id,
            cancel,
            released: false,
        })
    }

    /// Суммарное число активных соединений по всем пользователям (`B41`).
    pub fn active_connections_total(&self) -> u64 {
        let clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        clients.values().map(|rec| u64::from(rec.active_conns())).sum()
    }

    fn touch_slot(&self, client_id: &str, norm_ip: &str, slot_gen: u64) {
        let now_ms = self.now_ms();
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(rec) = clients.get_mut(client_id)
            && let Some(slot) = rec.ip_slots.get_mut(norm_ip)
            && slot.generation == slot_gen
        {
            slot.last_seen_ms = now_ms;
        }
    }

    fn release(&self, client_id: &str, norm_ip: &str, slot_gen: u64, conn_id: u64) {
        let mut clients = self
            .clients
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let remove_client = if let Some(rec) = clients.get_mut(client_id) {
            let (removed_kind, became_inactive, remove_slot) =
                if let Some(slot) = rec.ip_slots.get_mut(norm_ip) {
                    if slot.generation == slot_gen {
                        let (kind, inactive) = if let Some(entry) = slot.conns.remove(&conn_id) {
                            (Some(entry.kind), !slot.is_active())
                        } else {
                            (None, false)
                        };
                        let drop_slot = !slot.is_active() && slot.evicted_until_ms == 0;
                        (kind, inactive, drop_slot)
                    } else {
                        (None, false, false)
                    }
                } else {
                    (None, false, false)
                };
            if let Some(kind) = removed_kind {
                rec.dec_kind(kind);
                if became_inactive {
                    rec.active_ip_count = rec.active_ip_count.saturating_sub(1);
                }
            }
            if remove_slot {
                rec.ip_slots.remove(norm_ip);
            }
            !rec.in_config && rec.active_conns() == 0
        } else {
            false
        };
        if remove_client {
            clients.remove(client_id);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::time::Duration;

    use super::{ClientSpec, ConnKind, ServerClientGuard};

    #[test]
    fn sync_empty_cancels_active_leases_and_zeroes_total() {
        let guard = ServerClientGuard::new(Duration::from_secs(15));
        guard.sync_clients(&[ClientSpec {
            id: "u1".to_owned(),
            max_ips: 0,
        }]);
        let lease = guard.acquire("u1", "127.0.0.1", ConnKind::Direct).unwrap();
        let token = lease.cancel_token();
        assert_eq!(guard.active_connections_total(), 1);
        assert!(!token.is_cancelled());

        guard.sync_clients(&[]);
        assert!(token.is_cancelled());
        assert_eq!(guard.active_connections_total(), 0);
        drop(lease);
        assert_eq!(guard.active_connections_total(), 0);
    }
}
