//! The sockets of the proxy, its limits, and the wait for a shoes that is being
//! started again (B92, B94, B95, B97).

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::net::Ipv4Addr;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use awgm_net::accept::{self, Acceptor};
use awgm_net::{bind_udp_ahead, read_message, write_message};
use awgm_proto::log;
use tokio::net::{TcpStream, UdpSocket};
use tokio::runtime::Handle;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::task::JoinSet;
use tokio::time::timeout;

use super::ask::{Lost, ask};
use super::wire::{ANY, NOTIMP, SERVFAIL, fit, is_query, qtype, refusal, udp_size};
use crate::dnsredirect::plan::Ports;

/// Queries at work, of UDP and TCP together, and TCP clients (B97).
const QUERIES: usize = 64;
const CLIENTS: usize = 32;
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
    /// Not ready yet: queries wait for it.
    Starting,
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
    /// [`Shoes::Starting`].
    pub fn new(rt: Handle, run_dir: PathBuf) -> Self {
        let shared = Shared {
            run_dir,
            shoes: watch::Sender::new(Shoes::Starting),
            late: AtomicBool::new(false),
            queries: Limit::new(QUERIES, "queries"),
            clients: Limit::new(CLIENTS, "TCP clients"),
            freed: Notify::new(),
        };
        Self { rt, shared: Arc::new(shared), listeners: BTreeMap::new() }
    }

    /// Listens at exactly these addresses, once [`Old`] is dropped; an address
    /// that stays keeps its port. A failure changes nothing.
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
        self.shared.late.store(false, Ordering::Relaxed);
        self.shared.shoes.send_replace(shoes);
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

/// So many at a time; the others wait in turn.
struct Limit {
    places: Arc<Semaphore>,
    size: usize,
    what: &'static str,
    /// It was said that there is no place, and not all have been free since.
    said: AtomicBool,
}

impl Limit {
    fn new(size: usize, what: &'static str) -> Self {
        Self { places: Arc::new(Semaphore::new(size)), size, what, said: AtomicBool::new(false) }
    }

    async fn place(&self) -> OwnedSemaphorePermit {
        if let Ok(place) = Arc::clone(&self.places).try_acquire_owned() {
            if self.places.available_permits() + 1 == self.size {
                self.said.store(false, Ordering::Relaxed);
            }
            return place;
        }
        if !self.said.swap(true, Ordering::Relaxed) {
            log::warn(format_args!("DNS: {} {} at once, the rest wait", self.size, self.what));
        }
        Arc::clone(&self.places).acquire_owned().await.expect("never closed")
    }

    fn is_full(&self) -> bool {
        self.places.available_permits() == 0
    }
}

struct Shared {
    run_dir: PathBuf,
    shoes: watch::Sender<Shoes>,
    /// It was said that shoes is late, and nothing was heard of it since.
    late: AtomicBool,
    queries: Limit,
    clients: Limit,
    /// A TCP client is gone, and its descriptor with it.
    freed: Notify,
}

impl Shared {
    /// The answer to a query; `None` only for what is not one.
    async fn answer(&self, query: &[u8]) -> Option<Vec<u8>> {
        // The resolver would answer it with the real address (B93).
        if qtype(query) == Some(ANY) {
            return refusal(query, NOTIMP);
        }
        let answer = timeout(ANSWER, self.ask_ready(query)).await;
        if answer.is_err() && !self.late.swap(true, Ordering::Relaxed) {
            log::warn(format_args!("DNS: shoes did not answer in {} s", ANSWER.as_secs()));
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
            let word = *words.borrow_and_update();
            match word {
                Shoes::Stopped => return None,
                Shoes::Starting => {}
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
    async fn serve_client(&self, mut stream: TcpStream) {
        // The time is for the whole message: byte by byte is silence as well.
        while let Ok(Ok(query)) = timeout(SILENCE, read_message(&mut stream, QUERY)).await {
            if is_query(&query) {
                let place = self.queries.place().await;
                let answer = self.answer(&query).await;
                drop(place);
                let Some(answer) = answer else { return };
                let Ok(Ok(())) = timeout(SILENCE, write_message(&mut stream, &answer)).await else { return };
            }
            // Others may be waiting for the place: who has more to ask comes
            // again, after them.
            if self.clients.is_full() {
                return;
            }
        }
    }
}

async fn serve_udp(shared: Arc<Shared>, socket: Arc<UdpSocket>) {
    let mut work = JoinSet::new();
    let mut packet = vec![0; QUERY];
    // A query is read when it has a place: until then the kernel keeps it.
    while socket.readable().await.is_ok() {
        let place = shared.queries.place().await;
        let Ok((size, client)) = socket.try_recv_from(&mut packet) else { continue };
        let query = &packet[..size];
        if !is_query(query) {
            continue;
        }
        while work.try_join_next().is_some() {}
        let (shared, socket, query) = (Arc::clone(&shared), Arc::clone(&socket), query.to_vec());
        work.spawn(async move {
            let answer = shared.answer(&query).await;
            if let Some(answer) = answer.as_deref().and_then(|a| fit(a, udp_size(&query))) {
                // A client that is gone needs none.
                let _ = socket.send_to(&answer, client).await;
            }
            drop(place);
        });
    }
}

async fn serve_tcp(shared: Arc<Shared>, listener: Acceptor) {
    let mut clients = JoinSet::new();
    loop {
        let (stream, _) = accept::next(&shared.freed, |cx| listener.poll_accept(cx)).await;
        let place = shared.clients.place().await;
        while clients.try_join_next().is_some() {}
        let shared = Arc::clone(&shared);
        clients.spawn(async move {
            shared.serve_client(stream).await;
            drop(place);
            shared.freed.notify_waiters();
        });
    }
}

#[cfg(test)]
mod tests;
