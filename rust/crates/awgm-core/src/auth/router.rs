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
mod tests;
