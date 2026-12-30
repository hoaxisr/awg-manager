use std::cell::{Cell, RefCell};
use std::pin::Pin;
use std::task::{Context, Poll};

use awgm_proto::fetch::exit as common;
use hyper::body::Frame;
use rcgen::KeyPair;
use rustls::pki_types::CertificateDer;

use super::targz::tests::{CLIENT, INSTANCE, gz, package};
use super::*;
use crate::testkit::{Act, Pki, Validity, ok, pki_named, redirect, self_signed, serve_once, serve_seq, server};

const HOST: &str = "panel.example";
const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const PORT: u16 = 51821;

/// Имя ведёт на `ips`, а соединение с любым адресом — на сервер теста.
struct FakeNet {
    ips: Vec<IpAddr>,
    own: Vec<IpAddr>,
    server: u16,
    resolved: Cell<u32>,
    dialed: RefCell<Vec<SocketAddr>>,
}

impl FakeNet {
    fn new(server: u16, ips: &[&str]) -> Self {
        FakeNet { ips: ips.iter().map(|s| s.parse().unwrap()).collect(), own: vec![], server, resolved: Cell::new(0), dialed: RefCell::default() }
    }

    fn outside(server: u16) -> Self {
        Self::new(server, &["93.184.216.34"])
    }

    fn dialed(&self) -> Vec<String> {
        self.dialed.borrow().iter().map(SocketAddr::to_string).collect()
    }
}

impl Net for FakeNet {
    async fn resolve(&self, host: &str, port: u16) -> io::Result<Vec<SocketAddr>> {
        assert_eq!(host, HOST);
        self.resolved.set(self.resolved.get() + 1);
        Ok(self.ips.iter().map(|ip| SocketAddr::new(*ip, port)).collect())
    }

    fn own(&self) -> io::Result<Vec<IpAddr>> {
        Ok(self.own.clone())
    }

    async fn connect(&self, addrs: &[SocketAddr], _: Instant) -> Result<TcpStream, NetError> {
        self.dialed.borrow_mut().extend(addrs);
        TcpStream::connect(("127.0.0.1", self.server)).await.map_err(|e| NetError::Io(e.kind()))
    }
}

fn job(pin: Option<&str>) -> PhobosRequest {
    PhobosRequest { host: HOST.into(), port: PORT, token: TOKEN.into(), pin: pin.map(str::to_owned) }
}

/// Код и stdout. Причина отказа — без токена и пути, с именем узла, если отказал он.
async fn ask(net: &FakeNet, roots: &rustls::RootCertStore, pin: Option<&str>) -> (u8, String) {
    let mut out = Vec::new();
    let r = run(&job(pin), roots.clone(), net, &mut out, std::future::pending()).await;
    let code = r.map_or_else(
        |e| {
            let why = e.to_string();
            assert!(!why.contains(TOKEN) && !why.contains("install") && !why.contains('\n'), "{why}");
            assert!(e.code() == common::ARCHIVE || why.contains(HOST), "{why}");
            e.code()
        },
        |()| common::OK,
    );
    (code, String::from_utf8(out).unwrap())
}

fn sha(cert: &CertificateDer) -> String {
    let mut s = fetch::Sum::default();
    s.add(cert);
    s.got().sha256
}

fn texts() -> String {
    format!("{}\n", serde_json::json!({"name": "phobos-a", "client": CLIENT, "instance": INSTANCE}))
}

// B25, B30. Мутации: другой путь; разрешить имя второй раз для соединения → красный.
#[tokio::test]
async fn phobos_b25_one_request_to_the_checked_address() {
    let p = pki_named(HOST, Validity::Ok);
    let (port, rx) = serve_once(p.server, ok(package())).await;
    let net = FakeNet::new(port, &["93.184.216.34", "2606:4700::1111"]);
    let (code, out) = ask(&net, &p.roots, None).await;
    assert_eq!(code, common::OK);
    let got: serde_json::Value = serde_json::from_str(&out).unwrap();
    assert_eq!(format!("{got}\n"), texts());
    assert_eq!(out.lines().count(), 1);
    let req = rx.await.unwrap().to_ascii_lowercase();
    assert!(req.starts_with(&format!("get /api/install/{TOKEN}/package.tar.gz http/1.1\r\n")), "{req}");
    assert!(req.contains(&format!("host: {HOST}:{PORT}\r\n")) && req.contains("user-agent: awgm-fetch\r\n"), "{req}");
    assert_eq!((net.resolved.get(), net.dialed()), (1, vec![format!("93.184.216.34:{PORT}"), format!("[2606:4700::1111]:{PORT}")]));
}

/// Сертификаты, которых корневые не подтверждают, и причина каждого.
fn unverified() -> [(&'static str, Pki); 5] {
    [
        // Так панель выпускает свой сертификат.
        ("unknown_issuer", self_signed(HOST, true)),
        ("unknown_issuer", self_signed(HOST, false)),
        ("name_mismatch", pki_named("other.example", Validity::Ok)),
        ("expired", pki_named(HOST, Validity::Expired)),
        ("not_yet_valid", pki_named(HOST, Validity::NotYet)),
    ]
}

// B26. Мутации: принять до проверки; убрать ветку `CaUsedAsEndEntity`; отпечаток не сертификата → красный.
#[tokio::test]
async fn phobos_b26_unverified_cert_gives_reason_and_fingerprint() {
    for (reason, p) in unverified() {
        let want = format!("{{\"reason\":\"{reason}\",\"sha256\":\"{}\"}}\n", sha(&p.cert));
        let (port, rx) = serve_once(p.server, ok(package())).await;
        assert_eq!(ask(&FakeNet::outside(port), &p.roots, None).await, (common::TLS, want));
        assert!(rx.await.is_err(), "{reason}: запрос ушёл непроверенному узлу");
    }
}

// B27. Мутации: отпечаток не сравнивать; годный по корневым принимать и с чужим `pin` → красный.
#[tokio::test]
async fn phobos_b27_pin_accepts_only_that_cert() {
    for (reason, p) in unverified() {
        let (port, _rx) = serve_once(p.server, ok(package())).await;
        let (code, out) = ask(&FakeNet::outside(port), &p.roots, Some(&sha(&p.cert))).await;
        assert_eq!((code, out.is_empty()), (common::OK, false), "{reason}");
    }
    let other = "ab".repeat(32);
    for (reason, p) in [("unknown_issuer", self_signed(HOST, true)), ("other", pki_named(HOST, Validity::Ok))] {
        let want = format!("{{\"reason\":\"{reason}\",\"sha256\":\"{}\"}}\n", sha(&p.cert));
        let (port, rx) = serve_once(p.server, ok(package())).await;
        assert_eq!(ask(&FakeNet::outside(port), &p.roots, Some(&other)).await, (common::TLS, want));
        assert!(rx.await.is_err(), "{reason}");
    }
}

// B27. Мутации: не проверять подпись TLS 1.3; не проверять подпись TLS 1.2 → красный.
#[tokio::test]
async fn phobos_b27_pinned_cert_without_its_key_is_refused() {
    let p = self_signed(HOST, true);
    for version in [&rustls::version::TLS13, &rustls::version::TLS12] {
        let thief = server(&p.cert, &KeyPair::generate().unwrap(), &[version]);
        let (port, rx) = serve_once(thief, ok(package())).await;
        assert_eq!(ask(&FakeNet::outside(port), &p.roots, Some(&sha(&p.cert))).await, (common::TLS, String::new()), "{version:?}");
        assert!(rx.await.is_err(), "{version:?}");
    }
}

// B29, B30. Мутации: проверять только первый адрес; не спрашивать своих адресов → красный.
#[tokio::test]
async fn phobos_b30_any_internal_address_refuses_all() {
    let own = |net: FakeNet| FakeNet { own: vec!["93.184.216.34".parse().unwrap()], ..net };
    for net in [
        FakeNet::new(1, &["93.184.216.34", "192.168.1.1"]),
        FakeNet::new(1, &["93.184.216.34", "fd00::1"]),
        FakeNet::new(1, &["10.0.0.1", "93.184.216.34"]),
        own(FakeNet::outside(1)),
    ] {
        let got = ask(&net, &rustls::RootCertStore::empty(), None).await;
        assert_eq!((got, net.dialed()), ((exit::INTERNAL, String::new()), vec![]), "{:?}", net.ips);
    }
}

// B31, B36. Мутации: 3xx принять за ответ; 404 без своего кода → красный.
#[tokio::test]
async fn phobos_b31_b36_statuses() {
    let p = pki_named(HOST, Validity::Ok);
    let status = |line: &str| Act::Respond(format!("HTTP/1.1 {line}\r\nContent-Length: 0\r\n\r\n"), vec![]);
    for (act, want) in [(redirect("https://192.168.1.1/"), common::DOWNLOAD), (status("404 Not Found"), exit::GONE), (status("500 Oops"), common::DOWNLOAD)] {
        let (port, mut rxs) = serve_seq(p.server.clone(), vec![act, ok(package())]).await;
        let net = FakeNet::outside(port);
        assert_eq!(ask(&net, &p.roots, None).await, (want, String::new()));
        assert_eq!(net.dialed().len(), 1);
        assert!(rxs.remove(1).try_recv().is_err(), "второго запроса нет");
    }
}

// B32: узел назвал размер и тела не шлёт. Мутация: не смотреть на `Content-Length` → код 10 по тишине, красный.
#[tokio::test]
async fn phobos_b32_declared_size_refused_before_body() {
    let p = pki_named(HOST, Validity::Ok);
    let act = Act::Stall(format!("HTTP/1.1 200 OK\r\nContent-Length: {}\r\n\r\n", PACKED_MAX + 1), vec![]);
    let (port, _rx) = serve_once(p.server, act).await;
    assert_eq!(ask(&FakeNet::outside(port), &p.roots, None).await, (common::ARCHIVE, String::new()));
}

/// Тело без заявленного размера.
struct Chunks(Vec<Bytes>);

impl Body for Chunks {
    type Data = Bytes;
    type Error = std::convert::Infallible;
    fn poll_frame(mut self: Pin<&mut Self>, _: &mut Context<'_>) -> Poll<Option<Result<Frame<Bytes>, Self::Error>>> {
        Poll::Ready(self.0.pop().map(|b| Ok(Frame::data(b))))
    }
}

// B32. Мутация: сверять кусок, а не накопленное → красный.
#[tokio::test]
async fn phobos_b32_undeclared_size_is_counted() {
    let body = |extra: &'static [u8]| {
        let mut all = vec![Bytes::from(vec![0; 1 << 20]); 8];
        all.push(Bytes::from_static(extra));
        Chunks(all)
    };
    assert_eq!(collect(body(b""), HOST).await.unwrap().len() as u64, PACKED_MAX);
    assert_eq!(collect(body(b"x"), HOST).await.unwrap_err().code(), common::ARCHIVE);
}

// B25, B39: ответ не архив; SIGTERM до сети. Мутация: не слушать `stop` → зависание, красный.
#[tokio::test]
async fn phobos_garbage_and_stop() {
    let p = pki_named(HOST, Validity::Ok);
    let (port, _rx) = serve_once(p.server, ok(gz(b"nope"))).await;
    assert_eq!(ask(&FakeNet::outside(port), &p.roots, None).await, (common::ARCHIVE, String::new()));
    let net = FakeNet::outside(1);
    let r = run(&job(None), p.roots, &net, &mut Vec::new(), std::future::ready(())).await;
    assert_eq!((r.unwrap_err().code(), net.resolved.get()), (common::DOWNLOAD, 0));
}

// B24. Мутации: снять проверку порта, токена, отпечатка, IPv6 → красный.
#[test]
fn phobos_b24_request_is_narrow() {
    let good = serde_json::json!({"host": HOST, "port": PORT, "token": TOKEN, "pin": "ab".repeat(32)});
    assert!(parse(good.to_string().as_bytes()).is_ok());
    assert!(parse(serde_json::json!({"host": "93.184.216.34", "port": 1, "token": TOKEN}).to_string().as_bytes()).is_ok());
    for (key, bad) in [
        ("host", "".into()),
        ("host", "::1".into()),
        ("host", "[::1]".into()),
        ("host", "h:1".into()),
        ("host", "u@h".into()),
        ("host", "h/x".into()),
        ("host", "h\r\nx".into()),
        ("port", 0.into()),
        ("port", 65536.into()),
        ("token", TOKEN[1..].into()),
        ("token", format!("{TOKEN}0").into()),
        ("token", TOKEN.to_uppercase().into()),
        ("token", format!("{}/", &TOKEN[1..]).into()),
        ("pin", "ab".into()),
        ("pin", "AB".repeat(32).into()),
        ("path", "/".into()),
        ("method", "GET".into()),
        ("headers", serde_json::json!({})),
        ("interface", "wg0".into()),
        ("out", "/tmp/x".into()),
    ] {
        let mut req = good.clone();
        req[key] = bad;
        let e = parse(req.to_string().as_bytes()).unwrap_err();
        assert_eq!(e.code(), common::USAGE, "{req}");
        assert!(!e.to_string().contains(TOKEN), "{e}");
    }
}
