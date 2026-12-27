//! Помощники апгрейда и туннеля; их берут и тесты `ingress` и `conn`.

use super::*;

/// API на порту, как в ядре: с допуском; соединения и задача приёма.
pub(crate) async fn listen(x: &Px) -> (SocketAddr, Conns, JoinHandle<()>) {
    let gated = guarded(x.app.clone(), x.auth.clone(), x.m.clone());
    let l = Acceptor::bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = l.local_addr().unwrap();
    let conns = Conns::new(gated, Limits::PANEL);
    let accept = conns.accept(l);
    (addr, conns, accept)
}

/// Рукопожатие вошедшей страницы с источника `origin` и сразу за ним — `early`.
pub(super) async fn shake(x: &Px, addr: SocketAddr, path: &str, origin: &str, early: &[u8]) -> TcpStream {
    let mut c = TcpStream::connect(addr).await.unwrap();
    let token = &x.token;
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {addr}\r\nOrigin: {origin}\r\nCookie: {COOKIE}={token}\r\nConnection: keep-alive, Upgrade\r\nUpgrade: WebSocket\r\n\
             Sec-WebSocket-Version: 13\r\nSec-WebSocket-Key: dGhlIHNhbXBsZQ==\r\n\r\n"
    );
    c.write_all(&[req.as_bytes(), early].concat()).await.unwrap();
    c
}

/// Строки до пустой включительно.
pub(crate) async fn head(s: &mut (impl AsyncRead + Unpin)) -> Vec<String> {
    let mut b = Vec::new();
    while !b.ends_with(b"\r\n\r\n") {
        b.push(soon(s.read_u8()).await.expect("конец до пустой строки"));
    }
    String::from_utf8(b).unwrap().split("\r\n").map(str::to_owned).collect()
}

pub(crate) async fn reads(s: &mut (impl AsyncRead + Unpin), want: impl AsRef<[u8]>) {
    let want = want.as_ref();
    let mut b = vec![0; want.len()];
    soon(s.read_exact(&mut b)).await.unwrap();
    assert_eq!(b, want, "{}", String::from_utf8_lossy(&b));
}

/// Сокет `127.0.0.1:at`, принявший `127.0.0.1:from`: поля `/proc/net/tcp`.
fn accepted(at: u16, from: u16) -> Vec<String> {
    let ends = [at, from].map(|port| format!("0100007F:{port:04X}"));
    let all = std::fs::read_to_string("/proc/net/tcp").unwrap();
    all.lines().map(|l| l.split_whitespace().map(str::to_owned).collect()).find(|f: &Vec<_>| f[1..3] == ends).unwrap()
}

fn hex(s: &str) -> usize {
    usize::from_str_radix(s, 16).unwrap()
}

/// Молчащее соединение со слушателем `addr` ядро проверит в пределах минуты.
pub(crate) async fn checked(addr: SocketAddr) {
    let mut c = TcpStream::connect(addr).await.unwrap();
    stuck(&mut Box::pin(ends(&mut c))).await;
    let row = accepted(addr.port(), c.local_addr().unwrap().port());
    // Таймер 2 — keepalive; срок — в сотых секунды.
    let (timer, left) = row[5].split_once(':').unwrap();
    assert!(timer == "02" && (5000..=6000).contains(&hex(left)), "{row:?}");
}

/// Цель `l` приняла запрос и молчит, клиент ушёл, а от него осталось непрочитанное: соединение с целью
/// кончается. `headers` — в каждый запрос.
pub(crate) async fn abandoned(addr: SocketAddr, l: &UnixListener, path: &str, headers: &str) {
    for (start, own, rest) in [
        ("POST", "Content-Length: 1048576\r\n", None),
        ("POST", "Content-Length: 20971520\r\n", None),
        ("GET", "", Some("GET / HT")),
        ("GET", "Connection: Upgrade\r\nUpgrade: websocket\r\n", Some("early")),
    ] {
        let mut c = TcpStream::connect(addr).await.unwrap();
        c.write_all(format!("{start} {path} HTTP/1.1\r\n{headers}{own}\r\n{}", rest.unwrap_or_default()).as_bytes()).await.unwrap();
        let (mut t, _) = soon(l.accept()).await.unwrap();
        head(&mut t).await;
        loop {
            stuck(&mut Box::pin(async { drop(t.ready(Interest::PRIORITY).await) })).await;
            // Больше, чем hyper держит у себя: дальше он не читает. И меньше приёмного буфера: конец дойдёт.
            if rest.is_some() || hex(accepted(addr.port(), c.local_addr().unwrap().port())[4].split_once(':').unwrap().1) > 32 * 1024 {
                break;
            }
            c.write_all(&[b'x'; 8 * 1024]).await.unwrap();
        }
        drop(c);
        assert!(soon(t.ready(Interest::PRIORITY)).await.unwrap().is_read_closed(), "{start} {own}");
    }
}

/// Кадр клиента с телом в `len` байт. Тело похоже на заголовки: сбившийся разбор примет его за кадры.
pub(super) fn frame_of(opcode: u8, len: usize) -> Vec<u8> {
    let mut f = vec![0x80 | opcode];
    match len {
        0..126 => f.push(0x80 | len as u8),
        126..65536 => {
            f.push(0x80 | 126);
            f.extend((len as u16).to_be_bytes());
        }
        _ => {
            f.push(0x80 | 127);
            f.extend((len as u64).to_be_bytes());
        }
    }
    f.extend([0x82; 4]);
    f.extend(std::iter::repeat_n(0x82, len));
    f
}

pub(crate) async fn ends(s: &mut (impl AsyncRead + Unpin)) {
    assert_eq!(soon(s.read(&mut [0; 16])).await.unwrap(), 0, "не конец");
}

/// Открытый туннель `hello`: клиент, модуль и то, что каждый из них увидел в рукопожатии.
pub(crate) async fn opened(x: &Px, addr: SocketAddr, path: &str) -> (TcpStream, UnixStream, Vec<String>, Vec<String>) {
    let sock = x.m.sock("hello").unwrap();
    std::fs::remove_file(&sock).unwrap();
    let l = UnixListener::bind(&sock).unwrap();
    let mut c = shake(x, addr, path, &format!("http://{addr}"), &frame_of(2, 4)).await;
    let (mut m, _) = soon(l.accept()).await.unwrap();
    let req = head(&mut m).await;
    let resp = "HTTP/1.1 101 Switching Protocols\r\nConnection: Upgrade\r\nUpgrade: websocket\r\n\
                    Sec-WebSocket-Accept: x\r\nSet-Cookie: sid=evil\r\n\r\nвывод";
    m.write_all(resp.as_bytes()).await.unwrap();
    let resp = head(&mut c).await;
    // Байты, пришедшие одним куском с рукопожатием, не теряются.
    reads(&mut m, frame_of(2, 4)).await;
    reads(&mut c, "вывод").await;
    (c, m, req, resp)
}

pub(crate) fn has(h: &[String], line: &str) -> bool {
    h.iter().any(|l| l == line)
}

/// Часы — сразу на `d` вперёд. Обмен через сокеты — на идущих: стоящие прыгали бы, не дождавшись его.
pub(crate) async fn pass(d: Duration) {
    tokio::time::pause();
    tokio::time::advance(d).await;
    tokio::time::resume();
}

pub(crate) async fn tcp_pair() -> (TcpStream, TcpStream) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let (a, b) = tokio::join!(TcpStream::connect(l.local_addr().unwrap()), l.accept());
    (a.unwrap(), b.unwrap().0)
}

/// Пишет, пока сокет принимает: дальше буферы полны. Возврат — записанное.
pub(super) fn fill(mut write: impl FnMut(&[u8]) -> std::io::Result<usize>) -> Vec<u8> {
    let mut sent = Vec::new();
    loop {
        let chunk: Vec<u8> = (sent.len()..).take(8192).map(|i| (i % 251) as u8).collect();
        match write(&chunk) {
            Ok(n) => sent.extend_from_slice(&chunk[..n]),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => return sent,
            Err(e) => panic!("{e}"),
        }
    }
}

/// Туннель, который дошёл до ожидания и не кончился.
pub(crate) async fn stuck(t: &mut (impl Future<Output = ()> + Unpin)) {
    tokio::select! {
        biased;
        () = t => panic!("туннель кончился раньше стороны"),
        () = async { for _ in 0..100 { yield_now().await } } => {}
    }
}
