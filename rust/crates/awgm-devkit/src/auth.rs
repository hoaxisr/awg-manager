//! Фейк роутерного `/auth`: x-ndw4 (KeeneticOS 5.2) и x-ndw2 (прежние прошивки). Формы — как у
//! `internal/auth/{ndw4,keenetic}.go` Go 2.x и как снято с роутера на 5.2.
//! `GET /auth` без вошедшей сессии — 401 с вызовом и новой сессией в cookie, дальше — `POST /auth`
//! с этой cookie:
//! - x-ndw2: `{"login","password"}`, `password == sha256_hex(challenge + md5_hex("login:realm:password"))`;
//! - x-ndw4: три POST, `X-NDM-Data` — base64 от JSON. `{"login","nonce"}` → 401 и `{"salt","nonce","iter",
//!   "memcost"}` (логина нет — 401 без данных); `{…,"proof"}` → 401 и `{"signature"}`, верно доказательство
//!   или нет; `{…,"signature-proof"}` → 200.
//!
//! Допущения фейка — у роутера не сняты, выбрано строже: nonce клиента не из 16 байт base64 → 400; nonce сервера
//! годен на один обмен — неверный `proof` или любая третья фаза его гасят, дальше 401 без данных.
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
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use tokio::io::AsyncWriteExt;
use tokio::net::{TcpListener, TcpStream};

use crate::{header, read_req_raw, resp};

/// Выпущенный ключ API: sha256 — в `core.json` каталога `data` (прочее в нём цело), сам ключ — в файле рядом,
/// путь которого и возвращается. Звать до старта ядра.
pub fn seed_key(data: &Path) -> PathBuf {
    const KEY: &str = "awgk_devkit";
    std::fs::create_dir_all(data).unwrap();
    let core = data.join("core.json");
    let mut v = std::fs::read(&core).map_or_else(|_| json!({"schema": 1}), |b| serde_json::from_slice(&b).unwrap());
    let hash: String = Sha256::digest(KEY).iter().map(|b| format!("{b:02x}")).collect();
    v["settings"]["auth"]["apiKeyHash"] = hash.into();
    std::fs::write(&core, v.to_string()).unwrap();
    let file = data.join("api.key");
    std::fs::write(&file, format!("{KEY}\n")).unwrap();
    // Права шире `awgm-core api` не примет.
    std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600)).unwrap();
    file
}

pub const REALM: &str = "Keenetic Ultra";

/// Чем роутер впускает.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Scheme {
    Ndw2,
    /// Отдаётся клиенту как есть, и негодное для Argon2id: тогда `proof` отвергается.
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

fn argon2_params(iter: u32, mem: u32) -> argon2::Result<argon2::Params> {
    argon2::Params::new(mem, iter, 1, Some(64))
}

/// Эталон x-ndw4; им же считает сам фейк. `snonce` входит как есть: у роутера он не base64.
pub fn ndw4_reference(login: &str, password: &str, cnonce_b64: &str, salt_b64: &str, snonce: &str, iter: u32, mem: u32) -> Ndw4Vector {
    let mut key = [0u8; 64];
    Argon2::new(argon2::Algorithm::Argon2id, argon2::Version::V0x13, argon2_params(iter, mem).unwrap())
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

pub fn random_bytes<const N: usize>() -> [u8; N] {
    let mut b = [0u8; N];
    std::io::Read::read_exact(&mut std::fs::File::open("/dev/urandom").expect("/dev/urandom"), &mut b).expect("/dev/urandom");
    b
}

/// Случайные буквы, оба регистра всегда: клиент, меняющий регистр cookie, с фейком не сойдётся.
fn random_letters<const N: usize>() -> String {
    let b = random_bytes::<N>();
    b.iter().enumerate().map(|(i, x)| char::from(if i % 2 == 0 { b'A' } else { b'a' } + x % 26)).collect()
}

/// Сессия: вызов, выданный ей, обмен x-ndw4 и вошла ли она.
struct Session {
    challenge: String,
    ndw4: Option<Exchange>,
    authed: bool,
}

/// Обмен x-ndw4: чего фейк ждёт дальше.
enum Exchange {
    /// Первая фаза отдана — `proof`. Ожидаемое считается, когда он придёт: клиент, отказавшийся от
    /// параметров, счёта не стоит, а негодные параметры отдаются как есть.
    Offered { cnonce: String, nonce: String },
    /// `proof` верен — `signature-proof`.
    Proven { nonce: String, signature_proof: String },
}

struct St {
    login: String,
    password: String,
    scheme: Scheme,
    seed: AuthSeed,
    realm: &'static str,
    /// Имя cookie сеанса; значение — ключ `sessions`.
    cookie: String,
    mode: FakeMode,
    sessions: HashMap<String, Session>,
    requests: u32,
    rejections: u32,
    user_agent: Option<String>,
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
        Self::start_in(REALM, login, password, scheme, seed).await
    }

    async fn start_in(realm: &'static str, login: &str, password: &str, scheme: Scheme, seed: AuthSeed) -> FakeAuth {
        let st = Arc::new(Mutex::new(St {
            login: login.to_owned(),
            password: password.to_owned(),
            scheme,
            seed,
            realm,
            cookie: random_letters::<18>(),
            mode: FakeMode::Normal,
            sessions: HashMap::new(),
            requests: 0,
            rejections: 0,
            user_agent: None,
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

    /// Сколько запросов с `password` или `proof` отвергнуто. Остальные отказы пароля не проверяют и сюда не
    /// входят: неизвестный логин на первой фазе, `signature-proof`, запрос x-ndw4 без cookie (400).
    pub fn rejections(&self) -> u32 {
        self.st.lock().unwrap().rejections
    }

    /// Сколько запросов к `/auth` принято, вместе с оставшимися без ответа.
    pub fn requests(&self) -> u32 {
        self.st.lock().unwrap().requests
    }

    /// `User-Agent` последнего запроса к `/auth`; `None` — его не было.
    pub fn last_user_agent(&self) -> Option<String> {
        self.st.lock().unwrap().user_agent.clone()
    }

    pub fn set_mode(&self, m: FakeMode) {
        self.st.lock().unwrap().mode = m;
    }
}

/// Значение cookie `name` из головы запроса.
fn cookie_of<'a>(head: &'a str, name: &str) -> Option<&'a str> {
    header(head, "cookie")?.split(';').find_map(|c| c.trim().split_once('=').filter(|(k, _)| *k == name)).map(|(_, v)| v)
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

    /// Отказ на запрос `v`; в счёт — если в нём было доказательство пароля.
    fn reject(&mut self, v: &Value) -> String {
        self.rejections += u32::from(v.get("password").or(v.get("proof")).is_some());
        unauthorized("")
    }

    /// Предложения схем сессии.
    fn offers(&self, sid: &str, challenge: &str) -> String {
        let (realm, cookie) = (self.realm, &self.cookie);
        match self.scheme {
            Scheme::Ndw2 => format!("WWW-Authenticate: x-ndw2-interactive realm=\"{realm}\"\r\n"),
            Scheme::Ndw4 { .. } => format!(
                "WWW-Authenticate: x-ndw2-interactive realm=\"{realm}\" challenge=\"{challenge}\" session_id=\"{sid}\" session_cookie=\"{cookie}\"\r\n\
                 WWW-Authenticate: x-ndw4-interactive endpoint=\"/auth\" data=\"e30=\"\r\n"
            ),
        }
    }

    fn get(&mut self) -> String {
        let (sid, challenge) = (random_letters::<16>(), (self.seed.challenge)());
        let ndw4 = match self.scheme {
            Scheme::Ndw2 => String::new(),
            Scheme::Ndw4 { .. } => format!("X-NDM-Data: {}\r\nX-NDM-Product: Ultra\r\n", self.data(&json!({}))),
        };
        let headers = format!(
            "{}{ndw4}X-NDM-Realm: {}\r\nX-NDM-Challenge: {challenge}\r\nSet-Cookie: {}={sid}; Path=/; HttpOnly\r\n",
            self.offers(&sid, &challenge),
            self.realm,
            self.cookie
        );
        self.sessions.insert(sid, Session { challenge, ndw4: None, authed: false });
        unauthorized(&headers)
    }

    fn post_ndw2(&mut self, sid: Option<&str>, v: &Value) -> String {
        let md5 = hex(&Md5::digest(format!("{}:{}:{}", self.login, self.realm, self.password)));
        match sid.and_then(|s| self.sessions.get_mut(s)) {
            Some(s) if v["login"] == self.login.as_str() && v["password"] == hex(&Sha256::digest(format!("{}{md5}", s.challenge))) => {
                s.authed = true;
                resp("200 OK", "", "")
            }
            _ => self.reject(v),
        }
    }

    fn post_ndw4(&mut self, sid: Option<&str>, v: &Value, iter: u32, mem: u32) -> String {
        let bad = || resp("400 Bad Request", "", "");
        let Some((sid, s)) = sid.and_then(|sid| Some((sid, self.sessions.get_mut(sid)?))) else { return bad() };
        // x-ndw2: роутер на 5.2 отвергает и верный пароль.
        if v.get("password").is_some() {
            return self.reject(v);
        }
        let known = v["login"] == self.login.as_str();
        let salt = Base64::encode_string(&self.seed.salt);
        if v.get("proof").is_some() {
            let signature = match s.ndw4.take() {
                Some(Exchange::Offered { cnonce, nonce }) if known && v["nonce"] == nonce && argon2_params(iter, mem).is_ok() => {
                    let w = ndw4_reference(&self.login, &self.password, &cnonce, &salt, &nonce, iter, mem);
                    if v["proof"] == w.proof {
                        s.ndw4 = Some(Exchange::Proven { nonce, signature_proof: w.signature_proof });
                    } else {
                        self.rejections += 1;
                    }
                    w.signature
                }
                _ => return self.reject(v),
            };
            return match self.mode {
                FakeMode::NoDataPhase2 => unauthorized(""),
                _ => unauthorized(&format!("X-NDM-Data: {}\r\n", self.data(&json!({"signature": signature})))),
            };
        }
        if v.get("signature-proof").is_some() {
            return match s.ndw4.take() {
                Some(Exchange::Proven { nonce, signature_proof }) if known && v["nonce"] == nonce && v["signature-proof"] == signature_proof => {
                    s.authed = true;
                    resp("200 OK", "", "")
                }
                _ => unauthorized(""),
            };
        }
        let Some(cnonce) = v["nonce"].as_str().filter(|n| Base64::decode_vec(n).is_ok_and(|b| b.len() == 16)) else { return bad() };
        let own = hex(&(self.seed.nonce)());
        let nonce = format!("{cnonce}@{}%{}", &own[..16], &own[16..]);
        s.ndw4 = known.then(|| Exchange::Offered { cnonce: cnonce.to_owned(), nonce: nonce.clone() });
        let challenge = s.challenge.clone();
        let mut headers = self.offers(sid, &challenge);
        if known {
            let data = self.data(&json!({"salt": salt, "nonce": nonce, "iter": iter, "memcost": mem}));
            headers += &format!("X-NDM-Data: {data}\r\n");
        }
        unauthorized(&headers)
    }

    /// `None` — ответа не будет.
    fn answer(&mut self, method: &str, head: &str, body: &[u8]) -> Option<String> {
        self.requests += 1;
        self.user_agent = header(head, "user-agent").map(str::to_owned);
        if self.mode == FakeMode::Stall {
            return None;
        }
        let sid = cookie_of(head, &self.cookie).filter(|s| self.sessions.contains_key(*s));
        Some(match method {
            "GET" if self.mode == FakeMode::Open200 || sid.is_some_and(|s| self.sessions[s].authed) => resp("200 OK", "", ""),
            "GET" => self.get(),
            "POST" => {
                let v = serde_json::from_slice(body).unwrap_or(Value::Null);
                match self.scheme {
                    Scheme::Ndw2 => self.post_ndw2(sid, &v),
                    Scheme::Ndw4 { iter, memcost_kib } => self.post_ndw4(sid, &v, iter, memcost_kib),
                }
            }
            _ => resp("405 Method Not Allowed", "", ""),
        })
    }
}

async fn serve_conn(mut s: TcpStream, st: Arc<Mutex<St>>) {
    while let Some((head, body)) = read_req_raw(&mut s).await {
        let mut line = head.split_whitespace();
        let (method, path) = (line.next().unwrap_or_default(), line.next().unwrap_or_default());
        let text = if path == "/auth" { st.lock().unwrap().answer(method, &head, &body) } else { Some(resp("404 Not Found", "", "")) };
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

    /// `GET /auth` → 401 и `имя=значение` из `Set-Cookie`.
    async fn session(a: &FakeAuth) -> String {
        let r = call(a, "GET", None, Value::Null).await;
        assert_eq!(r.status(), 401);
        cookie(&r)
    }

    fn cookie(r: &Response<Incoming>) -> String {
        header(r, "set-cookie").unwrap().split(';').next().unwrap().to_owned()
    }

    fn offers(r: &Response<Incoming>) -> Vec<&str> {
        r.headers().get_all("www-authenticate").iter().map(|v| v.to_str().unwrap()).collect()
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

    // Мутации: третья фаза без сверки доказательства; без сверки nonce; без второй фазы; отказ посчитан →
    // красный.
    #[tokio::test]
    async fn fake_ndw4_signature_proof_needs_both_proofs() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let c = session(&a).await;
        call(&a, "POST", Some(&c), phase1(LOGIN)).await;
        assert_eq!(call(&a, "POST", Some(&c), phase3(SIGNATURE_PROOF)).await.status(), 401, "без второй фазы");
        let foreign_nonce = json!({"login": LOGIN, "nonce": CNONCE, "signature-proof": SIGNATURE_PROOF});
        for (body, why) in [(phase3(PROOF), "чужое доказательство"), (foreign_nonce, "nonce клиента")] {
            call(&a, "POST", Some(&c), phase1(LOGIN)).await;
            call(&a, "POST", Some(&c), phase2(PROOF)).await;
            assert_eq!(call(&a, "POST", Some(&c), body).await.status(), 401, "{why}");
        }
        assert_eq!(a.rejections(), 0, "пароль верен");
        assert_eq!(call(&a, "GET", Some(&c), Value::Null).await.status(), 401, "сессия не вошла");
    }

    /// 401 без `X-NDM-Data`.
    fn refused(r: &Response<Incoming>) -> bool {
        r.status() == 401 && header(r, "x-ndm-data").is_none()
    }

    // Мутации: nonce второй фазы не сверять; обмен искать в любой сессии → красный.
    #[tokio::test]
    async fn fake_ndw4_proof_is_bound_to_nonce_and_session() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let (c, other) = (session(&a).await, session(&a).await);
        call(&a, "POST", Some(&c), phase1(LOGIN)).await;
        assert!(refused(&call(&a, "POST", Some(&other), phase2(PROOF)).await), "cookie чужого сеанса");
        let body = json!({"login": LOGIN, "nonce": CNONCE, "proof": PROOF});
        assert!(refused(&call(&a, "POST", Some(&c), body).await), "nonce клиента вместо серверного");
        assert_eq!(a.rejections(), 2);
    }

    // Мутации: обмен после неверного `proof` остаётся; после третьей фазы остаётся → красный.
    #[tokio::test]
    async fn fake_ndw4_exchange_is_single_use() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let c = session(&a).await;
        call(&a, "POST", Some(&c), phase1(LOGIN)).await;
        call(&a, "POST", Some(&c), phase2(SIGNATURE_PROOF)).await;
        assert!(refused(&call(&a, "POST", Some(&c), phase2(PROOF)).await), "после неверного proof");
        for wrong in [true, false] {
            call(&a, "POST", Some(&c), phase1(LOGIN)).await;
            assert_eq!(data(&call(&a, "POST", Some(&c), phase2(PROOF)).await)["signature"], SIGNATURE);
            let first = call(&a, "POST", Some(&c), phase3(if wrong { PROOF } else { SIGNATURE_PROOF })).await;
            assert_eq!(first.status(), if wrong { 401 } else { 200 });
            assert!(refused(&call(&a, "POST", Some(&c), phase3(SIGNATURE_PROOF)).await), "после третьей фазы, {wrong}");
        }
    }

    // Мутация: считать эталон на первой фазе → паника под замком, красный.
    #[tokio::test]
    async fn fake_ndw4_params_are_offered_as_is() {
        for (iter, mem) in [(0, 64), (1, 0), (1, 65_537)] {
            let a = FakeAuth::start(LOGIN, PASSWORD, Scheme::Ndw4 { iter, memcost_kib: mem }, seed()).await;
            let c = session(&a).await;
            let r = call(&a, "POST", Some(&c), phase1(LOGIN)).await;
            assert_eq!(data(&r), json!({"salt": SALT, "nonce": SNONCE, "iter": iter, "memcost": mem}));
            assert_eq!(a.requests(), 2);
        }
    }

    // Мутация: негодные параметры на второй фазе не проверять → паника, красный.
    #[tokio::test]
    async fn fake_ndw4_proof_on_bad_params_refused() {
        for (iter, mem) in [(0, 64), (1, 0)] {
            let a = FakeAuth::start(LOGIN, PASSWORD, Scheme::Ndw4 { iter, memcost_kib: mem }, seed()).await;
            let c = session(&a).await;
            call(&a, "POST", Some(&c), phase1(LOGIN)).await;
            assert!(refused(&call(&a, "POST", Some(&c), phase2(PROOF)).await));
            assert_eq!(a.rejections(), 1);
        }
    }

    // Мутации: не проверять base64; не проверять длину → 401, красный.
    #[tokio::test]
    async fn fake_ndw4_client_nonce_must_be_16_bytes_base64() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let c = session(&a).await;
        let hex16 = "30313233343536373839616263646566";
        for nonce in [json!(hex16), json!("не base64"), json!(""), json!(Base64::encode_string(&[7; 15])), Value::Null] {
            let r = call(&a, "POST", Some(&c), json!({"login": LOGIN, "nonce": nonce})).await;
            assert_eq!(r.status(), 400, "{nonce}");
        }
        assert_eq!(a.rejections(), 0);
    }

    // Мутации: голову приводить к нижнему регистру; без заголовка держать прошлый → красный.
    #[tokio::test]
    async fn fake_remembers_last_user_agent() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        assert_eq!(a.last_user_agent(), None);
        for (line, want) in [("User-Agent: AwGm/1 (x)\r\n", Some("AwGm/1 (x)")), ("", None)] {
            let mut s = TcpStream::connect(a.addr()).await.unwrap();
            s.write_all(format!("GET /auth HTTP/1.1\r\n{line}\r\n").as_bytes()).await.unwrap();
            s.shutdown().await.unwrap();
            s.read_to_end(&mut Vec::new()).await.unwrap();
            assert_eq!(a.last_user_agent().as_deref(), want);
        }
    }

    // Мутация: не проверять строку запроса в `read_req_raw` → ответ вместо закрытия, красный.
    #[tokio::test]
    async fn fake_closes_on_non_http() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let mut s = TcpStream::connect(a.addr()).await.unwrap();
        s.write_all(b"\r\n\r\n").await.unwrap();
        assert_eq!(s.read(&mut [0; 64]).await.unwrap(), 0, "закрыто без ответа");
        assert_eq!(a.requests(), 0);
        session(&a).await;
    }

    // Мутации: логин не сверять → данные отданы; без cookie — как с нею → красный.
    #[tokio::test]
    async fn fake_ndw4_unknown_login_has_no_data() {
        let a = FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await;
        let c = session(&a).await;
        let r = call(&a, "POST", Some(&c), phase1("nosuch")).await;
        assert_eq!((r.status().as_u16(), header(&r, "x-ndm-data")), (401, None));
        assert_eq!(a.rejections(), 0, "доказательства не было");
        assert_eq!(call(&a, "POST", Some(&c), phase2(PROOF)).await.headers().get("x-ndm-data"), None, "обмена нет");
        assert_eq!(call(&a, "POST", None, phase1(LOGIN)).await.status(), 400, "без cookie сеанса");
    }

    // Форма — с роутера на 5.2: обе схемы, а x-ndw2 с верным паролем не впускает.
    // Мутации: одна схема; первая фаза без предложений; x-ndw2 впускает; cookie в одном регистре → красный.
    #[tokio::test]
    async fn fake_ndw4_declares_both_schemes() {
        let a = FakeAuth::start_in("devkit", LOGIN, PASSWORD, NDW4, seed()).await;
        let r = call(&a, "GET", None, Value::Null).await;
        assert_eq!(r.status(), 401);
        let c = cookie(&r);
        let (name, sid) = c.split_once('=').unwrap();
        assert_eq!((name.len(), sid.len()), (18, 16));
        for v in [name, sid] {
            assert!(v.contains(|c: char| c.is_ascii_uppercase()) && v.contains(|c: char| c.is_ascii_lowercase()), "{v}");
        }
        let want = [
            format!(r#"x-ndw2-interactive realm="devkit" challenge="{CHALLENGE}" session_id="{sid}" session_cookie="{name}""#),
            r#"x-ndw4-interactive endpoint="/auth" data="e30=""#.to_owned(),
        ];
        assert_eq!(offers(&r), want);
        assert_eq!(header(&r, "x-ndm-realm"), Some("devkit"));
        assert_eq!(header(&r, "x-ndm-challenge"), Some(CHALLENGE));
        assert_eq!(header(&r, "x-ndm-data"), Some("e30="));
        assert_eq!(header(&r, "x-ndm-product"), Some("Ultra"));
        let r = call(&a, "POST", Some(&c), phase1(LOGIN)).await;
        assert_eq!(offers(&r), want, "первая фаза");
        let r = call(&a, "POST", Some(&c), ndw2(NDW2_PASSWORD)).await;
        assert_eq!(r.status(), 401);
        assert_eq!(a.rejections(), 1);
    }

    // Мутация: одно имя cookie или одно значение на всех → красный.
    #[tokio::test]
    async fn fake_default_realm_and_fresh_cookies() {
        let (a, b) = (FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await, FakeAuth::start(LOGIN, PASSWORD, NDW4, seed()).await);
        let r = call(&a, "GET", None, Value::Null).await;
        assert_eq!(header(&r, "x-ndm-realm"), Some("Keenetic Ultra"));
        assert!(offers(&r)[0].starts_with(r#"x-ndw2-interactive realm="Keenetic Ultra" "#));
        let (first, second, foreign) = (cookie(&r), session(&a).await, session(&b).await);
        assert_ne!(first, second);
        assert_ne!(first.split_once('=').unwrap().0, foreign.split_once('=').unwrap().0);
    }

    // Мутация: `md5 + challenge` вместо `challenge + md5` → POST 401, красный.
    #[tokio::test]
    async fn fake_ndw2_still_works() {
        let a = FakeAuth::start_in("devkit", LOGIN, PASSWORD, Scheme::Ndw2, seed()).await;
        let r = call(&a, "GET", None, Value::Null).await;
        assert_eq!(r.status(), 401);
        assert_eq!(offers(&r), ["x-ndw2-interactive realm=\"devkit\""]);
        assert_eq!(header(&r, "x-ndm-realm"), Some("devkit"));
        assert_eq!(header(&r, "x-ndm-challenge"), Some(CHALLENGE));
        assert_eq!(header(&r, "x-ndm-data"), None);
        let c = cookie(&r);
        assert_eq!(call(&a, "POST", Some(&c), ndw2(NDW2_PASSWORD)).await.status(), 200);
        assert_eq!(call(&a, "GET", Some(&c), Value::Null).await.status(), 200);
        assert_eq!(a.rejections(), 0);
        // Мутация: считать любой отказ → красный.
        assert_eq!(call(&a, "POST", Some(&c), json!({"login": LOGIN})).await.status(), 401);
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
        let a = FakeAuth::start_in("devkit", LOGIN, PASSWORD, Scheme::Ndw2, AuthSeed { challenge: vector_then_other, ..seed() }).await;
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
