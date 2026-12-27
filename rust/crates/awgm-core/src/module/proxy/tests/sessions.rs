//! Тесты связи туннеля и тел с сессией входа.

use super::*;

// Мутации: не ставить; любое из значений; панель — без `Watched` → красный.
#[tokio::test]
async fn proxy_clients_are_checked_by_keepalive() {
    assert_eq!(keepalive_of(&Watched::new(tcp_pair().await.1).into_inner()), [1, 60, 10, 3]);
    let x = px().await;
    let (addr, _conns, _accept) = listen(&x).await;
    checked(addr).await;
    x.fin().await;
}

// Мутации: hyper — сам сокет; не рвать брошенное соединение с модулем → красный.
#[tokio::test]
async fn proxy_client_gone_with_unread_closes_upstream() {
    let x = px().await;
    let (addr, _conns, _accept) = listen(&x).await;
    let sock = x.m.sock("hello").unwrap();
    std::fs::remove_file(&sock).unwrap();
    let l = UnixListener::bind(&sock).unwrap();
    abandoned(addr, &l, "/api/m/hello/x", &format!("Host: {addr}\r\nOrigin: http://{addr}\r\nCookie: {COOKIE}={}\r\n", x.token)).await;
    x.fin().await;
}

pub(super) const MIN: Duration = Duration::from_secs(60);

// B32. Клиент видит обрыв без кадра Close (в браузере 1006), модуль — конец. Мутация: туннель без аренды →
// красный.
#[tokio::test]
async fn proxy_tunnel_closed_on_logout() {
    let x = px().await;
    let (addr, _conns, _accept) = listen(&x).await;
    let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/ws").await;
    x.logout().await;
    ends(&mut c).await;
    ends(&mut m).await;
    x.fin().await;
}

// Мутации: тело без аренды; конец входа — как конец тела → красный.
#[tokio::test]
async fn proxy_stream_body_closed_on_logout() {
    let x = px().await;
    let (addr, _conns, _accept) = listen(&x).await;
    let (_go_tx, go) = oneshot::channel();
    let (closed, closed_rx) = oneshot::channel();
    *x.sse.lock().unwrap() = Some((go, closed));
    let mut c = TcpStream::connect(addr).await.unwrap();
    c.write_all(format!("GET /api/m/hello/sse HTTP/1.1\r\nHost: {addr}\r\nCookie: {COOKIE}={}\r\n\r\n", x.token).as_bytes()).await.unwrap();
    assert_eq!(head(&mut c).await[0], "HTTP/1.1 200 OK");
    reads(&mut c, "21\r\nevent: hello.s\ndata: {\"step\":1}\n\n\r\n").await;
    x.logout().await;
    // Обрыв: завершающего куска нет, и недосланное не сойдёт за целое.
    ends(&mut c).await;
    soon(closed_rx).await.expect("модуль не увидел закрытия");
    x.fin().await;
}

// Решение 6 плана входа. Мутации: продлевать и на выводе; и на pong; и на ack; не продлевать вовсе → красный.
#[tokio::test]
async fn proxy_client_input_slides_session() {
    let x = px_for_hour().await;
    let (addr, _conns, _accept) = listen(&x).await;
    let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/ws").await;
    for _ in 0..12 {
        pass(10 * MIN).await;
        c.write_all(&frame_of(2, 1)).await.unwrap();
        reads(&mut m, frame_of(2, 1)).await;
    }
    for minutes in [10, 10, 10, 10, 10, 9] {
        pass(minutes * MIN).await;
        // Без человека: pong браузера и ack страницы на вывод.
        let ack = [&[0x81, 0x80 | 17, 0, 0, 0, 0][..], br#"{"t":"ack","n":1}"#].concat();
        for f in [frame_of(10, 0), ack] {
            c.write_all(&f).await.unwrap();
            reads(&mut m, f).await;
        }
        m.write_all(b"o").await.unwrap();
        reads(&mut c, "o").await;
    }
    pass(MIN).await;
    ends(&mut c).await;
    ends(&mut m).await;
    x.fin().await;
}

// Мутация: продлевать на каждый кадр → красный.
#[tokio::test]
async fn proxy_client_input_slides_at_most_once_a_minute() {
    let x = px_for_hour().await;
    let (addr, _conns, _accept) = listen(&x).await;
    let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/ws").await;
    pass(MIN / 2).await;
    c.write_all(&frame_of(2, 1)).await.unwrap();
    reads(&mut m, frame_of(2, 1)).await;
    pass(60 * MIN - MIN / 2).await;
    ends(&mut c).await;
    x.fin().await;
}

/// Сессия без ядра: она, её токен и вошедший по ней.
pub(super) fn entered(d: &TmpDir) -> (session::Sessions, String, Entry) {
    let (sessions, _) = session::Sessions::load(d.join("auth.json"), 60 * MIN, || 1);
    let token = sessions.create(Who { login: "admin".into(), method: session::Method::Router }, None);
    let Lookup::Live(lease) = sessions.lookup(&token) else { panic!("сессии нет") };
    (sessions, token, Entry::Session(lease))
}

// Начало кадра пришло вместе с рукопожатием. Мутация: не разбирать его → кадр не узнан, красный.
#[tokio::test]
async fn proxy_client_frame_split_by_handshake_slides_session() {
    let d = TmpDir::new("proxy");
    let (sessions, token, entry) = entered(&d);
    let ((mut c_far, c), (mut m_far, m)) = (tcp_pair().await, UnixStream::pair().unwrap());
    // Без первого байта такой кадр сошёл бы за служебный.
    let f = frame_of(2, 8);
    let head = Bytes::copy_from_slice(&f[..1]);
    let t = tokio::spawn(async move { tunnel((c, head), (m, Bytes::new()), &entry).await });
    reads(&mut m_far, &f[..1]).await;
    pass(30 * MIN).await;
    c_far.write_all(&f[1..]).await.unwrap();
    reads(&mut m_far, &f[1..]).await;
    pass(59 * MIN).await;
    assert!(sessions.peek(&token).is_some());
    pass(MIN).await;
    soon(t).await.unwrap();
}

// Мутации: ввод — и служебные кадры; и текстовые; и продолжение → красный.
#[test]
fn frames_only_binary_counts() {
    for opcode in [0, 1, 2, 8, 9, 10] {
        assert_eq!(Frames::default().input(&frame_of(opcode, 3)), opcode == 2, "{opcode}");
    }
}

// Кадр узнан на последнем байте заголовка, как бы ни пришли байты, и следующий — на своём месте. Мутации:
// начало заголовка забывается между чтениями; длина 126 и 127 — сама по себе; порядок её байт; тело не
// пропускается → красный.
#[test]
fn frames_header_split_by_byte_and_long_lengths() {
    for (len, header) in [(0, 6), (125, 6), (126, 8), (300, 8), (65_535, 8), (65_536, 14), (70_000, 14)] {
        for opcode in [2, 10] {
            let stream = [frame_of(opcode, len), frame_of(2, 0)].concat();
            let want = if opcode == 2 { vec![header, header + len + 6] } else { vec![header + len + 6] };
            let mut f = Frames::default();
            let at: Vec<usize> = (1..=stream.len()).filter(|n| f.input(&stream[n - 1..*n])).collect();
            assert_eq!(at, want, "{opcode} {len}");
        }
    }
}

// Мутация: смотреть только первый кадр чтения → красный.
#[test]
fn frames_two_in_one_read() {
    let (pong, data) = (frame_of(10, 2), frame_of(2, 2));
    for (read, want) in [([&pong[..], &data].concat(), true), ([&data[..], &pong].concat(), true), ([&pong[..], &pong].concat(), false)] {
        assert_eq!(Frames::default().input(&read), want);
    }
}

// Мутации: кадр без маски; неизвестный код — годные → красный.
#[test]
fn frames_after_a_bad_one_do_not_count() {
    for bad in [&[0x82, 0][..], &[0x83, 0x80, 0, 0, 0, 0], &[0x8b, 0x80, 0, 0, 0, 0]] {
        let mut f = Frames::default();
        assert!(!f.input(bad) && !f.input(&frame_of(2, 1)), "{bad:?}");
    }
}

// Мутация: аренда и у публичных путей → красный.
#[tokio::test]
async fn proxy_public_tunnel_outlives_logout() {
    let x = px().await;
    let (addr, _conns, _accept) = listen(&x).await;
    let (mut c, mut m, ..) = opened(&x, addr, "/api/m/hello/pub/ws").await;
    x.logout().await;
    for _ in 0..2 {
        c.write_all(b"in").await.unwrap();
        reads(&mut m, "in").await;
        m.write_all(b"out").await.unwrap();
        reads(&mut c, "out").await;
        pass(24 * 60 * MIN).await;
    }
    x.fin().await;
}
