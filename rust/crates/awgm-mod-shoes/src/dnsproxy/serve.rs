//! The sockets of the proxy, its limits, and the wait for a shoes that is being
//! started again (B92, B94, B95, B97).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use awgm_net::accept::{self, Acceptor};
use awgm_net::{bind_udp_ahead, read_message, write_message};
use awgm_proto::log;
use tokio::net::{TcpStream, UdpSocket};
use tokio::runtime::Handle;
use tokio::sync::{Notify, watch};
use tokio::task::{JoinSet, yield_now};
use tokio::time::timeout;

use super::ask::{Lost, ask};
use super::limit::{Limit, Share};
use super::wire::{NOTIMP, SERVFAIL, fit, is_query, passes_rules, refusal, udp_size};
use crate::dnsredirect::plan::Ports;

/// Queries at work, of UDP and TCP together, and TCP clients (B97): in all, and
/// of one address.
const QUERIES: usize = 64;
const QUERIES_OF_ONE: usize = 48;
const CLIENTS: usize = 32;
const CLIENTS_OF_ONE: usize = 16;
/// One query from its reading to its answer (B94): 5 s are the resolver's, by
/// shoes, which then answers `SERVFAIL` itself; one is for our two steps.
const ANSWER: Duration = Duration::from_secs(6);
/// A TCP client has this long for a whole query, and for taking its answer (B97).
const SILENCE: Duration = Duration::from_secs(10);
/// The largest query that is read.
const QUERY: usize = 4096;

/// What the owner of shoes knows of it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Shoes {
    /// This run of it is not ready yet: queries wait for it.
    Starting(u64),
    Ready,
    /// For good: queries are answered `SERVFAIL` at once.
    Stopped,
}

/// The DNS server of the module. Its listeners end with it.
pub struct Proxy {
    rt: Handle,
    shared: Arc<Shared>,
    listeners: BTreeMap<Ipv4Addr, Listener>,
}

/// The two sockets of an address, open for as long as this lives.
struct Listener {
    port: u16,
    _tasks: JoinSet<()>,
}

/// The listeners of the addresses that are gone. They serve until this is
/// dropped, which is after the rules that lead to them (B95).
#[must_use = "dropped at once, it closes sockets that rules still lead to"]
pub struct Old {
    _listeners: Vec<Listener>,
}

impl Proxy {
    /// Listens nowhere yet. `run_dir` has the sockets of shoes, which counts as
    /// [`Shoes::Starting`]. `on_unserved` hears once for each word but
    /// [`Shoes::Ready`] that a query had no answer from shoes for it.
    pub fn new(rt: Handle, run_dir: PathBuf, on_unserved: impl Fn(Shoes) + Send + Sync + 'static) -> Self {
        let shared = Shared {
            run_dir,
            shoes: watch::Sender::new((1, Shoes::Starting(0))),
            unserved: AtomicU32::new(0),
            on_unserved: Box::new(on_unserved),
            queries: Limit::new(QUERIES, QUERIES_OF_ONE, "queries"),
            clients: Limit::new(CLIENTS, CLIENTS_OF_ONE, "TCP clients"),
            freed: Notify::new(),
        };
        Self { rt, shared: Arc::new(shared), listeners: BTreeMap::new() }
    }

    /// Listens at exactly these addresses, once [`Old`] is dropped; an address
    /// that stays keeps its port. A failure changes nothing.
    ///
    /// For whoever sets the rules: when `iptables` refuses the new lines, the old
    /// ones still lead to the sockets in [`Old`]. It is kept until the chain is
    /// removed.
    pub fn listen(&mut self, addresses: &BTreeSet<Ipv4Addr>) -> io::Result<(Ports, Old)> {
        // The sockets and the tasks belong to the runtime, the caller need not.
        let _entered = self.rt.enter();
        let mut new = BTreeMap::new();
        for address in addresses.iter().filter(|a| !self.listeners.contains_key(a)) {
            new.insert(*address, Listener::open(*address, &self.shared)?);
        }
        let changed = !new.is_empty();
        self.listeners.append(&mut new);
        let old: Vec<_> = self.listeners.extract_if(.., |a, _| !addresses.contains(a)).map(|(_, l)| l).collect();
        if changed || !old.is_empty() {
            let shown: Vec<_> = addresses.iter().map(Ipv4Addr::to_string).collect();
            log::info(format_args!("DNS is answered at {}", if shown.is_empty() { "no address".into() } else { shown.join(", ") }));
        }
        let ports = self.listeners.iter().map(|(address, l)| (*address, l.port)).collect();
        Ok((ports, Old { _listeners: old }))
    }

    /// Every word wakes the waiting queries, the same one as before too: a query
    /// can be waiting for a shoes whose end was not told yet.
    pub fn tell(&self, shoes: Shoes) {
        self.shared.shoes.send_modify(|word| *word = (word.0 + 1, shoes));
    }
}

impl Listener {
    /// A socket of its own for the address, not one for all: the answer leaves
    /// from the address that was asked, and nothing listens towards WAN.
    fn open(address: Ipv4Addr, shared: &Arc<Shared>) -> io::Result<Self> {
        let (udp, tcp, port) = loop {
            let udp = bind_udp_ahead(address)?;
            let at = udp.local_addr()?;
            match Acceptor::bind_ahead(at) {
                Ok(tcp) => break (udp, tcp, at.port()),
                // Somebody has this port for TCP: another one, then.
                Err(e) if e.kind() == io::ErrorKind::AddrInUse => {}
                Err(e) => return Err(e),
            }
        };
        let mut tasks = JoinSet::new();
        tasks.spawn(serve_udp(Arc::clone(shared), Arc::new(udp)));
        tasks.spawn(serve_tcp(Arc::clone(shared), tcp));
        Ok(Self { port, _tasks: tasks })
    }
}

struct Shared {
    run_dir: PathBuf,
    /// The last word and its number.
    shoes: watch::Sender<(u32, Shoes)>,
    /// The last word for which it was said that a query had no answer. By number: a
    /// new word is one nothing was said of from the moment it is there.
    unserved: AtomicU32,
    on_unserved: Box<dyn Fn(Shoes) + Send + Sync>,
    queries: Limit,
    clients: Limit,
    /// A TCP client is gone, and its descriptor with it.
    freed: Notify,
}

impl Shared {
    /// The answer to a query; `None` only for what is not one.
    async fn answer(&self, query: &[u8]) -> Option<Vec<u8>> {
        if passes_rules(query) {
            return refusal(query, NOTIMP);
        }
        let answer = timeout(ANSWER, self.ask_ready(query)).await;
        let (number, word) = *self.shoes.borrow();
        let unserved = answer.is_err() || (word == Shoes::Stopped && answer == Ok(None));
        if unserved && self.unserved.fetch_max(number, Ordering::Relaxed) < number {
            if answer.is_err() {
                log::warn(format_args!("DNS: shoes did not answer in {} s", ANSWER.as_secs()));
            }
            if word != Shoes::Ready {
                (self.on_unserved)(word);
            }
        }
        answer.ok().flatten().or_else(|| refusal(query, SERVFAIL))
    }

    /// Asks shoes, and when there is none to answer, again at the next word of
    /// it (B94). `None`: there will be no answer for the client.
    async fn ask_ready(&self, query: &[u8]) -> Option<Vec<u8>> {
        let mut words = self.shoes.subscribe();
        let mut closed = false;
        loop {
            // Seen before the question: a word that comes meanwhile is not missed.
            let (_, word) = *words.borrow_and_update();
            match word {
                Shoes::Stopped => return None,
                Shoes::Starting(_) => {}
                Shoes::Ready => match ask(&self.run_dir, query).await {
                    Ok(answer) => return answer,
                    Err(Lost::Absent) => {}
                    // A shoes that ended does not take the second connection. One
                    // that does cannot read the query, and no word is to come:
                    // waiting, garbage would hold the places of others.
                    Err(Lost::Closed) if closed => return None,
                    Err(Lost::Closed) => {
                        closed = true;
                        continue;
                    }
                },
            }
            words.changed().await.ok()?;
        }
    }

    /// One client, its queries in turn.
    async fn serve_client(&self, mut stream: TcpStream, client: IpAddr) {
        // The time is for the whole message: byte by byte is silence as well.
        let mut patience = SILENCE;
        while let Ok(Ok(query)) = timeout(patience, read_message(&mut stream, QUERY)).await {
            if is_query(&query) {
                let Some(share) = self.queries.share(client) else { return };
                let place = self.queries.place().await;
                let answer = self.answer(&query).await;
                drop((place, share));
                let Some(answer) = answer else { return };
                let Ok(Ok(())) = timeout(SILENCE, write_message(&mut stream, &answer)).await else { return };
            }
            // Others may be waiting for the place: only what has already come is
            // still answered. Closed on it, the client would lose the answers too.
            patience = if self.clients.is_full() { Duration::ZERO } else { SILENCE };
        }
    }
}

/// The tasks of one socket, which end with it.
#[derive(Default)]
struct Work(JoinSet<()>);

impl Work {
    fn spawn(&mut self, task: impl Future<Output = ()> + Send + 'static) {
        // One that has ended is kept until it is asked for.
        while self.0.try_join_next().is_some() {}
        self.0.spawn(task);
    }
}

async fn serve_udp(shared: Arc<Shared>, socket: Arc<UdpSocket>) {
    let mut work = Work::default();
    let mut packet = vec![0; QUERY];
    // A query is read when it has a place: until then the kernel keeps it.
    while socket.readable().await.is_ok() {
        let place = shared.queries.place().await;
        let Some((query, client, share)) = take_query(&socket, &mut packet, &shared.queries) else {
            // The module has one thread: a flood would never let go of it.
            yield_now().await;
            continue;
        };
        let (shared, socket) = (Arc::clone(&shared), Arc::clone(&socket));
        work.spawn(async move {
            let _held = (place, share);
            let answer = shared.answer(&query).await;
            if let Some(answer) = answer.as_deref().and_then(|a| fit(a, udp_size(&query))) {
                // Not waited for: the buffer is full of packets to devices that
                // are not there, and the place is needed. The client asks again.
                let _ = socket.try_send_to(&answer, client);
            }
        });
    }
}

/// The next packet, unless it is dropped: not a query, or one too many of its
/// client.
fn take_query(socket: &UdpSocket, packet: &mut [u8], queries: &Limit) -> Option<(Vec<u8>, SocketAddr, Share)> {
    let (size, client) = socket.try_recv_from(packet).ok()?;
    let query = &packet[..size];
    if !is_query(query) {
        return None;
    }
    let share = queries.share(client.ip())?;
    Some((query.to_vec(), client, share))
}

async fn serve_tcp(shared: Arc<Shared>, listener: Acceptor) {
    let mut work = Work::default();
    loop {
        let (stream, client) = accept::next(&shared.freed, |cx| listener.poll_accept(cx)).await;
        let Some(share) = shared.clients.share(client.ip()) else {
            drop(stream);
            yield_now().await;
            continue;
        };
        let place = shared.clients.place().await;
        let shared = Arc::clone(&shared);
        work.spawn(async move {
            shared.serve_client(stream, client.ip()).await;
            drop((place, share));
            shared.freed.notify_waiters();
        });
    }
}

#[cfg(test)]
mod tests;
