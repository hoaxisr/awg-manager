//! Фейк роутерного `/auth`: x-ndw4 (KeeneticOS 5.2) и x-ndw2 (прежние прошивки). Формы — как у
//! `internal/auth/{ndw4,keenetic}.go` Go 2.x и как снято с роутера на 5.2.
//! `GET /auth` без вошедшей сессии — 401 с вызовом и новой сессией в cookie `sid`, дальше — `POST /auth`
//! с этой cookie:
//! - x-ndw2: `{"login","password"}`, `password == sha256_hex(challenge + md5_hex("login:realm:password"))`;
//! - x-ndw4: три POST, `X-NDM-Data` — base64 от JSON. `{"login","nonce"}` → 401 и `{"salt","nonce","iter",
//!   "memcost"}` (логина нет — 401 без данных); `{…,"proof"}` → 401 и `{"signature"}`, верно доказательство
//!   или нет; `{…,"signature-proof"}` → 200.
//!
//! Роутер на 5.2 объявляет обе схемы, но по x-ndw2 не впускает и с верным паролем — так же и `Scheme::Ndw4`.

use argon2::Argon2;
use base64ct::{Base64, Encoding};
use hmac::{KeyInit, Mac, SimpleHmac};
use md5::Md5;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sha3::Sha3_512;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

use crate::{read_req, resp};

pub const REALM: &str = "devkit";

/// Чем роутер впускает.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Ndw2,
    /// `memcost_kib` — не меньше 8 (предел Argon2id).
    Ndw4 { iter: u32, memcost_kib: u32 },
}

/// Случайное фейка; у тестов — постоянное.
pub struct AuthSeed {
    /// Вызов x-ndw2 каждой новой сессии.
    pub challenge: fn() -> String,
    pub salt: [u8; 16],
    /// Своя часть nonce на каждый обмен x-ndw4.
    pub nonce: fn() -> [u8; 16],
}

/// Поведение фейка; действует со следующего запроса.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FakeMode {
    Normal,
    /// `GET /auth` → 200: роутер без пароля.
    Open200,
    /// Запрос принят, ответа нет, пока соединение не закроет клиент.
    Stall,
    /// В `X-NDM-Data` — base64 не от JSON.
    Garbage,
    /// На `proof` — 401 без `X-NDM-Data`.
    NoDataPhase2,
}

/// Доказательства одного обмена x-ndw4, base64.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ndw4Vector {
    pub proof: String,
    pub signature: String,
    pub signature_proof: String,
}

fn hmac_sha3(key: &[u8], msg: &str) -> [u8; 64] {
    let mut m = SimpleHmac::<Sha3_512>::new_from_slice(key).unwrap();
    m.update(msg.as_bytes());
    m.finalize().into_bytes().into()
}

/// Эталон x-ndw4; им же считает сам фейк. `snonce` входит как есть: у роутера он не base64.
pub fn ndw4_reference(login: &str, password: &str, cnonce_b64: &str, salt_b64: &str, snonce: &str, iter: u32, mem: u32) -> Ndw4Vector {
    let params = argon2::Params::new(mem, iter, 1, Some(64)).unwrap();
    let mut key = [0u8; 64];
    Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, params)
        .hash_password_into(password.as_bytes(), &Base64::decode_vec(salt_b64).unwrap(), &mut key)
        .unwrap();
    let client = hmac_sha3(&key, "NDW4 Interactive Client Key");
    let server = hmac_sha3(&key, "NDW4 Interactive Server Key");
    let stored = Sha3_512::digest(client);
    let msg = format!(
        "login1={login},nonce1={cnonce_b64};iter2={iter},memcost2={mem},nonce2={snonce},salt2={salt_b64};login3={login},nonce3={snonce}"
    );
    let proof = |msg: &str| {
        let mask = hmac_sha3(&stored, msg);
        Base64::encode_string(&std::array::from_fn::<u8, 64, _>(|i| client[i] ^ mask[i]))
    };
    let signature = Base64::encode_string(&hmac_sha3(&server, &msg));
    Ndw4Vector { proof: proof(&msg), signature_proof: proof(&format!("{msg};signature4={signature}")), signature }
}

/// Сессия: вызов, выданный ей, обмен x-ndw4 и вошла ли она.
struct Session {
    challenge: String,
    ndw4: Option<Exchange>,
    authed: bool,
}

/// Обмен x-ndw4 после первой фазы.
struct Exchange {
    nonce: String,
    want: Ndw4Vector,
    /// Вторая фаза пройдена верным доказательством.
    proven: bool,
}

struct St {
    login: String,
    password: String,
    scheme: Scheme,
    seed: AuthSeed,
    mode: FakeMode,
    sessions: HashMap<String, Session>,
    next: u64,
    requests: u32,
    rejections: u32,
}

pub struct FakeAuth {
    addr: SocketAddr,
    st: Arc<Mutex<St>>,
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

impl FakeAuth {
    pub async fn start(login: &str, password: &str, scheme: Scheme, seed: AuthSeed) -> FakeAuth {
        let st = Arc::new(Mutex::new(St {
            login: login.to_owned(),
            password: password.to_owned(),
            scheme,
            seed,
            mode: FakeMode::Normal,
            sessions: HashMap::new(),
            next: 0,
            requests: 0,
            rejections: 0,
        }));
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = l.local_addr().unwrap();
        let conns = st.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = l.accept().await.unwrap();
                tokio::spawn(serve_conn(s, conns.clone()));
            }
        });
        FakeAuth { addr, st }
    }

    pub fn addr(&self) -> SocketAddr {
        self.addr
    }

    /// Сколько неверных доказательств отвергнуто: `password`, `proof`, `signature-proof`. Неизвестный логин
    /// на первой фазе x-ndw4 сюда не входит — доказательства ещё нет.
    pub fn rejections(&self) -> u32 {
        self.st.lock().unwrap().rejections
    }

    /// Сколько запросов к `/auth` принято, вместе с оставшимися без ответа.
    pub fn requests(&self) -> u32 {
        self.st.lock().unwrap().requests
    }

    pub fn set_mode(&self, m: FakeMode) {
        self.st.lock().unwrap().mode = m;
    }
}

/// Значение cookie `sid` из головы запроса (`read_req` отдаёт её в нижнем регистре).
fn sid_of(head: &str) -> Option<String> {
    let v = head.lines().find_map(|l| l.strip_prefix("cookie:"))?;
    v.split(';').find_map(|c| c.trim().strip_prefix("sid=")).map(str::to_owned)
}

fn unauthorized(headers: &str) -> String {
    resp("401 Unauthorized", headers, "")
}

impl St {
    /// Значение `X-NDM-Data`.
    fn data(&self, v: &Value) -> String {
        let text = if self.mode == FakeMode::Garbage { "not json".to_owned() } else { v.to_string() };
        Base64::encode_string(text.as_bytes())
    }

    fn reject(&mut self) -> String {
        self.rejections += 1;
        unauthorized("")
    }

    fn get(&mut self) -> String {
        self.next += 1;
        let (sid, challenge) = (self.next.to_string(), (self.seed.challenge)());
        let offers = match self.scheme {
            Scheme::Ndw2 => format!("WWW-Authenticate: x-ndw2-interactive realm=\"{REALM}\"\r\n"),
            Scheme::Ndw4 { .. } => {
                let data = self.data(&json!({}));
                format!(
                    "WWW-Authenticate: x-ndw2-interactive realm=\"{REALM}\" challenge=\"{challenge}\" session_id=\"{sid}\" session_cookie=\"sid\"\r\n\
                     WWW-Authenticate: x-ndw4-interactive endpoint=\"/auth\" data=\"{data}\"\r\n\
                     X-NDM-Data: {data}\r\nX-NDM-Product: KN-1810\r\n"
                )
            }
        };
        let headers =
            format!("{offers}X-NDM-Realm: {REALM}\r\nX-NDM-Challenge: {challenge}\r\nSet-Cookie: sid={sid}; Path=/; HttpOnly\r\n");
        self.sessions.insert(sid, Session { challenge, ndw4: None, authed: false });
        unauthorized(&headers)
    }

    fn post_ndw2(&mut self, sid: Option<&str>, v: &Value) -> String {
        let md5 = hex(&Md5::digest(format!("{}:{REALM}:{}", self.login, self.password)));
        match sid.and_then(|s| self.sessions.get_mut(s)) {
            Some(s) if v["login"] == self.login.as_str() && v["password"] == hex(&Sha256::digest(format!("{}{md5}", s.challenge))) => {
                s.authed = true;
                resp("200 OK", "", "")
            }
            _ => self.reject(),
        }
    }

    fn post_ndw4(&mut self, sid: Option<&str>, v: &Value, iter: u32, mem: u32) -> String {
        let Some(s) = sid.and_then(|s| self.sessions.get_mut(s)) else { return resp("400 Bad Request", "", "") };
        let known = v["login"] == self.login.as_str();
        // Обмен, к которому относится запрос; без первой фазы доказывать нечего.
        let mut exchange = s.ndw4.as_mut().filter(|x| known && v["nonce"] == x.nonce);
        if v.get("proof").is_some() {
            let ok = exchange.as_ref().is_some_and(|x| v["proof"] == x.want.proof);
            if let Some(x) = &mut exchange {
                x.proven = ok;
            }
            let signature = exchange.map(|x| x.want.signature.clone());
            self.rejections += u32::from(!ok);
            return match signature {
                Some(signature) if self.mode != FakeMode::NoDataPhase2 => {
                    unauthorized(&format!("X-NDM-Data: {}\r\n", self.data(&json!({"signature": signature}))))
                }
                _ => unauthorized(""),
            };
        }
        if v.get("signature-proof").is_some() {
            if !exchange.is_some_and(|x| x.proven && v["signature-proof"] == x.want.signature_proof) {
                return self.reject();
            }
            s.authed = true;
            return resp("200 OK", "", "");
        }
        // Ответ на x-ndw2: роутер на 5.2 отвергает и верный пароль.
        let Some(cnonce) = v["nonce"].as_str() else { return self.reject() };
        if !known {
            return unauthorized("");
        }
        let own = hex(&(self.seed.nonce)());
        let nonce = format!("{cnonce}@{}%{}", &own[..16], &own[16..]);
        let salt = Base64::encode_string(&self.seed.salt);
        let want = ndw4_reference(&self.login, &self.password, cnonce, &salt, &nonce, iter, mem);
        s.ndw4 = Some(Exchange { nonce: nonce.clone(), want, proven: false });
        unauthorized(&format!("X-NDM-Data: {}\r\n", self.data(&json!({"salt": salt, "nonce": nonce, "iter": iter, "memcost": mem}))))
    }

    /// `None` — ответа не будет.
    fn answer(&mut self, method: &str, head: &str, body: &[u8]) -> Option<String> {
        self.requests += 1;
        if self.mode == FakeMode::Stall {
            return None;
        }
        let sid = sid_of(head).filter(|s| self.sessions.contains_key(s));
        Some(match method {
            "GET" if self.mode == FakeMode::Open200 || sid.as_ref().is_some_and(|s| self.sessions[s].authed) => resp("200 OK", "", ""),
            "GET" => self.get(),
            "POST" => {
                let v = serde_json::from_slice(body).unwrap_or(Value::Null);
                match self.scheme {
                    Scheme::Ndw2 => self.post_ndw2(sid.as_deref(), &v),
                    Scheme::Ndw4 { iter, memcost_kib } => self.post_ndw4(sid.as_deref(), &v, iter, memcost_kib),
                }
            }
            _ => resp("405 Method Not Allowed", "", ""),
        })
    }
}

async fn serve_conn(mut s: TcpStream, st: Arc<Mutex<St>>) {
    while let Some((head, body)) = read_req(&mut s).await {
        let mut line = head.lines().next().unwrap().split_whitespace();
        let (method, path) = (line.next().unwrap().to_uppercase(), line.next().unwrap_or_default());
        let text = if path == "/auth" { st.lock().unwrap().answer(&method, &head, &body) } else { Some(resp("404 Not Found", "", "")) };
        let Some(text) = text else { continue };
        if s.write_all(text.as_bytes()).await.is_err() {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use hyper::Response;
    use hyper::body::Incoming;
    use hyper_util::rt::TokioIo;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use tokio::io::AsyncReadExt;

    const LOGIN: &str = "admin";
    const PASSWORD: &str = "correct horse";
    /// Векторы посчитаны вне крейта: x-ndw2 — `md5sum`/`sha256sum`, x-ndw4 — формулой
    /// `internal/auth/ndw4.go` (Go).
    const CHALLENGE: &str = "CHALLENGE0123";
    const NDW2_PASSWORD: &str = "d6a64785a094bffcb761a1583cc6b66ac1656a8efae58131457bca0070353d21";
    const CNONCE: &str = "MDEyMzQ1Njc4OWFiY2RlZg==";
    const SALT: &str = "ZmVkY2JhOTg3NjU0MzIxMA==";
    const NDW4: Scheme = Scheme::Ndw4 { iter: 2, memcost_kib: 64 };
    /// Обмен с фейком: nonce сервера — той формы, что у роутера.
    const SNONCE: &str = "MDEyMzQ1Njc4OWFiY2RlZg==@7365727665722d6e%6f6e63652d303031";
    const PROOF: &str = "3xkiCUqzQbU9mnC5i4ALyrDEaXfO6f5Nxd54+r6dqnuwkVoonJRNAQNUINQ8H/AcThJFCelSanr+E7QAN6jYiA==";
    const SIGNATURE: &str = "cmQA6eGav/Ilc4coKRP6sBQBIs5XWwdjwr1ojtKEYVT/PlqCpC0tukr6bs3fe2zZi8+XG8zETIwtvXmT+40ypg==";
    const SIGNATURE_PROOF: &str = "zOf5DZUYNc0OZuZ9DsA4el8k2yDCdo1IdeyvR6llxILHwhqezyvNYupr+Ixmam4kUQTtsFxRZ5zUWD0Z5G1BjQ==";

    fn seed() -> AuthSeed {
        AuthSeed { challenge: || CHALLENGE.to_owned(), salt: *b"fedcba9876543210", nonce: || *b"server-nonce-001" }
    }

    async fn call(a: &FakeAuth, method: &str, cookie: Option<&str>, body: Value) -> Response<Incoming> {
        let s = TcpStream::connect(a.addr()).await.unwrap();
        let (mut tx, conn) = hyper::client::conn::http1::handshake(TokioIo::new(s)).await.unwrap();
        tokio::spawn(conn);
        let mut req = hyper::Request::builder().method(method).uri("/auth").header("host", "x");
        if let Some(c) = cookie {
            req = req.header("cookie", c);
        }
        let body = if body.is_null() { String::new() } else { body.to_string() };
        tx.send_request(req.body(body).unwrap()).await.unwrap()
    }

    fn header<'a>(r: &'a Response<Incoming>, name: &str) -> Option<&'a str> {
        r.headers().get(name).map(|v| v.to_str().unwrap())
    }

    /// `GET /auth` → 401 и `sid=<n>` из `Set-Cookie`.
    async fn session(a: &FakeAuth) -> String {
        let r = call(a, "GET", None, Value::Null).await;
        assert_eq!(r.status(), 401);
        header(&r, "set-cookie").unwrap().split(';').next().unwrap().to_owned()
    }

    fn ndw2(password: &str) -> Value {
        json!({"login": LOGIN, "password": password})
    }

    fn phase1(login: &str) -> Value {
        json!({"login": login, "nonce": CNONCE})
    }

    fn phase2(proof: &str) -> Value {
        json!({"login": LOGIN, "nonce": SNONCE, "proof": proof})
    }

    fn phase3(proof: &str) -> Value {
        json!({"login": LOGIN, "nonce": SNONCE, "signature-proof": proof})
    }

    fn data_bytes(r: &Response<Incoming>) -> Vec<u8> {
        Base64::decode_vec(header(r, "x-ndm-data").unwrap()).unwrap()
    }

    fn data(r: &Response<Incoming>) -> Value {
        serde_json::from_slice(&data_bytes(r)).unwrap()
    }

    // Мутация: метка `NDW4 Interactive Server Key` вместо клиентской → красный.
    #[test]
    fn fake_ndw4_matches_reference_vector() {
        let v = ndw4_reference(LOGIN, PASSWORD, CNONCE, SALT, "c2VydmVyLW5vbmNlLTAwMQ==", 2, 64);
        assert_eq!(v.proof, "zZCNIq9Q1fIRwBSUukSCEVr+E8FbJPwlciyDWZ81qttRdPMKnMQG2vEpmtqY8OeqzWOAJGT6bEQ6hPlIo8B2PQ==");
        assert_eq!(v.signature, "atLKVFW8IqY9rY9F+1cMGCwMytXmROzCSrIbHWopUKYtFeMWqoEcXdUjGEAYvkFvo+s0DfKAbq6qJdtkqYkULw==");
        assert_eq!(v.signature_proof, "2XfLp8N8BdHYT/e/UoBrrd1BYiU4SRljZvxfeNuLWdEKkRg+PGiMimIZAEK+ZSfeznoiR3Q7cEyc99MdwTrg2Q==");
    }

    // Мутация: nonce сервера без nonce клиента → красный.
    #[tokio::test]
    async fn fake_ndw4_full_exchange_by_hand() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let c = session(&a).await;
        let r = call(&a, "POST", Some(&c), phase1(LOGIN)).await;
        assert_eq!(r.status(), 401);
        assert_eq!(data(&r), json!({"salt": SALT, "nonce": SNONCE, "iter": 2, "memcost": 64}));
        let r = call(&a, "POST", Some(&c), phase2(PROOF)).await;
        assert_eq!(r.status(), 401);
        assert_eq!(data(&r), json!({"signature": SIGNATURE}));
        let r = call(&a, "POST", Some(&c), phase3(SIGNATURE_PROOF)).await;
        assert_eq!(r.status(), 200);
        assert_eq!((a.rejections(), a.requests()), (0, 4));
        assert_eq!(call(&a, "GET", Some(&c), Value::Null).await.status(), 200, "сессия вошла");
    }

    // Мутации: 401 без данных; отказ не посчитан → красный.
    #[tokio::test]
    async fn fake_ndw4_wrong_proof_returns_foreign_signature() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let c = session(&a).await;
        call(&a, "POST", Some(&c), phase1(LOGIN)).await;
        let wrong = ndw4_reference(LOGIN, "wrong", CNONCE, SALT, SNONCE, 2, 64);
        let r = call(&a, "POST", Some(&c), phase2(&wrong.proof)).await;
        assert_eq!(r.status(), 401);
        assert_ne!(data(&r)["signature"], wrong.signature.as_str());
        assert_eq!(data(&r)["signature"], SIGNATURE);
        assert_eq!(a.rejections(), 1);
    }

    // Мутации: третья фаза без сверки доказательства; без оглядки на вторую → 200, красный.
    #[tokio::test]
    async fn fake_ndw4_signature_proof_needs_both_proofs() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let c = session(&a).await;
        call(&a, "POST", Some(&c), phase1(LOGIN)).await;
        assert_eq!(call(&a, "POST", Some(&c), phase3(SIGNATURE_PROOF)).await.status(), 401, "без второй фазы");
        call(&a, "POST", Some(&c), phase2(PROOF)).await;
        assert_eq!(call(&a, "POST", Some(&c), phase3(PROOF)).await.status(), 401, "чужое доказательство");
        assert_eq!(a.rejections(), 2);
        assert_eq!(call(&a, "GET", Some(&c), Value::Null).await.status(), 401, "сессия не вошла");
    }

    // Мутации: логин не сверять → данные отданы; без cookie — как с нею → красный.
    #[tokio::test]
    async fn fake_ndw4_unknown_login_has_no_data() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let c = session(&a).await;
        let r = call(&a, "POST", Some(&c), phase1("nosuch")).await;
        assert_eq!((r.status().as_u16(), header(&r, "x-ndm-data")), (401, None));
        assert_eq!(a.rejections(), 0, "доказательства не было");
        assert_eq!(call(&a, "POST", None, phase1(LOGIN)).await.status(), 400, "без cookie сеанса");
    }

    // Форма — с роутера на 5.2: обе схемы, а x-ndw2 с верным паролем не впускает.
    // Мутации: одна схема; x-ndw2 впускает → красный.
    #[tokio::test]
    async fn fake_ndw4_declares_both_schemes() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let r = call(&a, "GET", None, Value::Null).await;
        assert_eq!(r.status(), 401);
        let offers: Vec<_> = r.headers().get_all("www-authenticate").iter().map(|v| v.to_str().unwrap()).collect();
        assert_eq!(
            offers,
            [
                r#"x-ndw2-interactive realm="devkit" challenge="CHALLENGE0123" session_id="1" session_cookie="sid""#,
                r#"x-ndw4-interactive endpoint="/auth" data="e30=""#,
            ]
        );
        assert_eq!(header(&r, "x-ndm-realm"), Some(REALM));
        assert_eq!(header(&r, "x-ndm-challenge"), Some(CHALLENGE));
        assert_eq!(header(&r, "x-ndm-data"), Some("e30="));
        assert!(header(&r, "x-ndm-product").is_some());
        let r = call(&a, "POST", Some("sid=1"), ndw2(NDW2_PASSWORD)).await;
        assert_eq!(r.status(), 401);
        assert_eq!(a.rejections(), 1);
    }

    // Мутация: `md5 + challenge` вместо `challenge + md5` → POST 401, красный.
    #[tokio::test]
    async fn fake_ndw2_still_works() {
        let a = FakeAuth::start(LOGIN, PASSWORD, Scheme::Ndw2, seed()).await;
        let r = call(&a, "GET", None, Value::Null).await;
        assert_eq!(r.status(), 401);
        let offers: Vec<_> = r.headers().get_all("www-authenticate").iter().collect();
        assert_eq!(offers, ["x-ndw2-interactive realm=\"devkit\""]);
        assert_eq!(header(&r, "x-ndm-realm"), Some("devkit"));
        assert_eq!(header(&r, "x-ndm-challenge"), Some(CHALLENGE));
        assert_eq!(header(&r, "x-ndm-data"), None);
        assert_eq!(call(&a, "POST", Some("sid=1"), ndw2(NDW2_PASSWORD)).await.status(), 200);
        assert_eq!(call(&a, "GET", Some("sid=1"), Value::Null).await.status(), 200);
        assert_eq!(a.rejections(), 0);
    }

    /// Первая сессия — вызов вектора, следующие — другой.
    fn vector_then_other() -> String {
        static N: AtomicUsize = AtomicUsize::new(0);
        if N.fetch_add(1, Ordering::Relaxed) == 0 { CHALLENGE.to_owned() } else { "f".repeat(32) }
    }

    // Мутация: принимать любой пароль (или без проверки cookie) → 200, красный.
    #[tokio::test]
    async fn fake_ndw2_negative_controls() {
        let a = FakeAuth::start(LOGIN, PASSWORD, Scheme::Ndw2, AuthSeed { challenge: vector_then_other, ..seed() }).await;
        let first = session(&a).await;
        assert_eq!(call(&a, "POST", Some(&first), ndw2(&"0".repeat(64))).await.status(), 401, "нули");
        assert_eq!(call(&a, "POST", None, ndw2(NDW2_PASSWORD)).await.status(), 401, "без cookie");
        let second = session(&a).await;
        assert_eq!(call(&a, "POST", Some(&second), ndw2(NDW2_PASSWORD)).await.status(), 401, "cookie другого вызова");
        assert_eq!(a.rejections(), 3);
        // Контроль: тот же пароль со своей cookie входит.
        assert_eq!(call(&a, "POST", Some(&first), ndw2(NDW2_PASSWORD)).await.status(), 200);
        assert_eq!(call(&a, "GET", Some(&second), Value::Null).await.status(), 401, "вторая сессия не вошла");
    }

    // Мутации: каждый режим как `Normal` → красный.
    #[tokio::test]
    async fn fake_modes() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        a.set_mode(FakeMode::Open200);
        assert_eq!(call(&a, "GET", None, Value::Null).await.status(), 200);

        a.set_mode(FakeMode::Garbage);
        let c = session(&a).await;
        let r = call(&a, "POST", Some(&c), phase1(LOGIN)).await;
        assert_eq!(r.status(), 401);
        assert!(serde_json::from_slice::<Value>(&data_bytes(&r)).is_err());

        a.set_mode(FakeMode::NoDataPhase2);
        let r = call(&a, "POST", Some(&c), phase1(LOGIN)).await;
        assert_eq!(data(&r)["nonce"], SNONCE);
        let r = call(&a, "POST", Some(&c), phase2(PROOF)).await;
        assert_eq!((r.status().as_u16(), header(&r, "x-ndm-data")), (401, None));
        assert_eq!(a.rejections(), 0, "доказательство верно");
    }

    // Соединение закрывает клиент: конец чтения без единого байта — ответа не было.
    // Мутация: `Stall` как `Normal` → красный.
    #[tokio::test]
    async fn fake_stall_never_answers() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        a.set_mode(FakeMode::Stall);
        let mut s = TcpStream::connect(a.addr()).await.unwrap();
        s.write_all(b"GET /auth HTTP/1.1\r\nhost: x\r\n\r\n").await.unwrap();
        s.shutdown().await.unwrap();
        let mut out = String::new();
        s.read_to_string(&mut out).await.unwrap();
        assert_eq!((out.as_str(), a.requests()), ("", 1));
    }
}
