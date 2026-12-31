use awgm_devkit::within;
use awgm_proto::testkit::Recorded;
use serde_json::{Value, json};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::sync::mpsc::UnboundedReceiver;

use super::*;
use crate::api::IMPORT_PATH;
use crate::instance::tests::AUTHOR;
use crate::module::tests::{Stand, finish, pin, tunnel};

/// Полный пример автора, §4.
const LINK: &str = "phobos://W0ludGVyZmFjZV0KUHJpdmF0ZUtleSA9IE1Ccm5ab1RkeVQvTFI0WHBCN3RFbFN4eVZUUWRYRncwdHZWSk9NU0wvR0k9CkFkZHJlc3MgPSAxMC44LjAuNC8zMiwgZmRjYzphZDk0OmJhY2Y6NjFhNDo6Y2FmZTo0LzEyOApNVFUgPSAxNDIwCkROUyA9IDguOC44LjgsIDIwMDE6NDg2MDo0ODYwOjo4ODg4CgpbUGVlcl0KUHVibGljS2V5ID0gZy9HNHkyWGtUWTVtUExNWVlYWENhcnZ5eFVTSFV6TTF2cElZUkh3d0ZUND0KUHJlc2hhcmVkS2V5ID0gbDVURldNM3RJUjBEazg3dVBFblZrcXFsNExta2NQb2VXbU9LWktmeWVmWT0KQWxsb3dlZElQcyA9IDAuMC4wLjAvMCwgOjovMApQZXJzaXN0ZW50S2VlcGFsaXZlID0gMApFbmRwb2ludCA9IDEyNy4wLjAuMToxMzI1NQoKW2luc3RhbmNlXQpzb3VyY2UtaWYgPSAxMjcuMC4wLjEKc291cmNlLWxwb3J0ID0gMTMyNTUKdGFyZ2V0ID0gMTMwLjQ5LjE4NS4xMzY6NTE4MjQKa2V5ID0gWFIwTkVmOE1oR0FHY0NwYwptYXNraW5nID0gU1RVTgp2ZXJib3NlID0gSU5GTwppZGxlLXRpbWVvdXQgPSAzMDAKbWF4LWR1bW15ID0gNDU#Mobil-phone";

/// Секреты примера: ни в ответе, ни в журнале их нет.
const SECRETS: [&str; 4] = ["XR0NEf8MhGAGcCpc", "MBrnZoTdyT", "l5TFWM3tIR0Dk87uPEnVkqql4LmkcPoeWmOKZKfyefY", "W0ludGVy"];

const ID: &str = "t-cccccc";

async fn stand(name: &str) -> Stand {
    let h = Stand::new(name).await;
    h.rig.fake.rule("POST", "/tunnels", 201, json!({"id": ID}));
    h.rig.fake.rule("GET", &format!("/tunnels/{ID}"), 200, tunnel(ID, false));
    h
}

/// Тела `POST /tunnels`, в порядке приёма.
fn posts(h: &Stand) -> Vec<Value> {
    h.rig.fake.requests().into_iter().filter(|r| r.method == "POST" && r.path == "/tunnels").map(|r| r.body).collect()
}

async fn import(h: &Stand, body: Value) -> (u16, Value) {
    h.rig.call("POST", IMPORT_PATH, &body.to_string()).await
}

fn published(h: &Stand) -> UnboundedReceiver<Recorded> {
    h.rig.hits_where("POST", "/events", |r| r.body["reason"] == "import")
}

fn conf(endpoint: &str) -> String {
    format!(
        "[Interface]\nPrivateKey = MBrnZoTdyT/LR4XpB7tElSxyVTQdXFw0tvVJOMSL/GI=\nAddress = 10.8.0.4/32, fdcc:ad94:bacf:61a4::cafe:4/128\nMTU = 1408\nDNS = 8.8.8.8, 2001:4860:4860::8888\n\
         [Peer]\nEndpoint = {endpoint}\nPublicKey = g/G4y2XkTY5mPLMYYXXCarvyxUSHUzM1vpIYRHwwFT4=\nPresharedKey = l5TFWM3tIR0Dk87uPEnVkqql4LmkcPoeWmOKZKfyefY=\nAllowedIPs = 0.0.0.0/0, ::/0\nPersistentKeepalive = 0\n"
    )
}

// B12, B26, B3, B65. Мутации: `[instance]` или прежний `Endpoint` в `conf`; не `nativewg`, не `wan: auto`;
// параметры не записаны; движок не заказан; ключ в ответе или журнале → красный.
#[tokio::test]
async fn phobos_b26_author_link_makes_one_tunnel_and_keeps_the_params() {
    let mut h = stand("imp26").await;
    let _fetch = h.fetch(&[0]);
    let mut done = h.finished();
    let mut listed = published(&h);
    let m = h.started(pin()).await;
    awgm_proto::log::take_lines();
    let (status, body) = import(&h, json!({"text": LINK})).await;
    assert_eq!((status, &body), (201, &json!({"id": ID, "ignored": []})));
    assert_eq!(
        posts(&h),
        [json!({"name": "Mobil-phone", "backend": "nativewg", "defaultRoute": false, "wan": "auto", "enabled": true, "relayPort": 13255, "conf": conf("130.49.185.136:51824")})]
    );
    assert_eq!(h.saved(ID), json!({"key": "XR0NEf8MhGAGcCpc", "masking": "STUN", "idleTimeout": 300, "maxDummy": 45}));
    finish(&mut done).await;
    finish(&mut listed).await;
    assert_eq!(h.rig.events().iter().filter(|e| e["reason"] == "import").map(|e| e["resource"].clone()).collect::<Vec<_>>(), [json!("phobos.state")]);
    let seen = format!("{body} {:?}", awgm_proto::log::take_lines());
    assert!(seen.contains("t-cccccc: маскировка STUN, MTU снижен с 1420 до 1408"), "{seen}");
    assert!(SECRETS.iter().all(|s| !seen.contains(s)), "{seen}");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B14. Мутации: схема с учётом регистра; `=` в конце — отказ; чужой алфавит или пустое тело принято → красный.
#[tokio::test]
async fn phobos_b14_link_forms() {
    let h = stand("imp14").await;
    let m = h.started(pin()).await;
    let body = &LINK["phobos://".len()..LINK.find('#').unwrap()];
    for good in [format!("PHOBOS://{body}="), format!("  phobos://{body}\n")] {
        let (status, answer) = import(&h, json!({"text": good})).await;
        assert_eq!(status, 201, "{answer}");
    }
    let before = posts(&h).len();
    for bad in [format!("phobos://v2.{body}"), "phobos://".into(), "phobos://#n".into(), format!("phobos://{body}+"), format!("phobos://{body}%3D"), "phobos://!!!".into()] {
        let (status, answer) = import(&h, json!({"text": bad})).await;
        assert_eq!((status, answer["code"].as_str()), (400, Some("phobos.link_invalid")), "{bad} {answer}");
    }
    // Не UTF-8 в теле — это не повреждённая ссылка, а негодный текст (B13).
    let (status, answer) = import(&h, json!({"text": "phobos://_w"})).await;
    assert_eq!((status, answer["code"].as_str()), (400, Some("phobos.config_invalid")), "{answer}");
    let long = format!("phobos://{}", "A".repeat(crate::link::LINK_MAX));
    let (status, answer) = import(&h, json!({"text": long})).await;
    assert_eq!((status, answer["code"].as_str()), (400, Some("phobos.link_invalid")), "{answer}");
    assert_eq!(posts(&h).len(), before);
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B15. Мутации: не декодировать `%20`; оставить управляющие; `none` как имя; резать по байту; имя со страницы
// не важнее → красный.
#[test]
fn phobos_b15_tunnel_name() {
    let link = |fragment: &str| format!("{}{fragment}", &LINK[..LINK.find('#').unwrap()]);
    let name = |text: &str, page: Option<&str>| read(text, page).ok().unwrap().1;
    assert_eq!(name(&link("#Mobil%20phone"), None), "Mobil phone");
    assert_eq!(name(&link("#a%01%0Ab"), None), "ab");
    for empty in ["", "#", "#none", "#%20"] {
        assert_eq!(name(&link(empty), None), "PhobosWG", "{empty:?}");
    }
    assert_eq!(name(&link("#x"), Some("  Моё\u{7} имя ")), "Моё имя");
    assert_eq!(name(&link("#x"), Some("")), "x");
    assert_eq!(name(AUTHOR, None), "PhobosWG");
    let long = "я".repeat(200);
    assert_eq!(name(AUTHOR, Some(&long)), "я".repeat(128));
}

// B25, B65. Мутации: проверка после запроса к ядру; в отказе значение поля или кусок ссылки; запись в файл
// данных при отказе → красный.
#[tokio::test]
async fn phobos_b25_refusals_reach_neither_the_core_nor_the_data_file() {
    let h = stand("imp25").await;
    let m = h.started(pin()).await;
    awgm_proto::log::take_lines();
    let bad = [
        json!({"text": AUTHOR.replace("target = 130.49.185.136:51824", "target = 127.0.0.1:1")}),
        json!({"text": AUTHOR.replace("masking = STUN", "masking = XR0NEf8MhGAGcCpc")}),
        json!({"text": AUTHOR.replace("key = XR0NEf8MhGAGcCpc", "key = none")}),
        json!({"text": AUTHOR.replace("MTU = 1420", "Jc = 4")}),
        json!({"text": format!("{AUTHOR}[socks5]\nlogin = XR0NEf8MhGAGcCpc\n")}),
        json!({"text": format!("phobos://v2.{}", &LINK["phobos://".len()..])}),
        json!({"text": "XR0NEf8MhGAGcCpc"}),
        json!({"text": AUTHOR, "XR0NEf8MhGAGcCpc": 1}),
        json!({"text": 5}),
        json!({}),
    ];
    for request in bad {
        let (status, answer) = import(&h, request.clone()).await;
        assert_eq!(status, 400, "{request} {answer}");
        let answer = answer.to_string();
        assert!(SECRETS.iter().all(|s| !answer.contains(s)), "{answer}");
    }
    assert_eq!(posts(&h), Vec::<Value>::new());
    assert_eq!(h.saved(ID), Value::Null);
    assert!(!format!("{:?}", awgm_proto::log::take_lines()).contains("XR0NEf8MhGAGcCpc"));
    // Поле названо в `details`.
    let (_, answer) = import(&h, json!({"text": AUTHOR.replace("masking = STUN", "masking = TLS")})).await;
    assert_eq!((answer["code"].as_str(), answer["details"]["field"].as_str()), (Some("phobos.config_invalid"), Some("masking")), "{answer}");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

fn relay(id: &str, port: u16) -> Value {
    let mut t = tunnel(id, true);
    t["relayPort"] = json!(port);
    t
}

fn ports(h: &Stand) -> Vec<u64> {
    posts(h).iter().map(|p| p["relayPort"].as_u64().unwrap()).collect()
}

// B27. Мутации: взять занятый `source-lport`; свободный не с 13255 или не младший; не смотреть список → красный.
#[tokio::test]
async fn phobos_b27_relay_port_is_the_wanted_one_or_the_lowest_free() {
    let h = stand("imp27a").await;
    let list = json!([relay("t-aaaaaa", 13255), relay("t-bbbbbb", 13256), relay("t-dddddd", 13258)]);
    h.rig.fake.rule("GET", "/tunnels", 200, list);
    let m = h.started(pin()).await;
    for text in [AUTHOR.to_owned(), AUTHOR.replace("source-lport = 13255", "source-lport = 20000"), AUTHOR.replace("source-lport = 13255\n", "")] {
        assert_eq!(import(&h, json!({"text": text})).await.0, 201);
    }
    assert_eq!(ports(&h), [13257, 20000, 13257]);
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B27. Мутации: повторить тот же порт; повторов больше одного; повторять при другом отказе → красный.
#[tokio::test]
async fn phobos_b27_busy_port_takes_the_next_once() {
    let h = stand("imp27b").await;
    let conflict = json!({"code": "conflict", "message": "relayPort занят"});
    h.rig.fake.rule("POST", "/tunnels", 409, conflict.clone());
    let fake = h.rig.fake.clone();
    let n = std::sync::atomic::AtomicUsize::new(0);
    h.rig.fake.on("POST", "/tunnels", move |_| {
        // Первые два запроса — занято, третий — создан.
        if n.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 1 {
            fake.rule("POST", "/tunnels", 201, json!({"id": ID}));
        }
    });
    let m = h.started(pin()).await;
    let (status, answer) = import(&h, json!({"text": AUTHOR})).await;
    assert_eq!(status, 201, "{answer}");
    assert_eq!(ports(&h), [13255, 13256]);
    h.rig.fake.rule("POST", "/tunnels", 409, conflict);
    let (status, answer) = import(&h, json!({"text": AUTHOR})).await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("conflict")), "{answer}");
    assert_eq!(ports(&h)[2..], [13255, 13256]);
    for (status, code) in [(400, "invalid_body"), (403, "not_owned"), (409, "unavailable")] {
        h.rig.fake.rule("POST", "/tunnels", status, json!({"code": code, "message": "отказ ядра"}));
        let before = ports(&h).len();
        let (got, answer) = import(&h, json!({"text": AUTHOR})).await;
        assert_eq!((got, answer["code"].as_str(), answer["message"].as_str()), (status, Some(code), Some("отказ ядра")));
        assert_eq!(ports(&h).len(), before + 1, "{code}");
    }
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B28. Мутации: параметры записать до ответа ядра; отказ ядра заменить своим → красный.
#[tokio::test]
async fn phobos_b28_core_refusal_saves_nothing() {
    let mut h = stand("imp28").await;
    let fetch = h.fetch(&[0]);
    h.rig.fake.rule("POST", "/tunnels", 400, json!({"code": "invalid_body", "message": "нет Address в [Interface]"}));
    let m = h.started(pin()).await;
    let (status, answer) = import(&h, json!({"text": AUTHOR})).await;
    assert_eq!((status, answer["message"].as_str()), (400, Some("нет Address в [Interface]")), "{answer}");
    assert_eq!(h.saved(ID), Value::Null);
    // Заказ загрузки виден в состоянии сразу, раньше запуска загрузчика.
    assert_eq!(h.rig.call("GET", crate::api::STATE_PATH, "").await.1["engine"]["state"], "missing");
    assert_eq!(fetch.calls(), Vec::<Value>::new());
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B70: страницу закрыли, пока ядро создаёт туннель, — параметры всё равно записаны. Мутация: создавать прямо в
// запросе, без `whole` → запись брошена вместе с соединением, срок вышел, красный.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phobos_b70_abandoned_import_still_saves_the_params() {
    let h = stand("imp70").await;
    let (arrived, mut at_core) = tokio::sync::mpsc::unbounded_channel();
    let (release, held) = std::sync::mpsc::channel::<()>();
    let held = std::sync::Mutex::new(held);
    // Ответ ядра задержан, пока соединение не брошено.
    h.rig.fake.on("POST", "/tunnels", move |_| {
        let _ = arrived.send(());
        let _ = tokio::task::block_in_place(|| held.lock().unwrap().recv());
    });
    let mut listed = published(&h);
    let m = h.started(pin()).await;
    let body = json!({"text": AUTHOR}).to_string();
    let mut client = tokio::net::UnixStream::connect(h.rig.sock()).await.unwrap();
    let head = format!(
        "POST {IMPORT_PATH} HTTP/1.1\r\nhost: localhost\r\n{}: {}\r\ncontent-length: {}\r\n\r\n",
        awgm_proto::HEADER_CORE_VERSION,
        awgm_proto::VERSION,
        body.len()
    );
    client.write_all(format!("{head}{body}").as_bytes()).await.unwrap();
    within("запрос у ядра", at_core.recv()).await.unwrap();
    client.shutdown().await.unwrap();
    // Модуль увидел уход и закрыл соединение — ответа в нём нет.
    let mut answer = Vec::new();
    within("соединение закрыто", client.read_to_end(&mut answer)).await.unwrap();
    assert!(answer.is_empty(), "{}", String::from_utf8_lossy(&answer));
    release.send(()).unwrap();
    finish(&mut listed).await;
    assert_eq!(h.saved(ID)["key"], "XR0NEf8MhGAGcCpc");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
