//! Вход паролем роутера: `/auth` его веб-сервера (B2). Прошивка 5.2 — x-ndw4 (Argon2id и
//! HMAC-SHA3-512, пароль роутеру не уходит, а его ответ подписан), прежние — x-ndw2.

use std::fs::File;
use std::io::Read;
use std::net::SocketAddr;
use std::time::Duration;

use base64ct::{Base64, Encoding};
use hmac::{KeyInit, Mac, SimpleHmac};
use http_body_util::Full;
use hyper::body::Bytes;
use hyper::client::conn::http1;
use hyper::{Request, Response, StatusCode, header};
use hyper_util::rt::TokioIo;
use md5::Md5;
use serde_json::{Value, json};
use sha2::Sha256;
use sha3::{Digest, Sha3_512};
use subtle::ConstantTimeEq;
use tokio::net::TcpStream;
use tokio::task::JoinSet;
use zeroize::Zeroizing;

use super::kdf::{Kdf, KdfError};

/// Срок одного запроса — от соединения до заголовков ответа.
pub const ROUTER_BOUND: Duration = Duration::from_secs(10);

#[derive(Debug, PartialEq, Eq)]
pub enum RouterVerdict {
    Ok,
    /// Нет логина или неверен пароль.
    Invalid,
    /// Проверить не удалось; причина — в журнал, не клиенту.
    Unavailable(&'static str),
}

/// Проверка пары у роутера `at` — веб-сервера роутера, не RCI.
#[cfg_attr(not(test), expect(dead_code, reason = "потребитель — задача 8"))]
pub async fn verify(at: SocketAddr, login: &str, password: Zeroizing<Vec<u8>>, kdf: &Kdf) -> RouterVerdict {
    exchange(at, login, password, kdf).await.unwrap_or_else(RouterVerdict::Unavailable)
}

/// `Err` — причина `Unavailable`.
async fn exchange(at: SocketAddr, login: &str, password: Zeroizing<Vec<u8>>, kdf: &Kdf) -> Result<RouterVerdict, &'static str> {
    let hello = request(at, "", None).await?;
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
    let post = |body: Value| request(at, &cookie, Some(body));

    let ndw4 = |v: &header::HeaderValue| v.as_bytes().split(|b| *b == b' ').next().is_some_and(|s| s.eq_ignore_ascii_case(b"x-ndw4-interactive"));
    if !h.get_all(header::WWW_AUTHENTICATE).iter().any(ndw4) {
        let (Some(challenge), Some(realm)) = (h.get("x-ndm-challenge"), h.get("x-ndm-realm")) else {
            return Err("роутер не предложил знакомой схемы входа");
        };
        let ha = Md5::new().chain_update(login).chain_update(b":").chain_update(realm).chain_update(b":").chain_update(&password).finalize();
        let ha = Zeroizing::new(hex(&ha));
        let answer = hex(&Sha256::new().chain_update(challenge).chain_update(ha.as_bytes()).finalize());
        return verdict(&post(json!({"login": login, "password": answer})).await?);
    }

    // Объявлен x-ndw4 — только он: на 5.2 x-ndw2 с верным паролем отвечает 401.
    let mut cnonce = [0; 16];
    File::open("/dev/urandom").and_then(|mut f| f.read_exact(&mut cnonce)).map_err(|_| "/dev/urandom не читается")?;
    let cnonce = Base64::encode_string(&cnonce);
    let Some(v) = data(&post(json!({"login": login, "nonce": cnonce})).await?)? else {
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
    let v = data(&post(json!({"login": login, "nonce": t.nonce, "proof": p.proof})).await?)?.ok_or("роутер прервал обмен x-ndw4")?;
    let signature = v["signature"].as_str().ok_or("в ответе x-ndw4 нет подписи")?;
    if !bool::from(signature.as_bytes().ct_eq(p.signature.as_bytes())) {
        return Ok(RouterVerdict::Invalid);
    }
    verdict(&post(json!({"login": login, "nonce": t.nonce, "signature-proof": p.signature_proof})).await?)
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
async fn request(at: SocketAddr, cookie: &str, body: Option<Value>) -> Result<Response<()>, &'static str> {
    // По User-Agent наш запрос узнаётся в `show authentication session` роутера.
    let mut b = Request::builder().uri("/auth").header(header::HOST, at.to_string()).header(header::USER_AGENT, format!("awgm-core/{}", crate::VERSION));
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
        // Соединение закрывается вместе с набором — и по сроку, и когда вызывающий брошен.
        let mut driver = JoinSet::new();
        driver.spawn(conn);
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

/// Доказательства обмена, base64: два наших и подпись, которую обязан прислать роутер.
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
    let stored = Zeroizing::new(<[u8; 64]>::from(Sha3_512::digest(*client)));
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

fn hmac_sha3(key: &[u8; 64], msg: &str) -> Zeroizing<[u8; 64]> {
    let mut m = SimpleHmac::<Sha3_512>::new_from_slice(key).expect("HMAC берёт ключ любой длины");
    m.update(msg.as_bytes());
    Zeroizing::new(m.finalize().into_bytes().into())
}

fn hex(b: &[u8]) -> String {
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    use awgm_devkit::auth::{AuthSeed, FakeAuth, FakeMode, Scheme};
    use awgm_devkit::{read_req, resp};
    use std::sync::{Arc, Mutex};
    use tokio::io::AsyncWriteExt;
    use tokio::net::TcpListener;

    const LOGIN: &str = "admin";
    const PASSWORD: &str = "correct horse";
    const NDW4: Scheme = Scheme::Ndw4 { iter: 2, memcost_kib: 64 };
    const CNONCE: &str = "MDEyMzQ1Njc4OWFiY2RlZg==";
    const SALT: &str = "ZmVkY2JhOTg3NjU0MzIxMA==";
    const OFFER: &str = "WWW-Authenticate: x-ndw4-interactive endpoint=\"/auth\" data=\"e30=\"\r\n";

    async fn fake(scheme: Scheme) -> FakeAuth {
        let seed = AuthSeed { challenge: || "CHALLENGE0123".to_owned(), salt: *b"fedcba9876543210", nonce: || *b"server-nonce-001" };
        FakeAuth::start(LOGIN, PASSWORD, scheme, seed).await
    }

    async fn check(at: SocketAddr, login: &str, password: &str, kdf: &Kdf) -> RouterVerdict {
        verify(at, login, Zeroizing::new(password.as_bytes().to_vec()), kdf).await
    }

    type Seen = Arc<Mutex<Vec<(String, Value)>>>;

    /// Роутер, отвечающий по списку: по ответу на запрос. Принятое — (голова в нижнем регистре, тело).
    async fn scripted(replies: Vec<String>) -> (SocketAddr, Seen) {
        let l = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let (at, seen) = (l.local_addr().unwrap(), Seen::default());
        let log = seen.clone();
        tokio::spawn(async move {
            for reply in replies {
                let (mut s, _) = l.accept().await.unwrap();
                let (head, body) = read_req(&mut s).await.unwrap();
                log.lock().unwrap().push((head, serde_json::from_slice(&body).unwrap_or(Value::Null)));
                s.write_all(reply.as_bytes()).await.unwrap();
            }
        });
        (at, seen)
    }

    fn denied(headers: &str) -> String {
        resp("401 Unauthorized", headers, "")
    }

    fn data(v: &Value) -> String {
        denied(&format!("X-NDM-Data: {}\r\n", Base64::encode_string(v.to_string().as_bytes())))
    }

    fn terms(iter: u32, memcost: u32) -> Value {
        json!({"salt": SALT, "nonce": "ours@0a1b%x", "iter": iter, "memcost": memcost})
    }

    // RF 7. Вектор посчитан вне крейта формулой `internal/auth/ndw4.go` (Go). Мутация: `;` → `,` между
    // частями сообщения → красный.
    #[tokio::test]
    async fn ndw4_reference_vector() {
        let t = Terms { salt: SALT.to_owned(), nonce: "c2VydmVyLW5vbmNlLTAwMQ==".to_owned(), iter: 2, memcost: 64 };
        let key = Kdf::new().argon2id(Zeroizing::new(PASSWORD.into()), *b"fedcba9876543210", t.iter, t.memcost).await.unwrap();
        let p = proofs(&key, LOGIN, CNONCE, &t);
        assert_eq!(p.proof, "zZCNIq9Q1fIRwBSUukSCEVr+E8FbJPwlciyDWZ81qttRdPMKnMQG2vEpmtqY8OeqzWOAJGT6bEQ6hPlIo8B2PQ==");
        assert_eq!(p.signature, "atLKVFW8IqY9rY9F+1cMGCwMytXmROzCSrIbHWopUKYtFeMWqoEcXdUjGEAYvkFvo+s0DfKAbq6qJdtkqYkULw==");
        assert_eq!(p.signature_proof, "2XfLp8N8BdHYT/e/UoBrrd1BYiU4SRljZvxfeNuLWdEKkRg+PGiMimIZAEK+ZSfeznoiR3Q7cEyc99MdwTrg2Q==");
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
    async fn router_ndw4_phase2_no_data_is_unavailable() {
        let a = fake(NDW4).await;
        a.set_mode(FakeMode::NoDataPhase2);
        assert!(matches!(check(a.addr(), LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Unavailable(_)));
        assert_eq!(a.requests(), 3);
    }

    // 5.2 объявляет обе схемы, а по x-ndw2 не впускает. Мутация: выбор по `X-NDM-Challenge` → красный.
    #[tokio::test]
    async fn router_prefers_ndw4_when_both_declared() {
        let a = fake(NDW4).await;
        assert_eq!(check(a.addr(), LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Ok);
        // Имя схемы — без учёта регистра и не по вхождению в чужое предложение.
        let ndw2 = "X-NDM-Realm: r\r\nX-NDM-Challenge: c\r\n";
        let (at, seen) = scripted(vec![denied(&format!("www-authenticate: X-NDW4-Interactive\r\n{ndw2}")), denied("")]).await;
        assert_eq!(check(at, LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Invalid);
        assert!(seen.lock().unwrap()[1].1["nonce"].is_string());
        let (at, seen) = scripted(vec![denied(&format!("www-authenticate: x-ndw2-interactive realm=\"x-ndw4-interactive\"\r\n{ndw2}")), denied("")]).await;
        assert_eq!(check(at, LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Invalid);
        assert!(seen.lock().unwrap()[1].1["password"].is_string());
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
            assert_eq!(seen[2].1["nonce"], "ours@0a1b%x", "nonce роутера — как пришёл");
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

    // Мутация: срок вдвое больше или на весь обмен без запроса → красный.
    #[tokio::test(start_paused = true)]
    async fn router_stall_bounded() {
        let a = fake(NDW4).await;
        a.set_mode(FakeMode::Stall);
        let t = tokio::time::Instant::now();
        assert!(matches!(check(a.addr(), LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Unavailable(_)));
        assert_eq!((t.elapsed(), a.requests()), (ROUTER_BOUND, 1));
    }

    // Мутация: не-JSON как пустые данные → `Invalid`, красный.
    #[tokio::test]
    async fn router_garbage_is_unavailable() {
        let a = fake(NDW4).await;
        a.set_mode(FakeMode::Garbage);
        assert!(matches!(check(a.addr(), LOGIN, PASSWORD, &Kdf::new()).await, RouterVerdict::Unavailable(_)));
        assert_eq!(a.requests(), 2);
        let ours = |r: &str| vec![denied(OFFER), r.to_owned()];
        for replies in [
            vec![resp("503 Service Unavailable", "", "")],
            vec![resp("302 Found", "Location: https://x/\r\n", "")],
            // Ни одной схемы.
            vec![denied("")],
            vec![denied("X-NDM-Realm: r\r\n")],
            vec!["не HTTP\r\n\r\n".to_owned()],
            ours(&denied("X-NDM-Data: %%%\r\n")),
            ours(&resp("403 Forbidden", "", "")),
            // Успех без доказательства — не успех.
            ours(&resp("200 OK", "", "")),
            vec![denied("X-NDM-Realm: r\r\nX-NDM-Challenge: c\r\n"), resp("500 Internal Server Error", "", "")],
            vec![denied(OFFER), data(&terms(1, 8)), resp("200 OK", "", "")],
            vec![denied(OFFER), data(&terms(1, 8)), data(&json!({}))],
        ] {
            let n = replies.len();
            let (at, seen) = scripted(replies.clone()).await;
            let got = check(at, LOGIN, PASSWORD, &Kdf::new()).await;
            assert!(matches!(got, RouterVerdict::Unavailable(_)), "{replies:?}: {got:?}");
            assert_eq!(seen.lock().unwrap().len(), n, "{replies:?}");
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
