//! The proxy between real clients on `lo` and a stand-in shoes on its two sockets.

use awgm_devkit::{TmpDir, soon};
use awgm_net::{QTYPE_A as A, build_dns_reply};
use tokio::io::{AsyncReadExt, AsyncWriteExt, Interest};
use tokio::net::{TcpSocket, UnixListener, UnixStream};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::{self, Instant};

use super::*;
use crate::dnsproxy::ask::{FAKE, JUDGE};
use crate::dnsproxy::wire::tests::{add, query, reply};

const LO: Ipv4Addr = Ipv4Addr::LOCALHOST;
/// Other devices.
const SECOND: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 2);
const THIRD: Ipv4Addr = Ipv4Addr::new(127, 0, 0, 3);

/// A query as shoes got it, on its connection.
struct Asked {
    query: Vec<u8>,
    stream: UnixStream,
}

impl Asked {
    async fn answer(mut self, reply: &[u8]) {
        write_message(&mut self.stream, reply).await.expect("the proxy listens");
    }

    /// Without an answer. Not a drop: a process that another test starts has a
    /// copy of the descriptor for a moment.
    async fn close(mut self) {
        self.stream.shutdown().await.expect("open");
    }
}

/// One socket of shoes, open until dropped.
struct Side {
    asked: UnboundedReceiver<Asked>,
    _task: JoinSet<()>,
}

impl Side {
    fn open(dir: &TmpDir, name: &str) -> Side {
        let _ = std::fs::remove_file(dir.join(name));
        let listener = UnixListener::bind(dir.join(name)).expect("a socket");
        let (tx, asked) = unbounded_channel();
        let mut task = JoinSet::new();
        task.spawn(async move {
            loop {
                let (mut stream, _) = listener.accept().await.expect("a connection");
                let query = read_message(&mut stream, QUERY).await.expect("a whole query");
                let _ = tx.send(Asked { query, stream });
            }
        });
        Side { asked, _task: task }
    }

    async fn next(&mut self) -> Asked {
        soon(self.asked.recv()).await.expect("the socket is open")
    }

    fn is_quiet(&mut self) -> bool {
        self.asked.try_recv().is_err()
    }
}

struct Rig {
    dir: TmpDir,
    proxy: Proxy,
    judge: Side,
    fake: Side,
    /// The words for which a query had no answer.
    unserved: std::sync::mpsc::Receiver<Shoes>,
}

impl Rig {
    /// shoes is ready.
    fn new() -> Rig {
        let dir = TmpDir::new("dnsproxy");
        let (tx, unserved) = std::sync::mpsc::channel();
        let proxy = Proxy::new(Handle::current(), dir.to_path_buf(), move |word| tx.send(word).expect("the rig"));
        proxy.tell(Shoes::Ready);
        Rig { unserved, judge: Side::open(&dir, JUDGE), fake: Side::open(&dir, FAKE), proxy, dir }
    }

    /// From a thread outside of the runtime, as the manager is.
    fn listen(&mut self, addresses: &[Ipv4Addr]) -> (Ports, Old) {
        let wanted = addresses.iter().copied().collect();
        let proxy = &mut self.proxy;
        std::thread::scope(|s| s.spawn(move || proxy.listen(&wanted)).join()).expect("no panic").expect("sockets")
    }

    fn port(&mut self) -> u16 {
        self.listen(&[LO]).0[&LO]
    }

    /// The free places of the clients, and how many clients there are.
    fn clients(&self) -> (usize, usize) {
        self.proxy.shared.clients.state()
    }

    /// The same of the queries.
    fn queries(&self) -> (usize, usize) {
        self.proxy.shared.queries.state()
    }

    /// The queries of `client` with these numbers, each in the hands of shoes.
    async fn held(&mut self, client: &UdpSocket, ids: std::ops::Range<u16>) -> Vec<Asked> {
        let mut work = Vec::new();
        for id in ids {
            client.send(&numbered(id)).await.expect("sent");
            work.push(self.judge.next().await);
        }
        work
    }

    /// A query past the client sockets, on its way.
    fn ask(&self, query: &[u8]) -> tokio::task::JoinHandle<Vec<u8>> {
        let (shared, query) = (Arc::clone(&self.proxy.shared), query.to_vec());
        tokio::spawn(async move { shared.answer(&query).await.expect("it is a query") })
    }
}

/// A client that takes answers from the asked address only.
async fn udp(address: Ipv4Addr, port: u16) -> UdpSocket {
    udp_from(LO, address, port).await
}

async fn udp_from(device: Ipv4Addr, address: Ipv4Addr, port: u16) -> UdpSocket {
    let socket = UdpSocket::bind((device, 0)).await.expect("a socket");
    socket.connect((address, port)).await.expect("an address");
    // For `try_send`, which goes by what the runtime has seen.
    soon(socket.writable()).await.expect("a socket");
    socket
}

async fn received(socket: &UdpSocket) -> Vec<u8> {
    let mut packet = vec![0; 65535];
    let size = soon(socket.recv(&mut packet)).await.expect("a packet");
    packet.truncate(size);
    packet
}

async fn tcp(port: u16) -> TcpStream {
    tcp_from(LO, port).await
}

async fn tcp_from(device: Ipv4Addr, port: u16) -> TcpStream {
    let socket = TcpSocket::new_v4().expect("a socket");
    socket.bind((device, 0).into()).expect("an address");
    soon(socket.connect((LO, port).into())).await.expect("a connection")
}

async fn read(stream: &mut TcpStream) -> io::Result<Vec<u8>> {
    soon(read_message(stream, 65535)).await
}

fn numbered(id: u16) -> Vec<u8> {
    let mut query = query(A);
    query[..2].copy_from_slice(&id.to_be_bytes());
    query
}

fn address(query: &[u8], address: &str) -> Vec<u8> {
    build_dns_reply(query, 0, false, &[address.parse().expect("address")])
}

fn servfail(query: &[u8]) -> Vec<u8> {
    refusal(query, SERVFAIL).expect("a query")
}

/// An answer of `size` bytes of data and more.
fn large(query: &[u8], size: usize) -> Vec<u8> {
    let mut packet = build_dns_reply(query, 0, false, &[]);
    add(&mut packet, 6, &[0xc0, 0x0c], 16, 1, &vec![b'x'; size]);
    packet
}

/// Until every task has done all it can: a paused clock moves only then.
async fn idle() {
    time::pause();
    time::sleep(Duration::from_millis(1)).await;
    time::resume();
}

/// Of a paused clock, whose timers go by whole milliseconds.
fn assert_took(start: Instant, expected: Duration) {
    let over = start.elapsed().checked_sub(expected);
    assert!(over.is_some_and(|o| o <= Duration::from_millis(1)), "{:?}, not {expected:?}", start.elapsed());
}

/// Whether the kernel holds a packet that nobody has read at the UDP `port`.
fn unread(port: u16) -> bool {
    let at = format!("0100007F:{port:04X}");
    for _ in 0..100 {
        let table = std::fs::read_to_string("/proc/net/udp").expect("the table");
        // A line can be missed while sockets of others come and go.
        if let Some(line) = table.lines().find(|l| l.split_whitespace().nth(1) == Some(&at)) {
            return !line.split_whitespace().nth(4).expect("the queues").ends_with(":00000000");
        }
    }
    panic!("nobody listens at {at}");
}

fn lines(part: &str) -> usize {
    log::take_lines().iter().filter(|l| l.contains(part)).count()
}

#[tokio::test]
async fn b93_a_name_without_a_rule_gets_the_judgement_as_it_is() {
    let mut rig = Rig::new();
    let client = udp(LO, rig.port()).await;
    let mut query = query(A);
    add(&mut query, 10, &[0], 41, 1232, &[]);
    client.send(&query).await.expect("sent");
    let asked = rig.judge.next().await;
    assert_eq!(asked.query, query);
    let answer = address(&query[..25], "192.168.1.1");
    asked.answer(&answer).await;
    assert_eq!(received(&client).await, answer);
    assert!(rig.fake.is_quiet() && rig.judge.is_quiet());
}

#[tokio::test]
async fn b93_a_name_of_a_rule_gets_the_answer_of_the_real_pool() {
    let mut rig = Rig::new();
    let client = udp(LO, rig.port()).await;
    let query = query(A);
    client.send(&query).await.expect("sent");
    rig.judge.next().await.answer(&address(&query, "240.0.0.1")).await;
    let asked = rig.fake.next().await;
    assert_eq!(asked.query, query);
    let answer = address(&query, "198.18.0.1");
    asked.answer(&answer).await;
    assert_eq!(received(&client).await, answer);
}

#[tokio::test]
async fn b93_what_no_client_may_get_becomes_servfail() {
    let mut rig = Rig::new();
    let query = query(A);
    let good = address(&query, "192.0.2.1");
    let foreign = address(&numbered(7), "192.0.2.1");
    for bad in [&foreign[..], &good[..good.len() - 1], &good[..11], &[]] {
        let answer = rig.ask(&query);
        rig.judge.next().await.answer(bad).await;
        assert_eq!(soon(answer).await.expect("an answer"), servfail(&query), "{bad:?}");
        assert!(rig.fake.is_quiet());
    }
    let dummy = address(&query, "240.0.0.1");
    for bad in [&dummy[..], &foreign, &good[..good.len() - 1]] {
        let answer = rig.ask(&query);
        rig.judge.next().await.answer(&dummy).await;
        rig.fake.next().await.answer(bad).await;
        assert_eq!(soon(answer).await.expect("an answer"), servfail(&query), "{bad:?}");
    }
}

#[tokio::test]
async fn b93_what_would_pass_the_rules_is_refused_without_shoes() {
    let mut rig = Rig::new();
    let query = query(255);
    assert_eq!(soon(rig.ask(&query)).await.expect("an answer"), refusal(&query, NOTIMP).expect("a query"));
    assert!(rig.judge.is_quiet());
}

#[tokio::test(start_paused = true)]
async fn b94_a_silent_side_is_servfail_when_the_time_is_out() {
    let mut rig = Rig::new();
    let query = query(A);
    let start = Instant::now();
    let answer = rig.ask(&query);
    rig.judge.next().await.answer(&address(&query, "240.0.0.1")).await;
    let _silent = rig.fake.next().await;
    assert_eq!(soon(answer).await.expect("an answer"), servfail(&query));
    assert_took(start, Duration::from_secs(6));
}

#[tokio::test(start_paused = true)]
async fn b94_a_query_waits_for_shoes_to_be_ready_again() {
    let mut rig = Rig::new();
    let query = query(A);
    let answer = rig.ask(&query);
    // It ends with the query in its hands, and the module does not know yet.
    let asked = rig.judge.next().await;
    std::fs::remove_file(rig.dir.join(JUDGE)).expect("the socket");
    asked.close().await;
    time::sleep(Duration::from_secs(1)).await;
    rig.proxy.tell(Shoes::Starting(1));
    let later = rig.ask(&query);
    time::sleep(Duration::from_secs(3)).await;
    // The sockets are there before it is ready: not asked until then.
    rig.judge = Side::open(&rig.dir, JUDGE);
    time::sleep(Duration::from_secs(1)).await;
    assert!(rig.judge.is_quiet() && !answer.is_finished());
    rig.proxy.tell(Shoes::Ready);
    let good = address(&query, "192.0.2.1");
    for _ in 0..2 {
        rig.judge.next().await.answer(&good).await;
    }
    for answer in [answer, later] {
        assert_eq!(soon(answer).await.expect("an answer"), good);
    }
}

#[tokio::test(start_paused = true)]
async fn b94_ready_said_again_wakes_the_waiting_too() {
    let mut rig = Rig::new();
    std::fs::remove_file(rig.dir.join(JUDGE)).expect("the socket");
    let query = query(A);
    let answer = rig.ask(&query);
    time::sleep(Duration::from_secs(1)).await;
    rig.judge = Side::open(&rig.dir, JUDGE);
    rig.proxy.tell(Shoes::Ready);
    let good = address(&query, "192.0.2.1");
    rig.judge.next().await.answer(&good).await;
    assert_eq!(soon(answer).await.expect("an answer"), good);
}

// Mutations: every query tells of the run that is late; one that waited for a ready
// shoes tells: red.
#[tokio::test(start_paused = true)]
async fn b94_a_shoes_that_does_not_come_back_is_servfail_when_the_time_is_out() {
    let mut rig = Rig::new();
    let query = query(A);
    for (word, told) in [(Shoes::Starting(7), true), (Shoes::Ready, false), (Shoes::Starting(8), true)] {
        // Ready, it was told, but nobody listens.
        std::fs::remove_file(rig.dir.join(JUDGE)).expect("the socket");
        rig.proxy.tell(word);
        let start = Instant::now();
        for answer in [rig.ask(&query), rig.ask(&query)] {
            assert_eq!(soon(answer).await.expect("an answer"), servfail(&query));
        }
        assert_took(start, Duration::from_secs(6));
        assert_eq!(rig.unserved.try_iter().collect::<Vec<_>>(), if told { vec![word] } else { vec![] });
        let said = log::take_lines();
        assert!(said.len() == 1 && said[0].starts_with("W ") && !said[0].contains("example"), "{said:?}");
        rig.judge = Side::open(&rig.dir, JUDGE);
    }
}

// Mutation: every query tells: red.
#[tokio::test(start_paused = true)]
async fn b94_nobody_waits_for_a_shoes_stopped_for_good() {
    let mut rig = Rig::new();
    let query = query(A);
    rig.proxy.tell(Shoes::Starting(1));
    let start = Instant::now();
    let waiting = rig.ask(&query);
    tokio::task::yield_now().await;
    rig.proxy.tell(Shoes::Stopped);
    for answer in [waiting, rig.ask(&query)] {
        assert_eq!(soon(answer).await.expect("an answer"), servfail(&query));
    }
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert!(rig.judge.is_quiet());
    // Told once, and once more when the word is said again.
    assert_eq!(rig.unserved.try_iter().collect::<Vec<_>>(), [Shoes::Stopped]);
    rig.proxy.tell(Shoes::Stopped);
    soon(rig.ask(&query)).await.expect("an answer");
    assert_eq!(rig.unserved.try_iter().collect::<Vec<_>>(), [Shoes::Stopped]);
}

#[tokio::test(start_paused = true)]
async fn b97_a_query_that_shoes_cannot_read_does_not_hold_its_place() {
    let mut rig = Rig::new();
    let query = query(A);
    let start = Instant::now();
    let answer = rig.ask(&query);
    for _ in 0..2 {
        rig.judge.next().await.close().await;
    }
    assert_eq!(soon(answer).await.expect("an answer"), servfail(&query));
    assert_eq!(start.elapsed(), Duration::ZERO);
}

#[tokio::test]
async fn b97_the_65th_query_is_read_when_one_of_the_64_has_ended() {
    let mut rig = Rig::new();
    let port = rig.port();
    let (first, second) = (udp(LO, port).await, udp_from(SECOND, LO, port).await);
    log::take_lines();
    // Twice: the places come back, and the line is not said again.
    for _ in 0..2 {
        let mut work = rig.held(&first, 0..40).await;
        work.extend(rig.held(&second, 40..63).await);
        let mut others = [(tcp_from(SECOND, port).await, numbered(64)), (tcp(port).await, numbered(65))];
        write_message(&mut others[0].0, &others[0].1).await.expect("sent");
        work.push(rig.judge.next().await);
        second.send(&numbered(63)).await.expect("sent");
        write_message(&mut others[1].0, &others[1].1).await.expect("sent");
        // Under load the packet itself can be late: the kernel tells of it to nobody.
        soon(async {
            while !unread(port) {
                idle().await;
            }
        })
        .await;
        idle().await;
        assert!(unread(port));
        for left in [1, 0] {
            idle().await;
            assert!(rig.judge.is_quiet(), "one too many, with {left} more to come");
            let ended = work.remove(0);
            let good = address(&ended.query, "192.0.2.1");
            ended.answer(&good).await;
            assert_eq!(received(&first).await, good);
            work.push(rig.judge.next().await);
        }
        assert!(!unread(port));
        for asked in work {
            let good = address(&asked.query, "192.0.2.1");
            asked.answer(&good).await;
        }
        for (other, query) in &mut others {
            assert_eq!(read(other).await.expect("an answer"), address(query, "192.0.2.1"));
        }
        for (client, count) in [(&first, 38), (&second, 24)] {
            for _ in 0..count {
                received(client).await;
            }
        }
        idle().await;
        assert_eq!(rig.queries(), (64, 0));
    }
    assert_eq!(lines("64 queries"), 1);
}

#[tokio::test]
async fn b97_one_client_has_48_queries_at_most() {
    let mut rig = Rig::new();
    let port = rig.port();
    let (greedy, other) = (udp(LO, port).await, udp_from(SECOND, LO, port).await);
    let mut work = rig.held(&greedy, 0..47).await;
    let mut stream = tcp(port).await;
    write_message(&mut stream, &numbered(47)).await.expect("sent");
    work.push(rig.judge.next().await);
    // Of either kind, one more is not asked.
    for id in 48..200 {
        greedy.send(&numbered(id)).await.expect("sent");
    }
    let mut stream = tcp(port).await;
    write_message(&mut stream, &numbered(200)).await.expect("sent");
    assert!(read(&mut stream).await.is_err());
    other.send(&numbered(300)).await.expect("sent");
    let asked = rig.judge.next().await;
    assert_eq!(asked.query, numbered(300));
    assert_eq!(rig.queries(), (64 - 49, 2));
    let good = address(&asked.query, "192.0.2.1");
    asked.answer(&good).await;
    assert_eq!(received(&other).await, good);
    // One has ended: there is one more to have.
    let ended = work.remove(0);
    let good = address(&ended.query, "192.0.2.1");
    ended.answer(&good).await;
    assert_eq!(received(&greedy).await, good);
    greedy.send(&numbered(400)).await.expect("sent");
    assert_eq!(rig.judge.next().await.query, numbered(400));
}

#[tokio::test]
async fn b97_one_address_has_16_clients_at_most() {
    let mut rig = Rig::new();
    let port = rig.port();
    let mut silent = Vec::new();
    for _ in 0..64 {
        silent.push(tcp(port).await);
    }
    for stream in &mut silent[16..] {
        assert!(read(stream).await.is_err());
    }
    assert_eq!(rig.clients(), (16, 1));
    let (query, mut other) = (query(A), tcp_from(SECOND, port).await);
    write_message(&mut other, &query).await.expect("sent");
    let good = address(&query, "192.0.2.1");
    rig.judge.next().await.answer(&good).await;
    assert_eq!(read(&mut other).await.expect("an answer"), good);
    assert_eq!(rig.clients(), (15, 2));
}

#[tokio::test]
async fn b97_the_33rd_client_is_served_when_one_of_the_32_has_left() {
    let mut rig = Rig::new();
    let port = rig.port();
    let mut clients = Vec::new();
    for _ in 0..16 {
        clients.push(tcp(port).await);
        clients.push(tcp_from(SECOND, port).await);
    }
    idle().await;
    let mut last = tcp_from(THIRD, port).await;
    let queries = [numbered(1), numbered(2)];
    for query in &queries {
        write_message(&mut last, query).await.expect("sent");
    }
    idle().await;
    assert!(rig.judge.is_quiet());
    assert_eq!(lines("32 TCP clients"), 1);
    clients.pop();
    // All the places are taken: the client is answered what it has asked, then
    // gives its place back at once, and not for its silence.
    for query in &queries {
        let good = address(query, "192.0.2.1");
        rig.judge.next().await.answer(&good).await;
        assert_eq!(read(&mut last).await.expect("an answer"), good);
    }
    idle().await;
    assert_eq!(rig.clients(), (1, 2));
    // An end, not a reset, which would take the answers with it.
    assert_eq!(read(&mut last).await.map_err(|e| e.kind()), Err(io::ErrorKind::UnexpectedEof));
}

/// How many turns another task has until `done`. A timer is served between turns.
async fn turns(mut done: impl FnMut() -> bool) -> usize {
    soon(async {
        let mut turns = 0;
        while !done() {
            yield_now().await;
            turns += 1;
        }
        turns
    })
    .await
}

// Nothing in these three waits between the first packet and the count: all of
// them are in the kernel when the proxy gets its first turn.

#[tokio::test]
async fn b97_the_module_goes_on_under_a_flood_of_garbage() {
    let mut rig = Rig::new();
    let port = rig.port();
    let client = udp(LO, port).await;
    for _ in 0..100 {
        client.try_send(&query(A)[..5]).expect("sent");
    }
    client.try_send(&numbered(1)).expect("sent");
    let turns = turns(|| !rig.judge.is_quiet()).await;
    assert!(turns >= 100, "{turns}");
}

#[tokio::test]
async fn b97_the_module_goes_on_under_a_flood_of_queries() {
    let mut rig = Rig::new();
    let port = rig.port();
    let (greedy, other) = (udp(LO, port).await, udp_from(SECOND, LO, port).await);
    let _work = rig.held(&greedy, 0..48).await;
    for _ in 0..100 {
        greedy.try_send(&numbered(100)).expect("sent");
    }
    other.try_send(&numbered(1)).expect("sent");
    let turns = turns(|| !rig.judge.is_quiet()).await;
    assert!(turns >= 100, "{turns}");
}

#[tokio::test]
async fn b97_the_module_goes_on_under_a_flood_of_clients() {
    let mut rig = Rig::new();
    let port = rig.port();
    // The kernel takes these by itself; the proxy keeps 16 of them.
    let flood: Vec<_> = (0..116).map(|_| std::net::TcpStream::connect((LO, port)).expect("a connection")).collect();
    let mut last = &flood[115];
    last.set_nonblocking(true).expect("an option");
    let turns = turns(|| std::io::Read::read(&mut last, &mut [0]).is_ok()).await;
    assert!(turns >= 99, "{turns}");
    assert_eq!(rig.clients(), (16, 1));
}

#[tokio::test]
async fn b97_an_answer_that_cannot_be_sent_does_not_hold_its_place() {
    let mut rig = Rig::new();
    let socket = Arc::new(bind_udp_ahead(LO).expect("a socket"));
    let port = socket.local_addr().expect("bound").port();
    let mut tasks = JoinSet::new();
    tasks.spawn(serve_udp(Arc::clone(&rig.proxy.shared), Arc::clone(&socket)));
    let (client, query) = (udp(LO, port).await, query(A));
    let good = address(&query, "192.0.2.1");
    client.send(&query).await.expect("sent");
    let asked = rig.judge.next().await;
    idle().await;
    // As the kernel says it of a full buffer.
    let full: io::Result<()> = socket.try_io(Interest::WRITABLE, || Err(io::ErrorKind::WouldBlock.into()));
    assert!(full.is_err());
    asked.answer(&good).await;
    idle().await;
    assert_eq!(rig.queries(), (64, 0));
    // The next one is answered.
    client.send(&query).await.expect("sent");
    rig.judge.next().await.answer(&good).await;
    assert_eq!(received(&client).await, good);
}

#[tokio::test]
async fn b97_an_answer_goes_to_the_client_that_asked() {
    let mut rig = Rig::new();
    let port = rig.port();
    let query = query(A);
    let mut asked = Vec::new();
    for answer in ["192.0.2.1", "192.0.2.2"] {
        let client = udp(LO, port).await;
        client.send(&query).await.expect("sent");
        asked.push((rig.judge.next().await, client, address(&query, answer)));
    }
    let mut waiting = Vec::new();
    while let Some((asked, client, good)) = asked.pop() {
        asked.answer(&good).await;
        waiting.push((client, good));
    }
    for (client, good) in waiting {
        assert_eq!(received(&client).await, good);
    }
}

#[tokio::test]
async fn b97_the_end_of_a_client_wakes_the_accepting() {
    let mut rig = Rig::new();
    let port = rig.port();
    let shared = Arc::clone(&rig.proxy.shared);
    let mut freed = std::pin::pin!(shared.freed.notified());
    freed.as_mut().enable();
    drop(tcp(port).await);
    soon(freed).await;
}

#[tokio::test]
async fn b97_an_ended_task_is_not_kept() {
    let mut work = Work::default();
    for _ in 0..10 {
        work.spawn(async {});
        tokio::task::yield_now().await;
    }
    assert_eq!(work.0.len(), 1);
}

#[tokio::test]
async fn b94_nothing_outlives_the_proxy() {
    let mut rig = Rig::new();
    let port = rig.port();
    let (client, mut stream) = (udp(LO, port).await, tcp(port).await);
    client.send(&query(A)).await.expect("sent");
    write_message(&mut stream, &query(A)).await.expect("sent");
    let mut work = [rig.judge.next().await, rig.judge.next().await];
    let shared = Arc::downgrade(&rig.proxy.shared);
    drop(rig.proxy);
    for asked in &mut work {
        assert_eq!(soon(asked.stream.read(&mut [0])).await.expect("a clean end"), 0);
    }
    assert!(read(&mut stream).await.is_err());
    assert!(shared.upgrade().is_none());
}

#[tokio::test]
async fn b97_a_client_has_10_s_for_a_whole_query() {
    let mut rig = Rig::new();
    let (query, mut client) = (query(A), tcp(rig.port()).await);
    let good = address(&query, "192.0.2.1");
    for _ in 0..2 {
        write_message(&mut client, &query).await.expect("sent");
        rig.judge.next().await.answer(&good).await;
        assert_eq!(read(&mut client).await.expect("an answer"), good);
    }
    idle().await;
    time::pause();
    let start = Instant::now();
    for byte in [0, 25] {
        time::sleep(Duration::from_secs(4)).await;
        client.write_all(&[byte]).await.expect("sent");
    }
    assert_eq!(soon(client.read(&mut [0])).await.expect("a clean end"), 0);
    // The silence began a little before the clock was stopped.
    let took = start.elapsed();
    assert!(took > Duration::from_secs(9) && took <= Duration::from_millis(10_001), "{took:?}");
}

#[tokio::test]
async fn b97_a_client_that_takes_no_answers_is_closed_too() {
    let mut rig = Rig::new();
    let (query, mut client) = (query(A), tcp(rig.port()).await);
    for _ in 0..500 {
        write_message(&mut client, &query).await.expect("sent");
    }
    let good = large(&query, 60000);
    let mut answered = 0;
    loop {
        idle().await;
        let Ok(asked) = rig.judge.asked.try_recv() else { break };
        asked.answer(&good).await;
        answered += 1;
    }
    assert!(answered < 500 && rig.clients() == (31, 1), "{answered}");
    // It holds the place of a client, not that of a query.
    assert_eq!(rig.queries(), (64, 0));
    time::pause();
    time::sleep(Duration::from_secs(10)).await;
    assert_eq!(rig.clients(), (32, 0));
}

#[tokio::test]
async fn b97_what_is_not_a_query_has_no_answer() {
    let mut rig = Rig::new();
    let port = rig.port();
    let (client, mut stream) = (udp(LO, port).await, tcp(port).await);
    let query = query(A);
    let good = address(&query, "192.0.2.1");
    for packet in [&query[..5], &reply(A, &[]), &query] {
        client.send(packet).await.expect("sent");
        write_message(&mut stream, packet).await.expect("sent");
    }
    for _ in 0..2 {
        let asked = rig.judge.next().await;
        assert_eq!(asked.query, query);
        asked.answer(&good).await;
    }
    assert_eq!(received(&client).await, good);
    assert_eq!(read(&mut stream).await.expect("an answer"), good);
    assert!(rig.judge.is_quiet());
}

#[tokio::test]
async fn b97_a_large_answer_is_cut_over_udp_and_whole_over_tcp() {
    let mut rig = Rig::new();
    let port = rig.port();
    let (client, mut stream) = (udp(LO, port).await, tcp(port).await);
    let (first, second) = (numbered(1), numbered(2));
    client.send(&first).await.expect("sent");
    let good = large(&first, 600);
    rig.judge.next().await.answer(&good).await;
    let cut = received(&client).await;
    assert_eq!(&cut[..], &*fit(&good, 512).expect("an answer"));
    assert!(cut.len() < 512);
    // Two queries at once have two answers, in turn.
    for query in [&first, &second] {
        write_message(&mut stream, query).await.expect("sent");
    }
    for query in [&first, &second] {
        let asked = rig.judge.next().await;
        assert_eq!(&asked.query, query);
        idle().await;
        assert!(rig.judge.is_quiet());
        asked.answer(&large(query, 60000)).await;
        assert_eq!(read(&mut stream).await.expect("an answer"), large(query, 60000));
    }
    write_message(&mut stream, &[0; QUERY + 1]).await.expect("sent");
    assert!(read(&mut stream).await.is_err());
    assert!(rig.judge.is_quiet());
}

#[tokio::test]
async fn b95_new_addresses_are_served_before_the_old_ones_close() {
    let mut rig = Rig::new();
    let [first, second, third] = [2, 3, 4].map(|n| Ipv4Addr::new(127, 0, 0, n));
    let query = query(A);
    let good = address(&query, "192.0.2.1");
    let (before, _) = rig.listen(&[first, second]);
    let (after, old) = rig.listen(&[second, third]);
    assert_eq!(after.keys().copied().collect::<Vec<_>>(), [second, third]);
    assert_eq!(after[&second], before[&second]);
    // The answer comes from the address that was asked, or the client drops it.
    for (at, port) in [(first, before[&first]), (second, before[&second]), (third, after[&third])] {
        let client = udp(at, port).await;
        client.send(&query).await.expect("sent");
        rig.judge.next().await.answer(&good).await;
        assert_eq!(received(&client).await, good, "{at}");
    }
    // A query at work ends with its address, and what it held is free.
    let client = udp(first, before[&first]).await;
    client.send(&query).await.expect("sent");
    let _asked = rig.judge.next().await;
    assert_eq!(rig.queries(), (63, 1));
    let connect = |at: Ipv4Addr, port: u16| async move { TcpStream::connect(SocketAddr::from((at, port))).await.is_ok() };
    assert!(connect(first, before[&first]).await);
    drop(old);
    idle().await;
    assert_eq!(rig.queries(), (64, 0));
    assert!(!connect(first, before[&first]).await && connect(third, after[&third]).await);
    drop(rig.proxy);
    idle().await;
    assert!(!connect(third, after[&third]).await);
}

/// The router tells of an address before the system has it.
#[tokio::test]
async fn b95_an_address_that_is_not_there_yet_is_listened_at() {
    let ahead = Ipv4Addr::new(192, 0, 2, 7);
    let (ports, _old) = Rig::new().listen(&[ahead]);
    assert!(ports[&ahead] != 0);
}
