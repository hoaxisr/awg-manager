//! The proxy between real clients on `lo` and a stand-in shoes on its two sockets.

use std::net::SocketAddr;

use awgm_devkit::{TmpDir, soon};
use awgm_net::{QTYPE_A as A, build_dns_reply};
use tokio::net::{UnixListener, UnixStream};
use tokio::sync::mpsc::{UnboundedReceiver, unbounded_channel};
use tokio::time::{self, Instant};

use super::*;
use crate::dnsproxy::ask::{FAKE, JUDGE};
use crate::dnsproxy::wire::tests::{add, query, reply};

const LO: Ipv4Addr = Ipv4Addr::LOCALHOST;

/// A query as shoes got it, on its connection.
struct Asked {
    query: Vec<u8>,
    stream: UnixStream,
}

impl Asked {
    async fn answer(mut self, reply: &[u8]) {
        write_message(&mut self.stream, reply).await.expect("the proxy listens");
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
}

impl Rig {
    /// shoes is ready.
    fn new() -> Rig {
        let dir = TmpDir::new("dnsproxy");
        let proxy = Proxy::new(Handle::current(), dir.to_path_buf());
        proxy.tell(Shoes::Ready);
        Rig { judge: Side::open(&dir, JUDGE), fake: Side::open(&dir, FAKE), proxy, dir }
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

    fn free_clients(&self) -> usize {
        self.proxy.shared.clients.places.available_permits()
    }

    /// A query past the client sockets, on its way.
    fn ask(&self, query: &[u8]) -> tokio::task::JoinHandle<Vec<u8>> {
        let (shared, query) = (Arc::clone(&self.proxy.shared), query.to_vec());
        tokio::spawn(async move { shared.answer(&query).await.expect("it is a query") })
    }
}

/// A client that takes answers from the asked address only.
async fn udp(address: Ipv4Addr, port: u16) -> UdpSocket {
    let socket = UdpSocket::bind("127.0.0.1:0").await.expect("a socket");
    socket.connect((address, port)).await.expect("an address");
    socket
}

async fn received(socket: &UdpSocket) -> Vec<u8> {
    let mut packet = vec![0; 65535];
    let size = soon(socket.recv(&mut packet)).await.expect("a packet");
    packet.truncate(size);
    packet
}

async fn tcp(port: u16) -> TcpStream {
    soon(TcpStream::connect((LO, port))).await.expect("a connection")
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
    loop {
        let table = std::fs::read_to_string("/proc/net/udp").expect("the table");
        // A line can be missed while sockets of others come and go.
        if let Some(line) = table.lines().find(|l| l.split_whitespace().nth(1) == Some(&at)) {
            return !line.split_whitespace().nth(4).expect("the queues").ends_with(":00000000");
        }
    }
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
async fn b93_any_is_refused_without_shoes() {
    let mut rig = Rig::new();
    let query = query(ANY);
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
    rig.judge = Side { asked: unbounded_channel().1, _task: JoinSet::new() };
    drop(asked);
    time::sleep(Duration::from_secs(1)).await;
    rig.proxy.tell(Shoes::Starting);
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

#[tokio::test(start_paused = true)]
async fn b94_a_shoes_that_does_not_come_back_is_servfail_when_the_time_is_out() {
    let mut rig = Rig::new();
    let query = query(A);
    for word in [Shoes::Starting, Shoes::Ready] {
        // Ready, it was told, but nobody listens.
        std::fs::remove_file(rig.dir.join(JUDGE)).expect("the socket");
        rig.proxy.tell(word);
        let start = Instant::now();
        for answer in [rig.ask(&query), rig.ask(&query)] {
            assert_eq!(soon(answer).await.expect("an answer"), servfail(&query));
        }
        assert_took(start, Duration::from_secs(6));
        let said = log::take_lines();
        assert!(said.len() == 1 && said[0].starts_with("W ") && !said[0].contains("example"), "{said:?}");
        rig.judge = Side::open(&rig.dir, JUDGE);
    }
}

#[tokio::test(start_paused = true)]
async fn b94_nobody_waits_for_a_shoes_stopped_for_good() {
    let mut rig = Rig::new();
    let query = query(A);
    rig.proxy.tell(Shoes::Starting);
    let start = Instant::now();
    let waiting = rig.ask(&query);
    tokio::task::yield_now().await;
    rig.proxy.tell(Shoes::Stopped);
    for answer in [waiting, rig.ask(&query)] {
        assert_eq!(soon(answer).await.expect("an answer"), servfail(&query));
    }
    assert_eq!(start.elapsed(), Duration::ZERO);
    assert!(rig.judge.is_quiet());
}

#[tokio::test(start_paused = true)]
async fn b97_a_query_that_shoes_cannot_read_does_not_hold_its_place() {
    let mut rig = Rig::new();
    let query = query(A);
    let start = Instant::now();
    let answer = rig.ask(&query);
    for _ in 0..2 {
        drop(rig.judge.next().await);
    }
    assert_eq!(soon(answer).await.expect("an answer"), servfail(&query));
    assert_eq!(start.elapsed(), Duration::ZERO);
}

#[tokio::test]
async fn b97_the_65th_query_is_read_when_one_of_the_64_has_ended() {
    let mut rig = Rig::new();
    let port = rig.port();
    let client = udp(LO, port).await;
    // Twice: the line is said again once all the work has ended.
    for _ in 0..2 {
        log::take_lines();
        let mut work = Vec::new();
        for id in 0..63 {
            client.send(&numbered(id)).await.expect("sent");
            work.push(rig.judge.next().await);
        }
        let mut others = [(tcp(port).await, numbered(64)), (tcp(port).await, numbered(65))];
        write_message(&mut others[0].0, &others[0].1).await.expect("sent");
        work.push(rig.judge.next().await);
        client.send(&numbered(63)).await.expect("sent");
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
            assert_eq!(received(&client).await, good);
            work.push(rig.judge.next().await);
        }
        assert!(!unread(port));
        assert_eq!(lines("64 queries"), 1);
        for asked in work {
            let good = address(&asked.query, "192.0.2.1");
            asked.answer(&good).await;
        }
        for (other, query) in &mut others {
            assert_eq!(read(other).await.expect("an answer"), address(query, "192.0.2.1"));
        }
        for _ in 0..62 {
            received(&client).await;
        }
        idle().await;
    }
}

#[tokio::test]
async fn b97_the_33rd_client_is_served_when_one_of_the_32_has_left() {
    let mut rig = Rig::new();
    let port = rig.port();
    let mut clients = Vec::new();
    for _ in 0..32 {
        clients.push(tcp(port).await);
    }
    idle().await;
    let (query, mut last) = (query(A), tcp(port).await);
    write_message(&mut last, &query).await.expect("sent");
    idle().await;
    assert!(rig.judge.is_quiet());
    assert_eq!(lines("32 TCP clients"), 1);
    clients.pop();
    let good = address(&query, "192.0.2.1");
    rig.judge.next().await.answer(&good).await;
    assert_eq!(read(&mut last).await.expect("an answer"), good);
    // All the places are taken: the client that was served gives its own back at
    // once, and not for its silence.
    idle().await;
    assert_eq!(rig.free_clients(), 1);
    assert!(read(&mut last).await.is_err());
}

#[tokio::test]
async fn b97_a_client_has_10_s_for_a_whole_query() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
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
    assert!(answered < 500 && rig.free_clients() == 31, "{answered}");
    // It holds the place of a client, not that of a query.
    assert_eq!(rig.proxy.shared.queries.places.available_permits(), 64);
    time::pause();
    time::sleep(Duration::from_secs(10)).await;
    assert_eq!(rig.free_clients(), 32);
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
    let connect = |at: Ipv4Addr, port: u16| async move { TcpStream::connect(SocketAddr::from((at, port))).await.is_ok() };
    assert!(connect(first, before[&first]).await);
    drop(old);
    idle().await;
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
