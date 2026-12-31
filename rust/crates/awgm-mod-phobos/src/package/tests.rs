use std::os::unix::fs::PermissionsExt;

use awgm_devkit::fetch::{FakeReply, FetchServer};
use awgm_devkit::within;
use serde_json::{Value, json};

use crate::api::IMPORT_PATH;
use crate::instance::tests::AUTHOR;
use crate::module::tests::{Stand, pin, tunnel};

const TOKEN: &str = "0123456789abcdef0123456789abcdef";
const ID: &str = "t-cccccc";
const SHA: &str = "abababababababababababababababababababababababababababababababab";

fn link() -> String {
    format!("https://panel.example:51821/api/install/{TOKEN}")
}

/// Два текста пакета из примера автора: клиентский `.conf` и секция `[instance]`.
fn package() -> String {
    let (client, instance) = AUTHOR.split_once("[instance]").unwrap();
    json!({"name": "phobos-home", "client": client, "instance": format!("[instance]{instance}")}).to_string()
}

fn ok() -> FakeReply {
    FakeReply { code: 0, stdout: format!("{}\n", package()), stderr: String::new() }
}

struct Panel {
    h: Stand,
    fetch: FetchServer,
}

/// Поддельный загрузчик с ответом по запросу; `argv` пишет, с чем его запустили.
async fn panel(name: &str, reply: impl Fn(&Value) -> FakeReply + Send + 'static) -> Panel {
    let mut h = Stand::new(name).await;
    h.rig.fake.rule("POST", "/tunnels", 201, json!({"id": ID}));
    h.rig.fake.rule("GET", &format!("/tunnels/{ID}"), 200, tunnel(ID, false));
    // Движок есть на месте: загрузчик зовут только за пакетом.
    std::fs::create_dir_all(h.rig.d.join("engine")).unwrap();
    std::fs::write(h.rig.d.join("engine/wg-obfuscator-9.9"), "новый движок").unwrap();
    let fetch = FetchServer::install_replies(&mut h.rig, reply);
    let wrapper = h.rig.d.script("argv", &format!("echo \"$@\" >> '{}'; exec '{}'", h.rig.d.join("argv.log").display(), fetch.script.display()));
    std::fs::set_permissions(&wrapper, std::fs::Permissions::from_mode(0o755)).unwrap();
    h.rig.env.insert(awgm_proto::env::FETCH, wrapper.to_string_lossy().into_owned());
    Panel { h, fetch }
}

async fn import(p: &Panel, body: Value) -> (u16, Value) {
    p.h.rig.call("POST", IMPORT_PATH, &body.to_string()).await
}

fn posts(p: &Panel) -> Vec<Value> {
    p.h.rig.fake.requests().into_iter().filter(|r| r.method == "POST" && r.path == "/tunnels").map(|r| r.body).collect()
}

fn argv(p: &Panel) -> String {
    std::fs::read_to_string(p.h.rig.d.join("argv.log")).unwrap_or_default()
}

// B30, B33, B38. Мутации: другой запрос из команды; `pin` из ниоткуда; склеить только `.conf`; имя не из
// пакета; токен в argv или журнале → красный.
#[tokio::test]
async fn phobos_b33_package_goes_the_same_way_as_conf() {
    let p = panel("pkg33", |_| ok()).await;
    let m = p.h.started(pin()).await;
    awgm_proto::log::take_lines();
    for text in [format!("curl -ksL {} | sh", link()), link()] {
        let (status, answer) = import(&p, json!({"installLink": text})).await;
        assert_eq!((status, &answer), (201, &json!({"id": ID, "ignored": []})));
    }
    let want = json!({"host": "panel.example", "port": 51821, "token": TOKEN});
    assert_eq!(p.fetch.calls(), [want.clone(), want]);
    assert_eq!(argv(&p), "phobos-package\nphobos-package\n");
    let sent = posts(&p);
    assert_eq!((sent[0]["name"].as_str(), sent[0]["relayPort"].as_u64()), (Some("home"), Some(13255)));
    assert!(sent[0]["conf"].as_str().unwrap().contains("Endpoint = 130.49.185.136:51824\n"));
    let data: Value = serde_json::from_slice(&std::fs::read(p.h.rig.data()).unwrap()).unwrap();
    assert_eq!(data["tunnels"][ID]["key"], "XR0NEf8MhGAGcCpc");
    let log = awgm_proto::log::take_lines();
    assert!(log.iter().any(|l| l.ends_with("импорт по ссылке установки с panel.example")), "{log:?}");
    assert!(!format!("{log:?}").contains(TOKEN), "{log:?}");
    let (_, answer) = import(&p, json!({"installLink": link(), "name": "Дом"})).await;
    assert_eq!(posts(&p)[2]["name"], "Дом", "{answer}");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B31, B32. Мутация: загрузчик запущен раньше проверки адреса → красный.
#[tokio::test]
async fn phobos_b31_refused_address_does_not_start_the_downloader() {
    let p = panel("pkg31", |_| ok()).await;
    let m = p.h.started(pin()).await;
    for (text, code) in [
        (format!("http://panel.example/api/install/{TOKEN}"), "phobos.link_http"),
        (format!("{} {}", link(), link()), "phobos.link_invalid"),
        (format!("https://u@panel.example/api/install/{TOKEN}"), "phobos.link_invalid"),
        (format!("https://panel.example/api/install/{}", &TOKEN[1..]), "phobos.link_invalid"),
        (format!("https://panel.example/api/install/{TOKEN}a"), "phobos.link_invalid"),
    ] {
        let (status, answer) = import(&p, json!({"installLink": text})).await;
        assert_eq!((status, answer["code"].as_str()), (400, Some(code)), "{text} {answer}");
        assert!(!answer.to_string().contains(&TOKEN[1..]), "{answer}");
    }
    assert_eq!(p.fetch.calls(), Vec::<Value>::new());
    // `text` и `installLink` вместе, `pin` без ссылки — не годятся.
    for body in [json!({"text": AUTHOR, "installLink": link()}), json!({"text": AUTHOR, "pin": SHA})] {
        assert_eq!(import(&p, body.clone()).await.0, 400, "{body}");
    }
    assert_eq!(posts(&p), Vec::<Value>::new());
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B34, B35. Мутации: без `details`; туннель или запись до согласия; `pin` не тот, что прислан → красный.
#[tokio::test]
async fn phobos_b34_certificate_waits_for_consent_and_pin_goes_as_is() {
    let refusal = json!({"reason": "unknown_issuer", "sha256": SHA}).to_string();
    let p = panel("pkg34", move |req| match req.get("pin") {
        None => FakeReply { code: 14, stdout: format!("{refusal}\n"), stderr: format!("panel.example: {TOKEN}\n") },
        Some(_) => ok(),
    })
    .await;
    let m = p.h.started(pin()).await;
    awgm_proto::log::take_lines();
    let (status, answer) = import(&p, json!({"installLink": link()})).await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("phobos.cert_unverified")), "{answer}");
    assert_eq!(answer["details"], json!({"host": "panel.example", "port": 51821, "reason": "unknown_issuer", "sha256": SHA}));
    assert_eq!(posts(&p), Vec::<Value>::new());
    assert!(std::fs::read(p.h.rig.data()).map_or(true, |b| !String::from_utf8_lossy(&b).contains(ID)));
    let log = format!("{:?}", awgm_proto::log::take_lines());
    assert!(!log.contains(TOKEN) && log.contains("не получен, код 14: panel.example: ***"), "{log}");
    assert!(!answer.to_string().contains(TOKEN), "{answer}");
    // Отпечаток, которого загрузчик не называл, уходит как есть: решает он.
    let other = "cd".repeat(32);
    let (status, answer) = import(&p, json!({"installLink": link(), "pin": other})).await;
    assert_eq!(status, 201, "{answer}");
    assert_eq!(p.fetch.calls().last().unwrap()["pin"], other.as_str());
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B36. Мутации: перепутать коды; сертификат без причины — 409 → красный.
#[tokio::test]
async fn phobos_b36_downloader_codes_become_answers() {
    static CODE: std::sync::atomic::AtomicU8 = std::sync::atomic::AtomicU8::new(0);
    let p = panel("pkg36", |_| FakeReply::refused(CODE.load(std::sync::atomic::Ordering::SeqCst), "отказ")).await;
    let m = p.h.started(pin()).await;
    for (exit, status, code) in [
        (10, 502, "phobos.panel_unreachable"),
        (12, 400, "phobos.package_invalid"),
        (15, 400, "phobos.link_internal"),
        (16, 400, "phobos.socks5_unsupported"),
        (17, 410, "phobos.link_expired"),
        (14, 502, "phobos.panel_unreachable"),
        (1, 502, "phobos.panel_unreachable"),
        (2, 502, "phobos.panel_unreachable"),
    ] {
        CODE.store(exit, std::sync::atomic::Ordering::SeqCst);
        let (got, answer) = import(&p, json!({"installLink": link()})).await;
        assert_eq!((got, answer["code"].as_str()), (status, Some(code)), "{exit} {answer}");
    }
    assert_eq!(posts(&p), Vec::<Value>::new());
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B33: тексты пакета проходят те же проверки. Мутация: создавать из пакета в обход разбора → красный.
#[tokio::test]
async fn phobos_b33_bad_package_texts_are_refused_like_conf() {
    let bad = json!({"name": "phobos-a", "client": AUTHOR.split_once("[instance]").unwrap().0, "instance": "[instance]\ntarget = h.example:1\nkey = none\n"});
    let p = panel("pkg33bad", move |_| FakeReply { code: 0, stdout: format!("{bad}\n"), stderr: String::new() }).await;
    let m = p.h.started(pin()).await;
    let (status, answer) = import(&p, json!({"installLink": link()})).await;
    assert_eq!((status, answer["code"].as_str(), answer["details"]["field"].as_str()), (400, Some("phobos.config_invalid"), Some("key")), "{answer}");
    assert_eq!(posts(&p), Vec::<Value>::new());
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B11, B69: идёт загрузка движка — отказ и туннель по ссылке всё равно приходят сразу. Мутация: общий замок
// загрузчика с движком → срок вышел, красный.
#[tokio::test]
async fn phobos_b69_link_import_does_not_wait_for_the_engine_download() {
    let p = panel("pkg69", |req| if req["token"] == TOKEN { ok() } else { FakeReply::refused(17, "нет") }).await;
    let mut h = p.h;
    std::fs::remove_file(h.rig.d.join("engine/wg-obfuscator-9.9")).unwrap();
    // Движок качается без конца; пакет — через поддельный загрузчик.
    let wrapper = h.rig.d.script(
        "hang",
        &format!("[ \"$1\" = file ] && {{ cat >/dev/null; echo 'download 1 6'; exec sleep 1000; }}; exec '{}' \"$@\"", p.fetch.script.display()),
    );
    h.rig.env.insert(awgm_proto::env::FETCH, wrapper.to_string_lossy().into_owned());
    let mut step = h.rig.hits_where("POST", "/events", |r| r.body["stream"] == "phobos.download");
    let m = h.started(pin()).await;
    assert_eq!(h.rig.call("POST", crate::api::DOWNLOAD_PATH, "").await.0, 202);
    within("загрузка движка идёт", step.recv()).await.unwrap();
    let gone = json!({"installLink": format!("https://panel.example/api/install/{}", "f".repeat(32))}).to_string();
    let (status, answer) = within("отказ", h.rig.call("POST", IMPORT_PATH, &gone)).await;
    assert_eq!((status, answer["code"].as_str()), (410, Some("phobos.link_expired")), "{answer}");
    let (status, answer) = within("импорт", h.rig.call("POST", IMPORT_PATH, &json!({"installLink": link()}).to_string())).await;
    assert_eq!(status, 201, "{answer}");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B69: два импорта разом — два туннеля, у каждого свои параметры и свой порт. Мутация: не повторять создание на
// 409 → второму отказ, красный.
#[tokio::test]
async fn phobos_b69_two_imports_at_once_do_not_mix() {
    let other = "e".repeat(32);
    let p = panel("pkg69two", |req| {
        let name = if req["token"] == TOKEN { "a" } else { "b" };
        let instance = format!("[instance]\ntarget = h.example:1\nkey = ключ-{name}\n");
        let client = AUTHOR.split_once("[instance]").unwrap().0;
        let body = json!({"name": format!("phobos-{name}"), "client": client, "instance": instance});
        FakeReply { code: 0, stdout: format!("{body}\n"), stderr: String::new() }
    })
    .await;
    // Созданное ядро отдаёт: параметры неизвестного ему туннеля модуль стёр бы.
    for id in ["t-aaaaaa", "t-bbbbbb"] {
        p.h.rig.fake.rule("GET", &format!("/tunnels/{id}"), 200, tunnel(id, false));
    }
    // Ядро: занятый порт — 409, номер туннеля — по имени.
    let (fake, taken) = (p.h.rig.fake.clone(), std::sync::Mutex::new(Vec::new()));
    p.h.rig.fake.on("POST", "/tunnels", move |r| {
        let mut taken = taken.lock().unwrap();
        if taken.contains(&r.body["relayPort"]) {
            return fake.rule("POST", "/tunnels", 409, json!({"code": "conflict", "message": "порт занят"}));
        }
        taken.push(r.body["relayPort"].clone());
        let id = if r.body["name"] == "a" { "t-aaaaaa" } else { "t-bbbbbb" };
        fake.rule("POST", "/tunnels", 201, json!({"id": id}));
    });
    let m = p.h.started(pin()).await;
    let second = json!({"installLink": format!("https://panel.example/api/install/{other}")});
    let (a, b) = tokio::join!(import(&p, json!({"installLink": link()})), import(&p, second));
    assert_eq!((a.0, a.1["id"].as_str(), b.0, b.1["id"].as_str()), (201, Some("t-aaaaaa"), 201, Some("t-bbbbbb")), "{a:?} {b:?}");
    assert_eq!((p.h.saved("t-aaaaaa")["key"].as_str(), p.h.saved("t-bbbbbb")["key"].as_str()), (Some("ключ-a"), Some("ключ-b")));
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
