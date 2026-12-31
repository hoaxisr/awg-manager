//! Разбор ответа, границы и закрытие соединения.

use super::*;
use super::names::named;
use super::names::system;
use super::names::NAME;

// B7. 3xx — уже ответ: перенаправление не выполняется.
#[tokio::test]
async fn http_200_to_399_ok() {
    for status in ["200 OK", "204 No Content", "302 Found", "399 X"] {
        let o = http(resp(status, "location: http://192.0.2.1/\r\n", "")).await;
        let want = Outcome { ok: true, latency_ms: o.latency_ms, colo: String::new(), loc: String::new(), cause: None, error: String::new(), date: None };
        assert_eq!(o, want, "{status}");
        assert!(o.latency_ms.is_some_and(|ms| ms >= 1), "{status}: {o:?}");
    }
}

// Время сервера — и из отказа: часам диагностики годится любой ответ. Мутация: дата не передана.
#[tokio::test]
async fn server_time_is_kept() {
    for (status, date, want) in [
        ("200 OK", "date: Sun, 06 Nov 1994 08:49:37 GMT\r\n", Some(784_111_777)),
        ("503 X", "date: Sun, 06 Nov 1994 08:49:37 GMT\r\n", Some(784_111_777)),
        ("200 OK", "date: вчера\r\n", None),
    ] {
        assert_eq!(http(resp(status, date, "")).await.date, want, "{status} {date}");
    }
}

// Так отвечает `cp.cloudflare.com` через WARP. Мутация: запрос без `User-Agent` → красный.
#[tokio::test]
async fn request_names_an_agent() {
    let url = serve_with(|head| {
        let named = head.contains("\r\nuser-agent: mozilla/5.0\r\n");
        resp(if named { "204 No Content" } else { "403 Forbidden" }, "", "")
    })
    .await;
    let o = run(spec(CheckMethod::Http, url)).await;
    assert_eq!((o.ok, o.error.as_str()), (true, ""));
}

// B7. Мутация: успех до 500 → красный.
#[tokio::test]
async fn http_400_fails_no_link() {
    for code in [400, 404, 503] {
        let o = http(resp(&format!("{code} X"), "", "")).await;
        assert_eq!((o.ok, o.cause, o.error), (false, Some(CheckCause::NoLink), format!("ответ HTTP {code}")));
    }
    let refused = TcpSocket::new_v4().unwrap();
    refused.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let o = run(spec(CheckMethod::Http, format!("http://{}/", refused.local_addr().unwrap()))).await;
    assert_eq!((o.ok, o.cause, o.latency_ms), (false, Some(CheckCause::NoLink), None), "{o:?}");
}

// B1: соединение — только в интерфейсе туннеля. Имя даёт системный резолвер: до соединения интерфейс
// не спрашивает никто. Мутация: соединение без интерфейса → красный.
#[tokio::test(start_paused = true)]
async fn connection_never_leaves_its_interface() {
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    l.set_nonblocking(true).unwrap();
    let url = format!("http://{NAME}:{}/", l.local_addr().unwrap().port());
    let p = NetProbe::new(system(&[Ipv4Addr::LOCALHOST.into()]));
    let o = p.run(ProbeSpec { iface: "awgm_no_such0".into(), ..spec(CheckMethod::Http, url) }).await;
    assert_eq!((o.ok, o.error.as_str()), (false, "соединение: интерфейс не поднят"));
    assert!(l.accept().is_err(), "соединение ушло мимо интерфейса");
}

// B1, B9: и запрос имени — только в нём. Мутация: запрос без интерфейса → красный.
#[tokio::test(start_paused = true)]
async fn name_query_never_leaves_its_interface() {
    let udp = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    udp.set_nonblocking(true).unwrap();
    let p = NetProbe { dns: Arc::new(FakeResolve::default()), dns_port: udp.local_addr().unwrap().port() };
    let s = spec(CheckMethod::Http, format!("http://{NAME}/"));
    let o = p.run(ProbeSpec { iface: "awgm_no_such0".into(), dns: vec![Ipv4Addr::LOCALHOST.into()], ..s }).await;
    assert_eq!((o.ok, o.error), (false, format!("{NAME}: интерфейс не поднят")));
    assert!(udp.recv_from(&mut [0; 512]).is_err(), "запрос имени ушёл мимо интерфейса");
}

// B7а. Мутация: не заполнять `colo` → красный.
#[tokio::test]
async fn warp_ok_reports_place() {
    let o = warp(&trace("HEL", "warp=on\n"), &["DME"]).await;
    assert_eq!((o.ok, o.colo.as_str(), o.loc.as_str(), o.cause, o.error.as_str()), (true, "HEL", "FI", None, ""));
    assert!(o.latency_ms.is_some());
}

#[tokio::test]
async fn warp_plus_is_ok() {
    assert!(warp(&trace("HEL", "warp=plus\n"), &[]).await.ok);
}

#[tokio::test]
async fn warp_off_is_not_warp() {
    let o = warp(&trace("HEL", "warp=off\n"), &["HEL"]).await;
    assert_eq!((o.ok, o.cause, o.colo.as_str()), (false, Some(CheckCause::NotWarp), "HEL"));
    assert!(o.latency_ms.is_some(), "{o:?}");
    assert_eq!(o.error, "сервер отвечает, но WARP на нём не работает");
}

// Мутация: пустой `warp` — успех (так в 2.x) → красный.
#[tokio::test]
async fn missing_warp_is_not_warp() {
    for w in ["", "warp=\n"] {
        let o = warp(&trace("HEL", w), &[]).await;
        assert_eq!((o.ok, o.cause), (false, Some(CheckCause::NotWarp)), "{w:?}");
    }
}

// Мутация: сравнение с учётом регистра → красный.
#[tokio::test]
async fn warp_skipped_place_fails_with_place() {
    let o = warp(&trace("dme", "warp=on\n"), &["ARN", "DME"]).await;
    assert_eq!((o.ok, o.cause, o.colo.as_str(), o.loc.as_str()), (false, Some(CheckCause::SkippedPlace), "DME", "FI"));
    assert!(o.latency_ms.is_some() && !o.error.is_empty(), "{o:?}");
}

// Страница-заглушка — не «WARP не работает», а «связи нет». Мутация: `not_warp` → красный.
#[tokio::test]
async fn warp_garbage_200_is_no_link() {
    let long = format!("colo={}\nwarp=on\n", "A".repeat(8));
    for body in ["<html>Доступ ограничен</html>", "", "warp=on\n", "colo=<b>\nwarp=on\n", &long] {
        let o = warp(body, &[]).await;
        assert_eq!((o.ok, o.cause, o.error.as_str()), (false, Some(CheckCause::NoLink), UNRECOGNIZED), "{body}");
    }
    let url = serve(resp("403 Forbidden", "", &trace("HEL", "warp=on\n"))).await;
    assert_eq!(run(spec(CheckMethod::Warp, url)).await.cause, Some(CheckCause::NoLink));
}

// Адрес выхода — личные данные. Мутация: тело ответа в тексте ошибки → красный.
#[tokio::test]
async fn trace_ip_never_leaves() {
    for (colo, w) in [("HEL", "warp=on\n"), ("DME", "warp=on\n"), ("HEL", "warp=off\n"), ("", "")] {
        let o = format!("{:?}", warp(&trace(colo, w), &["DME"]).await);
        assert!(!o.contains("203.0.113"), "{o}");
    }
}

// Мутация: читать тело до конца → срок пробы вместо отказа, красный.
#[tokio::test(start_paused = true)]
async fn body_is_capped() {
    let t = Instant::now();
    // Без длины: конец — закрытие соединения, а его не будет.
    let url = serve(format!("HTTP/1.1 200 OK\r\n\r\n{}{}", trace("HEL", "warp=on\n"), "x".repeat(1 << 20))).await;
    let o = run(spec(CheckMethod::Warp, url)).await;
    assert_eq!((o.ok, o.cause, o.error.as_str()), (false, Some(CheckCause::NoLink), UNRECOGNIZED));
    assert!(t.elapsed() < CONNECT_BOUND, "{:?}", t.elapsed());
}

// Мутация: снять `max_buf_size` → красный.
#[tokio::test]
async fn head_is_capped() {
    let o = http(resp("200 OK", &format!("x: {}\r\n", "x".repeat(4 * HEAD_MAX)), "")).await;
    assert_eq!((o.ok, o.cause), (false, Some(CheckCause::NoLink)), "{o:?}");
}

#[tokio::test(start_paused = true)]
async fn silent_server_ends_at_bound() {
    let url = serve(String::new()).await;
    let t = Instant::now();
    let o = run(spec(CheckMethod::Http, url)).await;
    assert_eq!((t.elapsed(), o.ok, o.cause), (Duration::from_secs(7), false, Some(CheckCause::NoLink)), "{o:?}");
}

/// Сервер, до которого не дойти: очередь приёма занята, и ядро молча отбрасывает следующий SYN.
async fn deaf(at: SocketAddr) -> (TcpListener, TcpStream) {
    let l = TcpSocket::new_v4().unwrap();
    l.bind(at).unwrap();
    let l = l.listen(0).unwrap();
    let held = TcpStream::connect(l.local_addr().unwrap()).await.unwrap();
    (l, held)
}

// Мутация: срок соединения — срок пробы → красный.
#[tokio::test(start_paused = true)]
async fn connect_ends_at_its_bound() {
    let d = deaf("127.0.0.1:0".parse().unwrap()).await;
    let at = d.0.local_addr().unwrap();
    let t = Instant::now();
    let o = run(spec(CheckMethod::Http, format!("http://{at}/"))).await;
    assert_eq!((t.elapsed(), o.cause, o.latency_ms), (Duration::from_secs(3), Some(CheckCause::NoLink), None), "{o:?}");
}

// B7. Мутации: срок соединения — один на все адреса; задержка — от первого адреса; снят срок пробы → красный.
#[tokio::test(start_paused = true)]
async fn silent_address_leaves_the_next_its_bound() {
    let url = named().await;
    let port = url.parse::<Uri>().unwrap().port_u16().unwrap();
    let ip = |n| Ipv4Addr::new(127, 0, 0, n);
    let mut held = vec![];
    for n in 2..=4 {
        held.push(deaf((ip(n), port).into()).await);
    }
    let probe = |ips: [u8; 3]| {
        let p = NetProbe::new(system(&ips.map(|n| ip(n).into())));
        p.run(spec(CheckMethod::Http, url.clone()))
    };
    let t = Instant::now();
    let o = probe([2, 1, 3]).await;
    assert_eq!((o.ok, t.elapsed()), (true, CONNECT_BOUND), "{o:?}");
    assert!(o.latency_ms.is_some_and(|ms| ms < 100), "{o:?}");
    let t = Instant::now();
    let o = probe([2, 3, 4]).await;
    assert_eq!((o.ok, t.elapsed()), (false, PROBE_BOUND), "{o:?}");
}

/// Сервер, который после `reply` молчит: адрес, «запрос получен», «клиент закрыл соединение».
async fn hold(reply: &'static str) -> (String, oneshot::Receiver<()>, oneshot::Receiver<()>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}/x", l.local_addr().unwrap());
    let ((asked, on_asked), (closed, on_closed)) = (oneshot::channel(), oneshot::channel());
    tokio::spawn(async move {
        let (mut s, _) = l.accept().await.unwrap();
        read_req(&mut s).await.unwrap();
        s.write_all(reply.as_bytes()).await.unwrap();
        asked.send(()).unwrap();
        assert!(read_req(&mut s).await.is_none());
        closed.send(()).unwrap();
    });
    (url, on_asked, on_closed)
}

// П1: пробу снимают `abort`. Мутация: запрос — в отдельной задаче, проба ждёт её итога → красный.
#[tokio::test(start_paused = true)]
async fn aborted_probe_closes_connection() {
    let (url, asked, closed) = hold("").await;
    let t = tokio::spawn(run(spec(CheckMethod::Http, url)));
    asked.await.unwrap();
    t.abort();
    tokio::time::timeout(Duration::from_secs(60), closed).await.expect("соединение осталось").unwrap();
}

// И по сроку: до ответа и посреди тела. Мутация та же.
#[tokio::test(start_paused = true)]
async fn expired_probe_closes_connection() {
    let mut got = vec![];
    for (method, reply) in [(CheckMethod::Http, ""), (CheckMethod::Warp, "HTTP/1.1 200 OK\r\ncontent-length: 99\r\n\r\ncolo=")] {
        let (url, _asked, closed) = hold(reply).await;
        let t = Instant::now();
        assert!(!run(spec(method, url)).await.ok);
        assert_eq!(t.elapsed(), PROBE_BOUND, "{method:?}");
        got.push(tokio::time::timeout(Duration::from_secs(60), closed).await.is_ok());
    }
    assert_eq!(got, [true, true], "соединение осталось");
}
