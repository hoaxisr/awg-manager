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
