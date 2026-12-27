use super::*;
use crate::testutil::TmpDir;
use serde_json::json;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};
use std::sync::{Arc, Mutex};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::TcpListener;
use tokio::time::Instant;

fn cfg(addr: SocketAddr) -> RciConfig {
    RciConfig { addr, ..RciConfig::router() }
}

pub(in crate::ndms) use crate::testutil::{read_req, resp};

/// Сервер с keep-alive: на каждый запрос — ответ `f(голова)`; головы копятся по порядку.
async fn serve(f: fn(&str) -> String) -> (SocketAddr, Arc<Mutex<Vec<String>>>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let heads = Arc::new(Mutex::new(Vec::new()));
    let h = heads.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let h = h.clone();
            tokio::spawn(async move {
                while let Some((head, _)) = read_req(&mut s).await {
                    h.lock().unwrap().push(head.clone());
                    s.write_all(f(&head).as_bytes()).await.unwrap();
                }
            });
        }
    });
    (addr, heads)
}

#[tokio::test]
async fn rci_get_returns_json() {
    let (addr, _) = serve(|head| {
        if head.starts_with("get /rci/show/version/ http/1.1") {
            resp("200 OK", "", r#"{"release":"5.02.C.2.0-1"}"#)
        } else {
            resp("404 Not Found", "", "")
        }
    })
    .await;
    let v = spawn(cfg(addr)).get("show/version/").await.unwrap();
    assert_eq!(v, json!({"release": "5.02.C.2.0-1"}));
}

#[tokio::test]
async fn rci_post_hits_trailing_slash() {
    let (addr, _) = serve(|head| {
        if head.starts_with("post /rci/ http/1.1") {
            resp("200 OK", "", "{}")
        } else {
            resp("405 Method Not Allowed", "", "")
        }
    })
    .await;
    let v = spawn(cfg(addr)).post(&json!({"system": {}})).await.unwrap();
    assert_eq!(v, json!({}));
}

#[tokio::test]
async fn rci_sends_host_user_agent_content_type() {
    let (addr, heads) = serve(|_| resp("200 OK", "", "{}")).await;
    let rci = spawn(cfg(addr));
    rci.get("show/version/").await.unwrap();
    rci.post(&json!({})).await.unwrap();
    let heads = heads.lock().unwrap().clone();
    let ua = format!("\r\nuser-agent: awgm-core/{}\r\n", crate::VERSION.to_lowercase());
    let host = format!("\r\nhost: {addr}\r\n");
    let ct = "\r\ncontent-type: application/json\r\n";
    assert!(heads[0].contains(&ua) && heads[0].contains(&host), "{}", heads[0]);
    assert!(!heads[0].contains(ct), "{}", heads[0]);
    assert!(heads[1].contains(&ua) && heads[1].contains(&host) && heads[1].contains(ct), "{}", heads[1]);
}

#[tokio::test]
async fn rci_http_error_carries_x_detail() {
    let (addr, _) = serve(|_| resp("403 Forbidden", "x-detail: 0x9999\r\n", "")).await;
    let e = spawn(cfg(addr)).get("show/version/").await.unwrap_err();
    assert!(
        matches!(&e, RciError::Http { status: 403, detail: Some(d), .. } if d == "0x9999"),
        "{e:?}"
    );
}

#[tokio::test]
async fn rci_body_not_json_is_error() {
    let (addr, _) = serve(|_| resp("200 OK", "", "oops")).await;
    let e = spawn(cfg(addr)).get("show/version/").await.unwrap_err();
    assert!(matches!(e, RciError::Body { .. }), "{e:?}");
}

#[tokio::test]
async fn rci_reconnects_after_connection_drop() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let a = accepts.clone();
    // Слушатель живёт весь тест; каждое соединение — один ответ и закрытие.
    // Тест держит свойство «сервер закрыл соединение после ответа — следующий GET
    // проходит по новому соединению, без ошибки». Саму проверку `is_closed()` перед
    // отправкой он не держит и держать не может: без неё закрытое соединение даёт отказ
    // `ready()`/неотправленный запрос и тот же переход на новое соединение — снаружи
    // неотличимо. Гонка: FIN или RST придёт после записи второго GET — тогда это «обрыв после
    // отправки GET», одна повторная отправка на новом соединении; сервер второй запрос
    // на первом соединении не читает, поэтому accept всё равно ровно 2.
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            a.fetch_add(1, SeqCst);
            if read_req(&mut s).await.is_some() {
                s.write_all(resp("200 OK", "", "{}").as_bytes()).await.unwrap();
            }
            // shutdown, а не drop: EOF сразу (implementer-common).
            let _ = s.shutdown().await;
        }
    });
    let rci = spawn(cfg(addr));
    rci.get("show/version/").await.unwrap();
    rci.get("show/version/").await.unwrap();
    assert_eq!(accepts.load(SeqCst), 2);
}

/// Слушатель фейка и пустой счётчик запросов.
async fn counting_listener() -> (TcpListener, SocketAddr, Arc<AtomicUsize>) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    (l, addr, Arc::new(AtomicUsize::new(0)))
}

/// Сервер дочитывает каждый запрос и рвёт соединение без ответа; `answer_from` —
/// с какого по счёту запроса (с 1) отвечать. Возвращает счётчик запросов.
async fn drop_server(answer_from: usize) -> (SocketAddr, Arc<AtomicUsize>) {
    let (l, addr, seen) = counting_listener().await;
    let n = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            while read_req(&mut s).await.is_some() {
                if n.fetch_add(1, SeqCst) + 1 < answer_from {
                    break;
                }
                s.write_all(resp("200 OK", "", r#"{"ok":1}"#).as_bytes()).await.unwrap();
            }
            // shutdown, а не drop: EOF сразу (implementer-common).
            let _ = s.shutdown().await;
        }
    });
    (addr, seen)
}

#[tokio::test]
async fn rci_post_not_resent_after_dispatch() {
    let (addr, seen) = drop_server(usize::MAX).await;
    let e = spawn(cfg(addr)).post(&json!({"interface": {}})).await.unwrap_err();
    assert!(matches!(e, RciError::Lost { .. }), "{e:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(seen.load(SeqCst), 1);
}

#[tokio::test]
async fn rci_get_resent_once_after_dispatch_drop() {
    let (addr, seen) = drop_server(2).await;
    let v = spawn(cfg(addr)).get("show/version/").await.unwrap();
    assert_eq!(v, json!({"ok": 1}));
    assert_eq!(seen.load(SeqCst), 2);

    let (addr, seen) = drop_server(usize::MAX).await;
    let e = spawn(cfg(addr)).get("show/version/").await.unwrap_err();
    assert!(matches!(e, RciError::Lost { .. }), "{e:?}");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_eq!(seen.load(SeqCst), 2);
}

#[tokio::test(start_paused = true)]
async fn rci_timeout_drops_connection() {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    let accepts = Arc::new(AtomicUsize::new(0));
    let late = Arc::new(tokio::sync::Notify::new());
    let (a, lt) = (accepts.clone(), late.clone());
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let n = a.fetch_add(1, SeqCst) + 1;
            let lt = lt.clone();
            tokio::spawn(async move {
                if n == 1 {
                    // Первое соединение молчит, а после срока дописывает опоздавший ответ
                    // и дальше на всё отвечает им же.
                    read_req(&mut s).await;
                    lt.notified().await;
                    let _ = s.write_all(resp("200 OK", "", r#"{"late":true}"#).as_bytes()).await;
                    while read_req(&mut s).await.is_some() {
                        let _ = s.write_all(resp("200 OK", "", r#"{"late":true}"#).as_bytes()).await;
                    }
                } else {
                    while read_req(&mut s).await.is_some() {
                        s.write_all(resp("200 OK", "", r#"{"n":2}"#).as_bytes()).await.unwrap();
                    }
                }
            });
        }
    });
    let c = cfg(addr);
    let timeout = c.timeout;
    let rci = spawn(c);
    let t0 = Instant::now();
    let e = rci.get("show/version/").await.unwrap_err();
    assert!(matches!(e, RciError::Timeout { stage: Stage::Reply, .. }), "{e:?}");
    assert!(t0.elapsed() >= timeout && t0.elapsed() < timeout + Duration::from_secs(1), "{:?}", t0.elapsed());
    late.notify_one();
    tokio::task::yield_now().await;
    let v = rci.get("show/version/").await.unwrap();
    assert_eq!(v, json!({"n": 2}));
    assert_eq!(accepts.load(SeqCst), 2);
}

/// Сервер читает запросы и не отвечает, соединения держит. Счётчик принятых запросов.
async fn mute_server() -> (SocketAddr, Arc<AtomicUsize>) {
    let (l, addr, seen) = counting_listener().await;
    let n = Arc::clone(&seen);
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let n = n.clone();
            tokio::spawn(async move {
                while read_req(&mut s).await.is_some() {
                    n.fetch_add(1, SeqCst);
                }
            });
        }
    });
    (addr, seen)
}

/// Первый запрос ушёл на немой сервер и висит: очередь занята им.
async fn occupy(rci: &Rci, seen: &AtomicUsize) -> tokio::task::JoinHandle<Result<serde_json::Value, RciError>> {
    let rci = rci.clone();
    let first = tokio::spawn(async move { rci.get("show/running-config/").await });
    while seen.load(SeqCst) == 0 {
        tokio::task::yield_now().await;
    }
    first
}

#[tokio::test(start_paused = true)]
async fn rci_queue_wait_bounded_and_unsent() {
    let (addr, seen) = mute_server().await;
    let c = RciConfig { timeout: Duration::from_secs(30), queue_timeout: Duration::from_secs(5), ..cfg(addr) };
    let (timeout, queue_timeout) = (c.timeout, c.queue_timeout);
    let rci = spawn(c);
    let first = occupy(&rci, &seen).await;
    let t0 = Instant::now();
    let e = rci.get("show/version/").await.unwrap_err();
    assert!(matches!(e, RciError::Timeout { stage: Stage::Queue, .. }), "{e:?}");
    assert!(t0.elapsed() >= queue_timeout && t0.elapsed() < timeout, "{:?}", t0.elapsed());
    let e = first.await.unwrap().unwrap_err();
    assert!(matches!(e, RciError::Timeout { stage: Stage::Reply, .. }), "{e:?}");
    tokio::time::sleep(timeout).await;
    assert_eq!(seen.load(SeqCst), 1);
}

// Вызывающий брошен, пока запрос ждал в очереди (снятая задача туннеля при остановке):
// владелец его не шлёт. Мутация: без проверки `start` → второй запрос уходит, красный.
#[tokio::test(start_paused = true)]
async fn rci_dropped_queued_request_not_sent() {
    let (addr, seen) = mute_server().await;
    let c = RciConfig { timeout: Duration::from_secs(30), queue_timeout: Duration::from_secs(45), ..cfg(addr) };
    let rci = spawn(c);
    let first = occupy(&rci, &seen).await;
    let queued = tokio::spawn({
        let rci = rci.clone();
        async move { rci.get("show/version/").await }
    });
    tokio::time::sleep(Duration::from_secs(1)).await;
    queued.abort();
    assert!(first.await.unwrap().is_err());
    tokio::time::sleep(Duration::from_secs(120)).await;
    assert_eq!(seen.load(SeqCst), 1);
}

/// Фейк SCGI-сокета в tempdir: на каждое соединение читает netstring + тело, копит
/// (заголовки как есть, тело) и отвечает `reply`.
/// Сокет лежит во временном каталоге: держать `TmpDir` до конца теста.
async fn scgi_fake(reply: &'static str) -> (TmpDir, PathBuf, Arc<Mutex<Vec<(String, Vec<u8>)>>>) {
    let d = TmpDir::new("scgi");
    let path = d.join("scgi.sock");
    let l = tokio::net::UnixListener::bind(&path).unwrap();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let s2 = seen.clone();
    tokio::spawn(async move {
        loop {
            let (mut s, _) = l.accept().await.unwrap();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 4096];
            // Читаем, пока не набрались netstring и CONTENT_LENGTH тела.
            let (hdrs, body) = loop {
                let n = s.read(&mut chunk).await.unwrap();
                buf.extend_from_slice(&chunk[..n]);
                let Some(c) = buf.iter().position(|&b| b == b':') else { continue };
                let hl: usize = std::str::from_utf8(&buf[..c]).unwrap().parse().unwrap();
                if buf.len() < c + 1 + hl + 1 {
                    continue;
                }
                let hdrs = String::from_utf8(buf[c + 1..c + 1 + hl].to_vec()).unwrap();
                let cl: usize = hdrs.strip_prefix("CONTENT_LENGTH\0").unwrap().split('\0').next().unwrap().parse().unwrap();
                let body = buf[c + 2 + hl..].to_vec();
                if body.len() >= cl {
                    break (hdrs, body);
                }
            };
            s2.lock().unwrap().push((hdrs, body));
            s.write_all(reply.as_bytes()).await.unwrap();
        }
    });
    (d, path, seen)
}

const SCGI_OK: &str = "Status: 200 OK\r\nContent-Type: application/json\r\n\r\n{\"via\":\"scgi\"}";

#[tokio::test]
async fn rci_scgi_switch_on_0x1867_replays_body() {
    let (addr, heads) = serve(|_| resp("403 Forbidden", "x-detail: 0x1867, invalid query string\r\n", "")).await;
    let (_d, path, seen) = scgi_fake(SCGI_OK).await;
    let rci = spawn(RciConfig { scgi_socket: path.clone(), ..cfg(addr) });
    let body = json!({"interface": {"Wireguard0": {"up": true}}});
    assert_eq!(rci.post(&body).await.unwrap(), json!({"via": "scgi"}));
    // Следующий запрос идёт сразу в SCGI: HTTP-фейк его не видит.
    assert_eq!(rci.get("show/version/").await.unwrap(), json!({"via": "scgi"}));
    assert_eq!(heads.lock().unwrap().len(), 1);
    let seen = seen.lock().unwrap();
    assert_eq!(seen.len(), 2);
    assert_eq!(seen[0].1, serde_json::to_vec(&body).unwrap());
    assert!(seen[0].0.contains("REQUEST_METHOD\0POST\0REQUEST_URI\0/rci/\0"), "{:?}", seen[0].0);
    assert!(seen[1].0.contains("REQUEST_METHOD\0GET\0REQUEST_URI\0/rci/show/version/\0"), "{:?}", seen[1].0);
    assert!(seen[1].1.is_empty());
}

#[tokio::test]
async fn rci_scgi_other_403_stays_on_http() {
    let (addr, heads) = serve(|_| resp("403 Forbidden", "x-detail: 0x9999\r\n", "")).await;
    let (_d, path, seen) = scgi_fake(SCGI_OK).await;
    let rci = spawn(RciConfig { scgi_socket: path.clone(), ..cfg(addr) });
    for _ in 0..2 {
        let e = rci.get("show/version/").await.unwrap_err();
        assert!(matches!(&e, RciError::Http { status: 403, .. }), "{e:?}");
    }
    assert_eq!(heads.lock().unwrap().len(), 2);
    assert!(seen.lock().unwrap().is_empty());
}

#[tokio::test]
async fn rci_scgi_http_error_carries_detail() {
    let (addr, _) = serve(|_| resp("403 Forbidden", "x-detail: 0x1867\r\n", "")).await;
    let (_d, path, _) = scgi_fake("Status: 500 Oops\r\nX-Detail: 0x7777\r\n\r\n").await;
    let e = spawn(RciConfig { scgi_socket: path.clone(), ..cfg(addr) }).get("a/").await.unwrap_err();
    assert!(matches!(&e, RciError::Http { status: 500, detail: Some(d), .. } if d == "0x7777"), "{e:?}");
}

// Ре-ревью: `X-Detail` с ключом — ключ вырезан на обоих путях. Мутация: без
// `redact_keys` на HTTP / на SCGI → красный.
#[tokio::test]
async fn rci_http_detail_key_redacted() {
    const K: &str = "BBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBBA=";
    let (addr, _) = serve(|_| resp("403 Forbidden", &format!("x-detail: 0x1234, bad key {K}\r\n"), "")).await;
    let e = spawn(cfg(addr)).get("show/version/").await.unwrap_err();
    assert!(matches!(&e, RciError::Http { detail: Some(d), .. } if d == "0x1234, bad key <ключ>"), "{e:?}");
    let (addr, _) = serve(|_| resp("403 Forbidden", "x-detail: 0x1867\r\n", "")).await;
    let (_d, path, _) = scgi_fake(format!("Status: 500 Oops\r\nX-Detail: bad key {K}\r\n\r\n").leak()).await;
    let e = spawn(RciConfig { scgi_socket: path.clone(), ..cfg(addr) }).get("a/").await.unwrap_err();
    assert!(matches!(&e, RciError::Http { detail: Some(d), .. } if d == "bad key <ключ>"), "{e:?}");
}

#[tokio::test]
async fn rci_scgi_missing_socket_is_error() {
    let (addr, _) = serve(|_| resp("403 Forbidden", "x-detail: 0x1867\r\n", "")).await;
    let d = TmpDir::new("scgi");
    let path = d.join("absent.sock");
    let e = spawn(RciConfig { scgi_socket: path, ..cfg(addr) }).get("a/").await.unwrap_err();
    assert!(matches!(&e, RciError::Connect { addr, .. } if addr.ends_with("absent.sock")), "{e:?}");
}

#[tokio::test]
async fn rci_connect_refused_is_connect_error() {
    // Порт держит сокет без listen: connect получает RST, а ядро не отдаст порт
    // фейку параллельного теста. Освобождённый порт (bind → drop) отдать могло — запрос
    // тогда уходил в чужой фейк.
    let sock = tokio::net::TcpSocket::new_v4().unwrap();
    sock.bind("127.0.0.1:0".parse().unwrap()).unwrap();
    let addr = sock.local_addr().unwrap();
    let e = spawn(cfg(addr)).get("show/version/").await.unwrap_err();
    assert!(matches!(e, RciError::Connect { .. }), "{e:?}");
    assert!(e.to_string().contains(&addr.to_string()), "{e}");
}
