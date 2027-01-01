//! Живые данные клиентов (B29): netlink по интерфейсу сервера и накопленный трафик (B30). Без RCI и exec;
//! читается только по запросу — без зрителя чтений нет.

use std::collections::BTreeMap;
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::{SystemTime, UNIX_EPOCH};

use awgm_net::wgnl::{Family, HANDSHAKE_FRESH, Keys, PeerStat, WgError, WgKeys};
use awgm_proto::keys::key_bytes;
use awgm_proto::log;
use awgm_proto::name::OwnId;
use serde::Serialize;

use crate::card;
use crate::data::Server;
use crate::ops::St;
use crate::traffic::Traffic;

/// Связь и трафик одного клиента; секретов нет (B7).
#[derive(Serialize)]
pub struct Stat {
    pub online: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    handshake: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    endpoint: Option<String>,
    /// Накопленное (B30).
    rx: u64,
    tx: u64,
}

/// По id клиента.
pub type Stats = BTreeMap<String, Stat>;

/// Что показало последнее чтение: по id клиента — на связи ли он и когда было рукопожатие.
pub type Last = BTreeMap<String, (bool, Option<u64>)>;

pub struct Live {
    wg: Arc<dyn WgKeys>,
    /// Замок держится и на чтении: ответ, применённый позже более свежего, сошёл бы за обнуление.
    traffic: Mutex<BTreeMap<(OwnId, String), Traffic>>,
    /// Для тех, кто сам не читает: карточка и диагностика.
    last: Mutex<BTreeMap<OwnId, Last>>,
}

impl Live {
    pub fn new(wg: Arc<dyn WgKeys>) -> Live {
        Live { wg, traffic: Mutex::default(), last: Mutex::default() }
    }

    /// Закрытый ключ сервера и PSK клиентов: настройки роутера их не отдают. `None` — не прочитаны.
    pub async fn keys(&self, dev: &str) -> Option<Keys> {
        let (wg, name) = (self.wg.clone(), dev.to_owned());
        let read = tokio::task::spawn_blocking(move || wg.keys(Family::Wireguard, &name)).await.ok()?;
        read.inspect_err(|e| log::warn(format_args!("{dev}: ключи не прочитаны: {e}"))).ok()
    }

    /// `None` — чтений не было, последнее не удалось или интерфейса не было.
    pub fn last(&self, server: &OwnId) -> Option<Last> {
        self.lasts().get(server).cloned()
    }

    fn lasts(&self) -> MutexGuard<'_, BTreeMap<OwnId, Last>> {
        // Под замком только вставка, снятие и чтение: отравить его нечем.
        self.last.lock().expect("чтения целы")
    }

    /// Блокирующий. `None` — прочитать не удалось: учёт не меняется. `reset` — клиент, чей итог начать с нуля.
    fn read(&self, server: &Server, dev: &str, now: u64, reset: Option<&str>) -> Option<Stats> {
        // Под замком только чтение netlink и арифметика: отравить его нечем.
        let mut traffic = self.traffic.lock().expect("учёт цел");
        let mut present = true;
        let read = match self.wg.peers(Family::Wireguard, dev) {
            Ok(read) => Some(read),
            // Интерфейса нет или он погашен: на связи никого, счётчиков не видно.
            Err(WgError::NoDevice) => {
                present = false;
                Some(Vec::new())
            }
            Err(e) => {
                log::warn(format_args!("{dev}: клиенты сервера не прочитаны: {e}"));
                None
            }
        };
        let mut stats = Stats::new();
        for peer in &server.peers {
            let key = key_bytes(&peer.public_key);
            let seen: Option<&PeerStat> = read.iter().flatten().find(|p| key == Some(p.public_key));
            let total = traffic.entry((server.id.clone(), peer.id.clone())).or_default();
            if let Some(p) = seen {
                *total = Traffic { rx: total.rx.observe(p.rx), tx: total.tx.observe(p.tx) };
            }
            if reset == Some(peer.id.as_str()) {
                *total = Traffic { rx: total.rx.reset(), tx: total.tx.reset() };
            }
            let handshake = seen.and_then(|p| p.last_handshake);
            stats.insert(peer.id.clone(), Stat {
                online: peer.enabled && handshake.is_some_and(|at| now.saturating_sub(at) < HANDSHAKE_FRESH.as_secs()),
                handshake,
                endpoint: seen.and_then(|p| p.endpoint).map(|a| a.to_string()),
                rx: total.rx.total,
                tx: total.tx.total,
            });
        }
        if present && read.is_some() {
            let last = stats.iter().map(|(id, s)| (id.clone(), (s.online, s.handshake))).collect();
            self.lasts().insert(server.id.clone(), last);
        } else {
            self.lasts().remove(&server.id);
        }
        read.map(|_| stats)
    }
}

/// Unix-секунды: ими меряется возраст рукопожатия.
pub fn unix_now() -> u64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Клиенты одного сервера. `None` — сервера или его интерфейса в записи нет либо netlink отказал. Клиентов
/// нет — читать нечего.
pub async fn read(st: &St, id: &OwnId, now: u64, reset: Option<String>) -> Option<Stats> {
    let data = st.store.get();
    let server = data.server(id).ok()?;
    let dev = data.owned.get(id)?.link.kernel.clone();
    if server.peers.is_empty() {
        return Some(Stats::new());
    }
    let before = st.live.last(id);
    let (live, server) = (st.live.clone(), server.clone());
    let stats = tokio::task::spawn_blocking(move || live.read(&server, &dev, now, reset.as_deref())).await.ok()?;
    if st.live.last(id) != before {
        card::refresh(st, "live").await;
    }
    stats
}
