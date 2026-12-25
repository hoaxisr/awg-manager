//! Вход паролем роутера: `/auth` его веб-сервера (B2). Прошивка 5.2 — x-ndw4 (Argon2id и
//! HMAC-SHA3-512, пароль роутеру не уходит, а его ответ подписан), прежние — x-ndw2.

use std::fs::File;
use std::io::Read;
use std::net::SocketAddr;
use std::sync::atomic::{AtomicBool, Ordering::Relaxed};
use std::time::Duration;

use base64ct::{Base64, Encoding};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::{Request, Response, StatusCode, header};
use hyper_util::rt::TokioIo;
use md5::Md5;
use serde_json::{Value, json};
use sha2::Sha256;
use sha3::Sha3_512;
use subtle::ConstantTimeEq;
use tokio::net::TcpStream;
use zeroize::Zeroizing;

use super::hash;
use super::kdf::{Kdf, KdfError};
use crate::ndms::transport::user_agent;

/// Срок одного запроса — от соединения до заголовков ответа.
pub const ROUTER_BOUND: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub enum RouterVerdict {
    Ok,
    /// Нет логина или неверен пароль.
    Invalid,
    /// Проверить не удалось; причина — в журнал, не клиенту.
    Unavailable(&'static str),
    /// То же, но доказательство пароля роутеру уже ушло: отказ он мог засчитать.
    Unsure(&'static str),
    /// Прекращена по `stop`: доказательство не ушло.
    Stopped,
}

/// Проверка пары у роутера `at` — веб-сервера роутера, не RCI. `stop` прекращает её, пока доказательство пароля
/// не ушло; после — ждёт ответа.
pub async fn verify(at: SocketAddr, login: &str, password: Zeroizing<Vec<u8>>, kdf: &Kdf, stop: impl Future<Output = ()>) -> RouterVerdict {
    let sent = AtomicBool::new(false);
    let mut exchange = std::pin::pin!(exchange(at, login, password, kdf, &sent));
    let r = tokio::select! {
        biased;
        r = &mut exchange => r,
        () = stop => if sent.load(Relaxed) { exchange.await } else { return RouterVerdict::Stopped },
    };
    r.unwrap_or_else(if sent.load(Relaxed) { RouterVerdict::Unsure } else { RouterVerdict::Unavailable })
}

/// `Err` — почему не проверено. `proof_sent` — доказательство пароля ушло роутеру.
async fn exchange(at: SocketAddr, login: &str, password: Zeroizing<Vec<u8>>, kdf: &Kdf, proof_sent: &AtomicBool) -> Result<RouterVerdict, &'static str> {
    let hello = request(at, "", None, &AtomicBool::new(false)).await?;
    match hello.status() {
        StatusCode::UNAUTHORIZED => {}
        // Впустил без пароля (Q11): таким ответом вход открылся бы любому.
        StatusCode::OK => return Err("роутер без пароля"),
        _ => return Err(ODD_STATUS),
    }
    let h = hello.headers();
    // Сеанс роутера — на этот обмен, не дольше.
    let cookie: Vec<&str> = h.get_all(header::SET_COOKIE).iter().filter_map(|v| v.to_str().ok()?.split(';').next()).collect();
    let cookie = cookie.join("; ");
    let post = async |body: Value, sent: &AtomicBool| request(at, &cookie, Some(body), sent).await;

    if !h.get_all(header::WWW_AUTHENTICATE).iter().any(|v| offers_ndw4(v.as_bytes())) {
        let (Some(challenge), Some(realm)) = (h.get("x-ndm-challenge"), h.get("x-ndm-realm")) else {
            return Err("роутер не предложил знакомой схемы входа");
        };
        let ha = hex(&*hash::<Md5, 16>(&[login.as_bytes(), b":", realm.as_bytes(), b":", &password]));
        let answer = hex(&*hash::<Sha256, 32>(&[challenge.as_bytes(), ha.as_bytes()]));
        return verdict(&post(json!({"login": login, "password": *answer}), proof_sent).await?);
    }

    // Объявлен x-ndw4 — только он: на 5.2 x-ndw2 с верным паролем отвечает 401.
    let mut cnonce = [0; 16];
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut cnonce)).map_err(|_| "/dev/urandom не читается")?;
    let cnonce = Base64::encode_string(&cnonce);
    let Some(v) = data(&post(json!({"login": login, "nonce": cnonce}), &AtomicBool::new(false)).await?)? else {
        // Такого логина у роутера нет.
        return Ok(RouterVerdict::Invalid);
    };
    let (salt, t) = Terms::parse(&v).ok_or("негодные условия x-ndw4")?;
    let key = kdf.argon2id(password, salt, t.iter, t.memcost).await.map_err(|e| match e {
        KdfError::TooCostly => "параметры x-ndw4 вне пределов",
        KdfError::MemoryShort => "мало памяти для счёта x-ndw4",
    })?;
    let p = proofs(&key, login, &cnonce, &t);
    // Неверный пароль приходит подписью, а не пустым 401: пустой — сбой обмена.
    let v = post(json!({"login": login, "nonce": t.nonce, "proof": p.proof}), proof_sent).await?;
    let v = data(&v)?.ok_or("роутер прервал обмен x-ndw4")?;
    let signature = v["signature"].as_str().ok_or("в ответе x-ndw4 нет подписи")?;
    if !bool::from(signature.as_bytes().ct_eq(p.signature.as_bytes())) {
        return Ok(RouterVerdict::Invalid);
    }
    verdict(&post(json!({"login": login, "nonce": t.nonce, "signature-proof": p.signature_proof}), proof_sent).await?)
}

/// Предлагает ли `WWW-Authenticate` x-ndw4. Предложения и их параметры делит запятая; в кавычках она — часть
/// значения (RFC 9110, 11.6.1).
fn offers_ndw4(v: &[u8]) -> bool {
    let (mut quoted, mut escaped) = (false, false);
    let comma = |b: &u8| {
        let literal = std::mem::take(&mut escaped);
        match b {
            b'\\' if quoted => escaped = !literal,
            b'"' if !literal => quoted = !quoted,
            b',' => return !quoted,
            _ => {}
        }
        false
    };
    v.split(comma).any(|o| o.trim_ascii().split(u8::is_ascii_whitespace).next().is_some_and(|s| s.eq_ignore_ascii_case(b"x-ndw4-interactive")))
}

const ODD_STATUS: &str = "неожиданный статус /auth";

/// Ответ на последний запрос обмена.
fn verdict(r: &Response<()>) -> Result<RouterVerdict, &'static str> {
    match r.status() {
        StatusCode::OK => Ok(RouterVerdict::Ok),
        StatusCode::UNAUTHORIZED => Ok(RouterVerdict::Invalid),
        _ => Err(ODD_STATUS),
    }
}

/// `X-NDM-Data` промежуточного ответа x-ndw4 — base64 от JSON; заголовка нет — `None`.
fn data(r: &Response<()>) -> Result<Option<Value>, &'static str> {
    if r.status() != StatusCode::UNAUTHORIZED {
        return Err(ODD_STATUS);
    }
    let Some(v) = r.headers().get("x-ndm-data") else { return Ok(None) };
    let v = v.to_str().ok().and_then(|v| serde_json::from_slice(&Base64::decode_vec(v).ok()?).ok());
    v.map(Some).ok_or("X-NDM-Data не разобран")
}

/// Запрос на своём соединении: `GET`, с телом — `POST`. Тело ответа не читается: всё нужное в заголовках.
/// `sent` — соединение есть, и запрос пошёл: дальше отказ не значит, что роутер его не получил.
async fn request(at: SocketAddr, cookie: &str, body: Option<Value>, sent: &AtomicBool) -> Result<Response<()>, &'static str> {
    let mut b = Request::builder().uri("/auth").header(header::HOST, at.to_string()).header(header::USER_AGENT, user_agent());
    if !cookie.is_empty() {
        b = b.header(header::COOKIE, cookie);
    }
    if body.is_some() {
        b = b.method("POST").header(header::CONTENT_TYPE, "application/json");
    }
    let body = body.map(|v| v.to_string()).unwrap_or_default();
    let req = b.body(Full::new(Bytes::from(body))).map_err(|_| "запрос к /auth не собран")?;
    let exchange = async {
        let s = TcpStream::connect(at).await.map_err(|_| "нет соединения с /auth роутера")?;
        let (mut tx, conn) = http1::handshake(TokioIo::new(s)).await.map_err(|_| BROKEN)?;
        // Соединение hyper закрывает сам, как только брошены `tx` и ответ, — и по сроку, и без вызывающего.
        tokio::spawn(conn);
        sent.store(true, Relaxed);
        tx.send_request(req).await.map(|r| r.map(drop)).map_err(|_| BROKEN)
    };
    tokio::time::timeout(ROUTER_BOUND, exchange).await.unwrap_or(Err("/auth роутера не ответил в срок"))
}

const BROKEN: &str = "обмен с /auth роутера оборвался";

/// Условия обмена x-ndw4 из ответа роутера. `nonce` — строка `<наш nonce>@<hex>%<случайное>`, не base64;
/// в подпись и в запросы она и `salt` входят как пришли.
struct Terms {
    salt: String,
    nonce: String,
    iter: u32,
    memcost: u32,
}

/// Доказательства обмена, base64: два наших и подпись, которую обязан прислать роутер. Затирать их незачем:
/// они и так идут по сети открытым текстом.
struct Proofs {
    proof: String,
    signature: String,
    signature_proof: String,
}

impl Terms {
    /// Соль — байтами, для счёта, — и условия; что-то не той формы — `None`.
    fn parse(v: &Value) -> Option<([u8; 16], Terms)> {
        let text = |k: &str| v[k].as_str().filter(|s| !s.is_empty()).map(str::to_owned);
        let number = |k: &str| v[k].as_u64()?.try_into().ok();
        let t = Terms { salt: text("salt")?, nonce: text("nonce")?, iter: number("iter")?, memcost: number("memcost")? };
        Some((Base64::decode_vec(&t.salt).ok()?.try_into().ok()?, t))
    }
}

fn proofs(key: &[u8; 64], login: &str, cnonce: &str, t: &Terms) -> Proofs {
    let client = hmac_sha3(key, "NDW4 Interactive Client Key");
    let server = hmac_sha3(key, "NDW4 Interactive Server Key");
    let stored = hash::<Sha3_512, 64>(&[&*client]);
    let Terms { salt, nonce, iter, memcost } = t;
    let msg = format!(
        "login1={login},nonce1={cnonce};iter2={iter},memcost2={memcost},nonce2={nonce},salt2={salt};login3={login},nonce3={nonce}"
    );
    let masked = |msg: &str| {
        let mask = hmac_sha3(&stored, msg);
        Base64::encode_string(&std::array::from_fn::<u8, 64, _>(|i| client[i] ^ mask[i]))
    };
    let signature = Base64::encode_string(&*hmac_sha3(&server, &msg));
    Proofs { proof: masked(&msg), signature_proof: masked(&format!("{msg};signature4={signature}")), signature }
}

/// HMAC (RFC 2104) на SHA3-512; ключ короче блока — 72 байта — дополняется нулями.
fn hmac_sha3(key: &[u8; 64], msg: &str) -> Zeroizing<[u8; 64]> {
    let pad = |x: u8| {
        let mut block = Zeroizing::new([x; 72]);
        block.iter_mut().zip(key).for_each(|(b, k)| *b ^= k);
        block
    };
    let inner = hash::<Sha3_512, 64>(&[&*pad(0x36), msg.as_bytes()]);
    hash::<Sha3_512, 64>(&[&*pad(0x5c), &*inner])
}

pub(super) fn hex(b: &[u8]) -> Zeroizing<String> {
    // Место — сразу целиком: рост строки оставлял бы копии.
    let mut s = Zeroizing::new(String::with_capacity(2 * b.len()));
    for n in b.iter().flat_map(|b| [b >> 4, b & 15]) {
        s.push(char::from(b"0123456789abcdef"[usize::from(n)]));
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::auth::wiped;
    use awgm_devkit::auth::{AuthSeed, FakeAuth, FakeMode, Scheme, ndw4_reference};
    use awgm_devkit::{read_req, resp};
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::sync::mpsc;
    use tokio::time::Instant;

    const LOGIN: &str = "admin";
    const PASSWORD: &str = "correct horse";
    const NDW4: Scheme = Scheme::Ndw4 { iter: 2, memcost_kib: 64 };
    const CNONCE: &str = "MDEyMzQ1Njc4OWFiY2RlZg==";
    const SALT: &str = "ZmVkY2JhOTg3NjU0MzIxMA==";
    const NONCE: &str = "ours@0a1b%x";
    const OFFER: &str = "WWW-Authenticate: x-ndw4-interactive endpoint=\"/auth\" data=\"e30=\"\r\n";

    async fn fake(scheme: Scheme) -> FakeAuth {
        let seed = AuthSeed { challenge: || "CHALLENGE0123".to_owned(), salt: *b"fedcba9876543210", nonce: || *b"server-nonce-001" };
        FakeAuth::start(LOGIN, PASSWORD, scheme, seed).await
    }

    async fn check(at: SocketAddr, login: &str, password: &str, kdf: &Kdf) -> RouterVerdict {
        verify(at, login, Zeroizing::new(password.as_bytes().to_vec()), kdf, std::future::pending()).await
    }

    type Seen = Arc<Mutex<Vec<(String, Value)>>>;

    enum Step {
        Say(String),
        /// Верная подпись на `proof` обмена с условиями `terms(1, 8)`.
        Sign,
        /// Ответа нет, пока соединение не закроет клиент.
        Silent,
    }

    #[derive(Debug, PartialEq)]
    enum Peer {
        /// Запрос, на который ответа не будет, получен.
        Asked,
        Closed,
    }

    /// Роутер, отвечающий по списку: шаг на запрос, каждый ответ — через `pause`. Принятое — (голова в
    /// нижнем регистре, тело).
    async fn router(steps: Vec<Step>, pause: Duration) -> (SocketAddr, Seen, mpsc::UnboundedReceiver<Peer>) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (at, seen) = (l.local_addr().unwrap(), Seen::default());
        let (log, (tx, rx)) = (seen.clone(), mpsc::unbounded_channel());
        tokio::spawn(async move {
            for step in steps {
                let (mut s, _) = l.accept().await.unwrap();
                let (head, body) = read_req(&mut s).await.unwrap();
                log.lock().unwrap().push((head, serde_json::from_slice(&body).unwrap_or(Value::Null)));
                let reply = match step {
                    Step::Say(reply) => reply,
                    Step::Sign => {
                        let cnonce = log.lock().unwrap()[1].1["nonce"].as_str().unwrap().to_owned();
                        let v = ndw4_reference(LOGIN, PASSWORD, &cnonce, SALT, NONCE, 1, 8);
                        data(&json!({"signature": v.signature}))
                    }
                    Step::Silent => {
                        tx.send(Peer::Asked).unwrap();
                        let _ = s.read(&mut [0]).await;
                        let _ = tx.send(Peer::Closed);
                        continue;
                    }
                };
                tokio::time::sleep(pause).await;
                s.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        (at, seen, rx)
    }

    async fn scripted(replies: Vec<String>) -> (SocketAddr, Seen) {
        let (at, seen, _) = router(replies.into_iter().map(Step::Say).collect(), Duration::ZERO).await;
        (at, seen)
    }

    /// Обмен x-ndw4, верный до запроса `n` (с нуля); на нём — `last`.
    fn ndw4_until(n: usize, last: Step) -> Vec<Step> {
        let good = [Step::Say(denied(OFFER)), Step::Say(data(&terms(1, 8))), Step::Sign];
        good.into_iter().take(n).chain([last]).collect()
    }

    fn denied(headers: &str) -> String {
        resp("401 Unauthorized", headers, "")
    }

    fn data(v: &Value) -> String {
        denied(&format!("X-NDM-Data: {}\r\n", Base64::encode_string(v.to_string().as_bytes())))
    }

    fn terms(iter: u32, memcost: u32) -> Value {
        json!({"salt": SALT, "nonce": NONCE, "iter": iter, "memcost": memcost})
    }

    // Секреты живут в затираемом. Мутации: снять feature `zeroize` у `blake2`; отдать хэш, hex, HMAC или ключ
    // без `Zeroizing` → не собирается.
    #[tokio::test]
    async fn router_secrets_are_wiped() {
        // Сам `Blake2b512` признака не несёт — только его ядро.
        wiped(&<blake2::Blake2bVarCore as blake2::digest::block_api::VariableOutputCore>::new(64).unwrap());
        let key = Kdf::new().argon2id(Zeroizing::new(PASSWORD.into()), *b"fedcba9876543210", 1, 8).await.unwrap();
        wiped(&*key);
        wiped(&hmac_sha3(&key, ""));
        wiped(&hash::<Md5, 16>(&[]));
        let s = hex(&[0x0f, 0xa0]);
        wiped(&s);
        // Место не росло: копий нет.
        assert_eq!((s.as_str(), s.capacity()), ("0fa0", 4));
    }

    // RF 7. Векторы посчитаны вне крейта формулой `internal/auth/ndw4.go` (Go: `x/crypto/argon2`,
    // `crypto/hmac`, `crypto/sha3`); второй — с параметрами и формой nonce роутера. Мутация: `;` → `,` между
    // частями сообщения → красный.
    #[tokio::test]
    async fn ndw4_reference_vector() {
        for (nonce, memcost, proof, signature, signature_proof) in [
            (
                "c2VydmVyLW5vbmNlLTAwMQ==",
                64,
                "zZCNIq9Q1fIRwBSUukSCEVr+E8FbJPwlciyDWZ81qttRdPMKnMQG2vEpmtqY8OeqzWOAJGT6bEQ6hPlIo8B2PQ==",
                "atLKVFW8IqY9rY9F+1cMGCwMytXmROzCSrIbHWopUKYtFeMWqoEcXdUjGEAYvkFvo+s0DfKAbq6qJdtkqYkULw==",
                "2XfLp8N8BdHYT/e/UoBrrd1BYiU4SRljZvxfeNuLWdEKkRg+PGiMimIZAEK+ZSfeznoiR3Q7cEyc99MdwTrg2Q==",
            ),
            (
                "MDEyMzQ1Njc4OWFiY2RlZg==@7365727665722d6e%6f6e63652d303031",
                8,
                "VgOdX1+wTPbuLXgj+sBJ0F4pwPQBLq9xtdMplSkFawfNqoDVwUkS0hN0aQlAyl50d0bdCU2qbOTLXE4l910QXA==",
                "Cw/vHsZ3Nyishzn9ue8SH6hmk3tETer/V5Ycu/jrs6/USoVUx09ivq7pxxbFAlARlMpmLILte/JGI5Wfn5+5ZA==",
                "1ydkUE6yi9pTKpLNSQegyt78vftdK7XRyolCspcbxEeMfnNLv/B85RWQnybcNP4e2YmBL6c1sYD/EamfDSe/pQ==",
            ),
        ] {
            let t = Terms { salt: SALT.to_owned(), nonce: nonce.to_owned(), iter: 2, memcost };
            let key = Kdf::new().argon2id(Zeroizing::new(PASSWORD.into()), *b"fedcba9876543210", t.iter, t.memcost).await.unwrap();
            let p = proofs(&key, LOGIN, CNONCE, &t);
            assert_eq!((p.proof.as_str(), p.signature.as_str(), p.signature_proof.as_str()), (proof, signature, signature_proof));
        }
    }

    #[tokio::test]
    async fn router_ndw4_accepts_right_password() {
        let a = fake(NDW4).await;
        assert_eq!(check(a.addr(), LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Ok);
        assert_eq!((a.rejections(), a.requests()), (0, 4));
    }

    // Неверный пароль — чужая подпись; `signature-proof` не уходит: он стоил бы второго отказа в счёте
    // роутера. Мутация: без сверки подписи → четвёртый запрос, красный.
    #[tokio::test]
    async fn router_ndw4_rejects_wrong_password() {
        let a = fake(NDW4).await;
        assert_eq!(check(a.addr(), LOGIN, "wrong", &Kdf::new()).await, RouterVerdict::Invalid);
        assert_eq!((a.rejections(), a.requests()), (1, 3));
    }

    // Go: `TestAuthenticate_NDW4Phase2NoDataIsNotCredentials`. Мутация: одна ветка на обе фазы → красный.
    #[tokio::test]
    async fn router_ndw4_phase2_no_data_is_not_a_verdict() {
        let a = fake(NDW4).await;
        a.set_mode(FakeMode::NoDataPhase2);
        assert!(matches!(check(a.addr(), LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Unsure(_)));
        assert_eq!(a.requests(), 3);
    }

    // 5.2 объявляет обе схемы, а по x-ndw2 не впускает. Мутация: выбор по `X-NDM-Challenge` → красный.
    #[tokio::test]
    async fn router_prefers_ndw4_when_both_declared() {
        let a = fake(NDW4).await;
        assert_eq!(check(a.addr(), LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Ok);
        // Имя схемы — без учёта регистра, в любом предложении любого заголовка; запятая в кавычках — часть
        // значения. Мутации: смотреть только начало заголовка; делить и в кавычках; кавычку за `\` считать
        // концом значения → красный.
        for (offers, ndw4) in [
            (r#"X-NDW4-Interactive"#, true),
            (r#"x-ndw2-interactive realm="r", challenge="c", x-ndw4-interactive endpoint="/auth", data="e30=""#, true),
            (r#"x-ndw2-interactive realm="a, b",x-ndw4-interactive"#, true),
            (r#"x-ndw2-interactive realm="a\", b", x-ndw4-interactive"#, true),
            (r#"x-ndw2-interactive realm="x-ndw4-interactive""#, false),
            (r#"x-ndw2-interactive realm="a, x-ndw4-interactive b""#, false),
            (r#"x-ndw2-interactive realm="a\", x-ndw4-interactive b""#, false),
            (r#"x-ndw4-interactive-next endpoint="/auth""#, false),
        ] {
            let hello = denied(&format!("X-NDM-Realm: r\r\nX-NDM-Challenge: c\r\nWWW-Authenticate: Basic\r\nWWW-Authenticate: {offers}\r\n"));
            let (at, seen) = scripted(vec![hello, denied("")]).await;
            assert_eq!(check(at, LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Invalid);
            let body = &seen.lock().unwrap()[1].1;
            assert_eq!((body.get("nonce").is_some(), body.get("password").is_some()), (ndw4, !ndw4), "{offers}");
        }
    }

    // Мутации: без `User-Agent`; cookie целиком, с атрибутами; nonce не из 16 байт → красный.
    #[tokio::test]
    async fn router_requests_carry_user_agent() {
        let hello = || denied(&format!("{OFFER}Set-Cookie: a=1; Path=/; HttpOnly\r\nSet-Cookie: b=2\r\n"));
        let mut nonces = Vec::new();
        for _ in 0..2 {
            let (at, seen) = scripted(vec![hello(), data(&terms(1, 8)), data(&json!({"signature": "чужая"}))]).await;
            assert_eq!(check(at, LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Invalid);
            let seen = seen.lock().unwrap();
            assert_eq!(seen.len(), 3);
            let ua = format!("\r\nuser-agent: awgm-core/{}\r\n", crate::VERSION.to_lowercase());
            for (i, (head, body)) in seen.iter().enumerate() {
                assert!(head.contains(&ua) && head.contains(&format!("\r\nhost: {at}\r\n")), "{head}");
                assert!(head.starts_with(if i == 0 { "get /auth http/1.1" } else { "post /auth http/1.1" }), "{head}");
                assert_eq!(head.contains("\r\ncookie: a=1; b=2\r\n"), i > 0, "{head}");
                assert_eq!(head.contains("\r\ncontent-type: application/json\r\n"), i > 0, "{head}");
                assert!(!format!("{head}{body}").contains(PASSWORD), "{body}");
            }
            assert_eq!(seen[2].1["nonce"], NONCE, "nonce роутера — как пришёл");
            nonces.push(seen[1].1["nonce"].as_str().unwrap().to_owned());
        }
        for n in &nonces {
            assert_eq!(Base64::decode_vec(n).unwrap().len(), 16, "{n}");
        }
        assert_ne!(nonces[0], nonces[1]);
    }

    // RF 1. Нет данных — считать нечем.
    #[tokio::test]
    async fn router_ndw4_unknown_login_is_invalid() {
        let (a, kdf) = (fake(NDW4).await, Kdf::new());
        assert_eq!(check(a.addr(), "nosuch", PASSWORD, &kdf).await, RouterVerdict::Invalid);
        assert_eq!((a.requests(), kdf.started()), (2, 0));
    }

    // Мутация: без предела в `Kdf` → счёт начат, красный.
    #[tokio::test]
    async fn router_ndw4_costly_params_refused() {
        for (iter, mem) in [(2, crate::auth::kdf::ARGON_MEM_MAX_KIB + 1), (5, 8), (0, 8), (2, 0)] {
            let (a, kdf) = (fake(Scheme::Ndw4 { iter, memcost_kib: mem }).await, Kdf::new());
            assert_eq!(check(a.addr(), LOGIN, PASSWORD, &kdf).await, RouterVerdict::Unavailable("параметры x-ndw4 вне пределов"), "{iter} {mem}");
            assert_eq!((kdf.started(), a.requests()), (0, 2), "{iter} {mem}");
        }
    }

    // Каждая негодная запись условий — отказ до счёта. Мутация: соль любой длины → красный.
    #[tokio::test]
    async fn router_ndw4_malformed_terms_are_unavailable() {
        for (key, bad) in [
            ("salt", json!("c2hvcnQ=")), ("salt", json!("!")), ("salt", Value::Null), ("nonce", json!("")), ("nonce", json!(7)),
            ("iter", json!("2")), ("memcost", json!(-1)), ("memcost", json!(4_294_967_304_u64)),
        ] {
            let mut t = terms(2, 8);
            t[key] = bad;
            let (at, seen) = scripted(vec![denied(OFFER), data(&t)]).await;
            let kdf = Kdf::new();
            assert_eq!(check(at, LOGIN, PASSWORD, &kdf).await, RouterVerdict::Unavailable("негодные условия x-ndw4"), "{t}");
            assert_eq!((kdf.started(), seen.lock().unwrap().len()), (0, 2), "{t}");
        }
    }

    #[tokio::test]
    async fn router_ndw2_accepts_and_rejects() {
        let (a, kdf) = (fake(Scheme::Ndw2).await, Kdf::new());
        assert_eq!(check(a.addr(), LOGIN, PASSWORD, &kdf).await, RouterVerdict::Ok);
        assert_eq!((a.rejections(), a.requests()), (0, 2));
        assert_eq!(check(a.addr(), LOGIN, "wrong", &kdf).await, RouterVerdict::Invalid);
        assert_eq!((a.rejections(), a.requests()), (1, 4));
        assert_eq!(kdf.started(), 0);
    }

    // Q11: роутер без пароля впустил бы любого. Мутация: 200 → `Ok` (так делал Go) → красный.
    #[tokio::test]
    async fn router_open_200_is_refusal() {
        for scheme in [NDW4, Scheme::Ndw2] {
            let a = fake(scheme).await;
            a.set_mode(FakeMode::Open200);
            assert_eq!(check(a.addr(), LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Unavailable("роутер без пароля"));
        }
    }

    // Срок — на каждый запрос: молчание на любой фазе стоит ровно его, сколько бы ни шли прежние ответы.
    // По сроку соединение закрыто. Мутации: срок вдвое больше; один срок на весь обмен; запрос отдельной
    // задачей, которую срок не снимает → красный.
    #[tokio::test(start_paused = true)]
    async fn router_stall_bounded() {
        const PAUSE: Duration = Duration::from_secs(6);
        for phase in 0..4 {
            let (at, seen, mut peer) = router(ndw4_until(phase, Step::Silent), PAUSE).await;
            let t = Instant::now();
            let got = check(at, LOGIN, PASSWORD, &Kdf::new()).await;
            let why = "/auth роутера не ответил в срок";
            assert_eq!(got, if phase < 2 { RouterVerdict::Unavailable(why) } else { RouterVerdict::Unsure(why) }, "{phase}");
            assert_eq!((t.elapsed(), seen.lock().unwrap().len()), (PAUSE * phase as u32 + ROUTER_BOUND, phase + 1));
            assert_eq!(peer.recv().await, Some(Peer::Asked));
            let closed = tokio::time::timeout(ROUTER_BOUND, peer.recv()).await;
            assert_eq!(closed, Ok(Some(Peer::Closed)), "{phase}");
        }
    }

    // Клиент панели ушёл — запрос к роутеру не живёт дальше. Мутация: запрос отдельной задачей → красный.
    #[tokio::test(start_paused = true)]
    async fn router_dropped_caller_closes_connection() {
        let (at, _, mut peer) = router(ndw4_until(2, Step::Silent), Duration::ZERO).await;
        let kdf = Kdf::new();
        tokio::select! {
            got = check(at, LOGIN, PASSWORD, &kdf) => panic!("{got:?}"),
            asked = peer.recv() => assert_eq!(asked, Some(Peer::Asked)),
        }
        // Заметно раньше срока самого запроса.
        let closed = tokio::time::timeout(ROUTER_BOUND / 2, peer.recv()).await;
        assert_eq!(closed, Ok(Some(Peer::Closed)));
    }

    // Тело, которое роутер обещал и не шлёт, соединение не держит. Мутация: тело ответа не бросать → красный.
    #[tokio::test(start_paused = true)]
    async fn router_unsent_body_closes_connection() {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let at = l.local_addr().unwrap();
        let peer = tokio::spawn(async move {
            let (mut s, _) = l.accept().await.unwrap();
            read_req(&mut s).await.unwrap();
            s.write_all(b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 9\r\n\r\n").await.unwrap();
            s.read(&mut [0]).await.unwrap_or(0)
        });
        assert!(matches!(check(at, LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Unavailable(_)));
        assert_eq!(tokio::time::timeout(ROUTER_BOUND, peer).await.unwrap().unwrap(), 0);
    }

    // Подпись роутера сошлась, а последний запрос он отверг — отказ, как у Go. Мутация: здесь 401 —
    // `Unavailable` → красный.
    #[tokio::test]
    async fn router_ndw4_last_401_is_invalid() {
        let (at, seen, _) = router(ndw4_until(3, Step::Say(denied(""))), Duration::ZERO).await;
        assert_eq!(check(at, LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Invalid);
        assert!(seen.lock().unwrap()[3].1["signature-proof"].is_string());
    }

    // Мутация: не-JSON как пустые данные → `Invalid`, красный.
    #[tokio::test]
    async fn router_garbage_is_unavailable() {
        let a = fake(NDW4).await;
        a.set_mode(FakeMode::Garbage);
        assert!(matches!(check(a.addr(), LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Unavailable(_)));
        assert_eq!(a.requests(), 2);
        let ours = |r: &str| vec![denied(OFFER), r.to_owned()];
        for (proof_sent, replies) in [
            (false, vec![resp("503 Service Unavailable", "", "")]),
            (false, vec![resp("302 Found", "Location: https://x/\r\n", "")]),
            // Ни одной схемы.
            (false, vec![denied("")]),
            (false, vec![denied("X-NDM-Realm: r\r\n")]),
            (false, vec!["не HTTP\r\n\r\n".to_owned()]),
            (false, ours(&denied("X-NDM-Data: %%%\r\n"))),
            (false, ours(&resp("403 Forbidden", "", ""))),
            // Успех без доказательства — не успех.
            (false, ours(&resp("200 OK", "", ""))),
            (true, vec![denied("X-NDM-Realm: r\r\nX-NDM-Challenge: c\r\n"), resp("500 Internal Server Error", "", "")]),
            (true, vec![denied(OFFER), data(&terms(1, 8)), resp("200 OK", "", "")]),
            (true, vec![denied(OFFER), data(&terms(1, 8)), data(&json!({}))]),
        ] {
            let n = replies.len();
            let (at, seen) = scripted(replies.clone()).await;
            let got = check(at, LOGIN, PASSWORD, &Kdf::new()).await;
            assert_eq!((matches!(got, RouterVerdict::Unavailable(_)), matches!(got, RouterVerdict::Unsure(_))), (!proof_sent, proof_sent), "{replies:?}: {got:?}");
            assert_eq!(seen.lock().unwrap().len(), n, "{replies:?}");
        }
    }

    // Доказательство посчитано, но соединения для него уже нет: роутер пароля не видел. Мутация: отметка до
    // соединения → красный.
    #[tokio::test]
    async fn router_gone_before_proof_is_unavailable() {
        for replies in [vec![denied(OFFER), data(&terms(1, 8))], vec![denied("X-NDM-Realm: r\r\nX-NDM-Challenge: c\r\n")]] {
            let (at, _) = scripted(replies).await;
            let got = check(at, LOGIN, PASSWORD, &Kdf::new()).await;
            assert_eq!(got, RouterVerdict::Unavailable("нет соединения с /auth роутера"));
        }
    }

    #[tokio::test]
    async fn router_refused_connection_is_unavailable() {
        // Порт занят сокетом без `listen`: подключение отвергается, и чужой тест его не займёт.
        let hold = tokio::net::TcpSocket::new_v4().unwrap();
        hold.bind("127.0.0.1:0".parse().unwrap()).unwrap();
        let got = check(hold.local_addr().unwrap(), LOGIN, PASSWORD, &Kdf::new()).await;
        assert_eq!(got, RouterVerdict::Unavailable("нет соединения с /auth роутера"));
    }
}
