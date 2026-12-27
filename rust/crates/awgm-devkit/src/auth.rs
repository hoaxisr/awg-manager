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
mod tests;
