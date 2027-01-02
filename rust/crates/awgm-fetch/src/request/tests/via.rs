use std::net::{Ipv4Addr, Ipv6Addr};
use std::sync::{Arc, Mutex};

use awgm_proto::fetch::exit;
use tokio::io::{AsyncReadExt, AsyncWriteExt, copy_bidirectional};
use tokio::net::{TcpListener, TcpStream};

use super::super::open::NAME_UNKNOWN;
use super::*;
use crate::testkit::{Validity, ok, pki, pki_named, redirect, serve_seq};

const NAME: &str = "awgm.invalid";

/// Узел `CONNECT`, как его назвал клиент, и порт.
type Asked = Arc<Mutex<Vec<(String, u16)>>>;

enum Entry {
    /// Всё принять и соединить с 127.0.0.1 на названном порту.
    Pass,
    /// Ответить на приветствие этими байтами.
    Greet([u8; 2]),
    /// Ответить на `CONNECT` этим кодом.
    Reply(u8),
    /// Закрыть после `CONNECT`.
    Hang,
}

/// Поддельный вход SOCKS5 на одно соединение.
async fn socks(entry: Entry) -> (u16, Asked) {
    let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = l.local_addr().unwrap().port();
    let asked = Asked::default();
    let seen = asked.clone();
    tokio::spawn(async move {
        let (mut c, _) = l.accept().await.unwrap();
        let mut greeting = [0; 3];
        c.read_exact(&mut greeting).await.unwrap();
        assert_eq!(greeting, [5, 1, 0]);
        if let Entry::Greet(answer) = entry {
            c.write_all(&answer).await.unwrap();
            return;
        }
        c.write_all(&[5, 0]).await.unwrap();
        let mut head = [0; 4];
        c.read_exact(&mut head).await.unwrap();
        let host = match head[3] {
            1 => Ipv4Addr::from(c.read_u32().await.unwrap()).to_string(),
            4 => Ipv6Addr::from(c.read_u128().await.unwrap()).to_string(),
            3 => {
                let mut name = vec![0; usize::from(c.read_u8().await.unwrap())];
                c.read_exact(&mut name).await.unwrap();
                String::from_utf8(name).unwrap()
            }
            t => panic!("тип адреса {t}"),
        };
        let to = c.read_u16().await.unwrap();
        seen.lock().unwrap().push((host, to));
        match entry {
            Entry::Hang => {}
            Entry::Reply(code) => c.write_all(&[5, code, 0, 1, 0, 0, 0, 0, 0, 0]).await.unwrap(),
            _ => {
                let mut up = TcpStream::connect((Ipv4Addr::LOCALHOST, to)).await.unwrap();
                // Адрес привязки именем: клиент обязан вычитать его целиком.
                c.write_all(b"\x05\x00\x00\x03\x02hi\x00\x00").await.unwrap();
                let _ = copy_bidirectional(&mut c, &mut up).await;
            }
        }
    });
    (port, asked)
}

fn line(port: u16, extra: &str) -> String {
    format!(r#"{{"method":"GET","url":"https://{NAME}:{port}/x"{extra}}}"#)
}

// Мутации: разрешать домен при заданном `address`; `Host` или SNI по адресу; закрепить `address` за
// другим узлом → красный.
#[tokio::test]
async fn address_replaces_resolution_only_for_url_host() {
    let p = pki_named(NAME, Validity::Ok);
    let (port, mut seen) = serve_seq(p.server, vec![ok("pinned"), redirect("https://other.invalid/y")]).await;
    let cfg = RunConfig::new(p.roots);
    let pinned = line(port, r#","address":"127.0.0.1","redirects":1"#);
    let (head, body) = answer(&pinned, &cfg).await;
    assert_eq!((head.status, body.as_slice()), (200, &b"pinned"[..]));
    let request = seen.remove(0).await.unwrap();
    assert!(request.contains(&format!("host: {NAME}:{port}\r\n")), "{request}");
    let err = refusal(&pinned, &cfg).await;
    assert!(matches!(&err, RequestError::Network(m) if m == NAME_UNKNOWN), "{err:?}");
}

// Мутации: разрешать домен до входа; слать входу адрес вместо домена и наоборот; не вычитывать адрес
// привязки → красный.
#[tokio::test]
async fn socks_gets_name_unless_address_given() {
    for (extra, want) in [("", NAME), (r#","address":"127.0.0.2""#, "127.0.0.2"), (r#","address":"::1""#, "::1")] {
        let p = pki_named(NAME, Validity::Ok);
        let (port, _seen) = serve_seq(p.server, vec![ok("proxied")]).await;
        let (entry, asked) = socks(Entry::Pass).await;
        let (_, body) = answer(&line(port, &format!(r#","socksPort":{entry}{extra}"#)), &RunConfig::new(p.roots)).await;
        assert_eq!(body, b"proxied");
        assert_eq!(*asked.lock().unwrap(), [(want.to_owned(), port)]);
    }
}

// Мутации: любой отказ — один код; ответ 5 на `CONNECT` — отказ входа; сертификат через вход — сеть → красный.
#[tokio::test]
async fn socks_refusal_is_told_apart_from_silent_site_and_bad_cert() {
    let cfg = RunConfig::new(pki(Validity::Ok).roots);
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap().local_addr().unwrap().port();
    assert_eq!(refusal(&line(443, &format!(r#","socksPort":{closed}"#)), &cfg).await.code(), exit::SOCKS);
    for (entry, code) in [
        (Entry::Greet([5, 0xff]), exit::SOCKS),
        (Entry::Greet(*b"HT"), exit::SOCKS),
        (Entry::Reply(2), exit::SOCKS),
        (Entry::Reply(7), exit::SOCKS),
        (Entry::Reply(1), exit::DOWNLOAD),
        (Entry::Reply(5), exit::DOWNLOAD),
        (Entry::Hang, exit::DOWNLOAD),
    ] {
        let (port, _) = socks(entry).await;
        let err = refusal(&line(443, &format!(r#","socksPort":{port}"#)), &cfg).await;
        assert_eq!(err.code(), code, "{err:?}");
    }
    let p = pki_named("wrong.invalid", Validity::Ok);
    let (port, _seen) = serve_seq(p.server, vec![ok("never")]).await;
    let (entry, _) = socks(Entry::Pass).await;
    let err = refusal(&line(port, &format!(r#","socksPort":{entry}"#)), &RunConfig::new(p.roots)).await;
    assert_eq!(err.code(), exit::TLS, "{err:?}");
}

// Мутации: снять любую из проверок `Via::parse` → красный.
#[test]
fn via_fields_are_checked() {
    for bad in [
        r#","address":"example.org""#,
        r#","address":"127.0.0.1:443""#,
        r#","address":"0.0.0.0""#,
        r#","address":"224.0.0.1""#,
        r#","address":"10.0.0.1","interface":"wg0","dns":["10.2.0.1"]"#,
        r#","socksPort":0"#,
        r#","socksPort":1080,"interface":"wg0""#,
        r#","socksPort":70000"#,
    ] {
        let err = parse_request_line(line(443, bad).as_bytes()).unwrap_err();
        assert_eq!(err.code(), exit::USAGE, "{bad}: {err:?}");
    }
    parse_request_line(line(443, r#","address":"10.0.0.1","interface":"wg0""#).as_bytes()).unwrap();
}
