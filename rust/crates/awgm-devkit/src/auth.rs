//! Фейк роутерного `/auth` (x-ndw2, md5), В1: формы — как у `internal/auth/keenetic.go` Go 2.x.
//! `GET /auth` без вошедшей сессии — 401 с вызовом и новой сессией в cookie `sid`;
//! `POST /auth` `{"login","password"}` с cookie — вход, если
//! `password == sha256_hex(challenge + md5_hex("login:realm:password"))`. x-ndw4 фейк не говорит.

use md5::Md5;
use serde_json::Value;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

use crate::{read_req, resp};

pub const REALM: &str = "devkit";

/// Сессия: вызов, выданный ей, и вошла ли она.
struct Session {
    challenge: String,
    authed: bool,
}

struct St {
    /// `md5_hex("login:realm:password")` — пароль в памяти фейка не нужен.
    md5: String,
    login: String,
    challenge: fn() -> String,
    sessions: HashMap<String, Session>,
    next: u64,
}

pub struct FakeAuth {
    addr: SocketAddr,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl FakeAuth {
    /// `challenge` — вызов каждой новой сессии.
    pub async fn start(login: &str, password: &str, challenge: fn() -> String) -> FakeAuth {
        let md5 = hex(&Md5::digest(format!("{login}:{REALM}:{password}")));
        let st = Arc::new(Mutex::new(St { md5, login: login.to_owned(), challenge, sessions: HashMap::new(), next: 0 }));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (s, _) = l.accept().await.unwrap();
                tokio::spawn(serve_conn(s, st.clone()));
            }
        });
        FakeAuth { addr }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }
}

/// Значение cookie `sid` из головы запроса (`read_req` отдаёт её в нижнем регистре).
fn sid_of(head: &str) -> Option<String> {
    let v = head.lines().find_map(|l| l.strip_prefix("cookie:"))?;
    v.split(';').find_map(|c| c.trim().strip_prefix("sid=")).map(str::to_owned)
}

fn answer(st: &Mutex<St>, method: &str, head: &str, body: &[u8]) -> String {
    let mut g = st.lock().unwrap();
    let sid = sid_of(head).filter(|s| g.sessions.contains_key(s));
    match method {
        "GET" if sid.as_ref().is_some_and(|s| g.sessions[s].authed) => resp("200 OK", "", ""),
        "GET" => {
            g.next += 1;
            let (sid, challenge) = (g.next.to_string(), (g.challenge)());
            let headers = format!(
                "WWW-Authenticate: x-ndw2-interactive realm=\"{REALM}\"\r\nX-NDM-Realm: {REALM}\r\nX-NDM-Challenge: {challenge}\r\nSet-Cookie: sid={sid}; Path=/; HttpOnly\r\n"
            );
            g.sessions.insert(sid, Session { challenge, authed: false });
            resp("401 Unauthorized", &headers, "")
        }
        "POST" => {
            let v: Value = serde_json::from_slice(body).unwrap_or(Value::Null);
            let ok = sid.as_ref().is_some_and(|s| {
                let want = hex(&Sha256::digest(format!("{}{}", g.sessions[s].challenge, g.md5)));
                v["login"] == g.login.as_str() && v["password"] == want.as_str()
            });
            match sid {
                Some(s) if ok => {
                    g.sessions.get_mut(&s).unwrap().authed = true;
                    resp("200 OK", "", "")
                }
                _ => resp("401 Unauthorized", "", ""),
            }
        }
        _ => resp("405 Method Not Allowed", "", ""),
    }
}

async fn serve_conn(mut s: TcpStream, st: Arc<Mutex<St>>) {
    while let Some((head, body)) = read_req(&mut s).await {
        let mut line = head.lines().next().unwrap().split_whitespace();
        let (method, path) = (line.next().unwrap().to_uppercase(), line.next().unwrap_or_default());
        let text = if path == "/auth" { answer(&st, &method, &head, &body) } else { resp("404 Not Found", "", "") };
        if s.write_all(text.as_bytes()).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncReadExt;

    const VECTOR_CHALLENGE: &str = "0123456789abcdef0123456789abcdef";
    /// `sha256(challenge + md5("admin:devkit:keenetic-dev"))`, посчитан `md5sum`/`sha256sum`
    /// (md5 — `f68e67099dc3c7915481f9b25408045e`).
    const VECTOR_PASSWORD: &str = "203f46f8652628cba51e7397478296e2d047e751253dd1230fbc9f01a2c46a8d";

    /// Голова (первая строка и заголовки как есть) и тело; одно соединение на запрос.
    async fn call(addr: SocketAddr, method: &str, cookie: Option<&str>, body: &str) -> (String, String) {
        let mut s = TcpStream::connect(addr).await.unwrap();
        let cookie = cookie.map_or(String::new(), |c| format!("Cookie: {c}\r\n"));
        let req = format!("{method} /auth HTTP/1.1\r\nhost: x\r\n{cookie}content-length: {}\r\n\r\n{body}", body.len());
        s.write_all(req.as_bytes()).await.unwrap();
        s.shutdown().await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        let (h, b) = out.split_once("\r\n\r\n").unwrap();
        (h.to_owned(), b.to_owned())
    }

    fn header<'a>(head: &'a str, name: &str) -> Option<&'a str> {
        head.lines().find_map(|l| l.split_once(": ").filter(|(k, _)| k.eq_ignore_ascii_case(name)).map(|(_, v)| v))
    }

    /// `sid=<n>` из `Set-Cookie`.
    fn cookie(head: &str) -> String {
        header(head, "set-cookie").unwrap().split(';').next().unwrap().to_owned()
    }

    fn login(password: &str) -> String {
        serde_json::json!({"login": "admin", "password": password}).to_string()
    }

    fn vector() -> String {
        VECTOR_CHALLENGE.to_owned()
    }

    // Мутация: `md5 + challenge` вместо `challenge + md5` → POST 401, красный.
    #[tokio::test]
    async fn fake_auth_ndw2_vector() {
        let a = FakeAuth::start("admin", "keenetic-dev", vector).await;
        let (h, _) = call(a.addr(), "GET", None, "").await;
        assert!(h.starts_with("HTTP/1.1 401 "), "{h}");
        assert_eq!(header(&h, "www-authenticate"), Some("x-ndw2-interactive realm=\"devkit\""));
        assert_eq!(header(&h, "x-ndm-realm"), Some("devkit"));
        assert_eq!(header(&h, "x-ndm-challenge"), Some(VECTOR_CHALLENGE));
        let c = cookie(&h);
        let (h, _) = call(a.addr(), "POST", Some(&c), &login(VECTOR_PASSWORD)).await;
        assert!(h.starts_with("HTTP/1.1 200 "), "{h}");
        let (h, _) = call(a.addr(), "GET", Some(&c), "").await;
        assert!(h.starts_with("HTTP/1.1 200 "), "{h}");
    }

    /// Первая сессия — вызов вектора, следующие — другой.
    fn vector_then_other() -> String {
        static N: AtomicUsize = AtomicUsize::new(0);
        if N.fetch_add(1, Ordering::Relaxed) == 0 { VECTOR_CHALLENGE.to_owned() } else { "f".repeat(32) }
    }

    // Мутация: принимать любой пароль (или без проверки cookie) → 200, красный.
    #[tokio::test]
    async fn fake_auth_negative_controls() {
        let a = FakeAuth::start("admin", "keenetic-dev", vector_then_other).await;
        let (h, _) = call(a.addr(), "GET", None, "").await;
        let first = cookie(&h);
        assert_eq!(header(&h, "x-ndm-challenge"), Some(VECTOR_CHALLENGE));
        let (h, _) = call(a.addr(), "POST", Some(&first), &login(&"0".repeat(64))).await;
        assert!(h.starts_with("HTTP/1.1 401 "), "нули: {h}");
        let (h, _) = call(a.addr(), "POST", None, &login(VECTOR_PASSWORD)).await;
        assert!(h.starts_with("HTTP/1.1 401 "), "без cookie: {h}");
        let (h, _) = call(a.addr(), "GET", None, "").await;
        let second = cookie(&h);
        assert_ne!(header(&h, "x-ndm-challenge"), Some(VECTOR_CHALLENGE));
        let (h, _) = call(a.addr(), "POST", Some(&second), &login(VECTOR_PASSWORD)).await;
        assert!(h.starts_with("HTTP/1.1 401 "), "cookie другого вызова: {h}");
        // Контроль: тот же пароль со своей cookie входит.
        let (h, _) = call(a.addr(), "POST", Some(&first), &login(VECTOR_PASSWORD)).await;
        assert!(h.starts_with("HTTP/1.1 200 "), "{h}");
        let (h, _) = call(a.addr(), "GET", Some(&second), "").await;
        assert!(h.starts_with("HTTP/1.1 401 "), "вторая сессия не вошла: {h}");
    }
}
