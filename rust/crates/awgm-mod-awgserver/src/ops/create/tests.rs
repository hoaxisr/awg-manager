//! Создание через ручку модуля: порядок запросов, запись, откат.

use awgm_proto::log::take_lines;
use serde_json::{Value, json};

use crate::api::SERVERS_PATH;
use crate::fixtures::{iface, ours, owned, server};
use crate::module::run;
use crate::testrig::Keenetic;

fn body(mode: &str) -> Value {
    json!({"name": " Дача ", "mode": mode, "address": "10.10.0.1", "prefix": 24, "port": 51821})
}

async fn post(h: &Keenetic, body: &Value) -> (u16, Value) {
    h.rig.call("POST", SERVERS_PATH, &body.to_string()).await
}

/// Ключи, ушедшие на роутер: закрытый и защиты заголовков (есть у 3.1).
fn keys(h: &Keenetic) -> Vec<String> {
    let all = h.rig.fake.requests();
    let cmds = all.iter().filter_map(|r| r.body["cmds"].as_array()).flatten();
    let wireguard = cmds.filter_map(|c| c["interface"].as_object()?.values().next()).map(|i| &i["wireguard"]);
    wireguard.flat_map(|w| [&w["private-key"], &w["asc"]["header-protection-key"]]).filter_map(Value::as_str).map(str::to_owned).collect()
}

fn no_keys(h: &Keenetic, count: usize, texts: &[String]) {
    let keys = keys(h);
    assert_eq!(keys.len(), count);
    for text in texts {
        assert!(keys.iter().all(|k| !text.contains(k.as_str())), "ключ в тексте: {text}");
    }
}

// B8, B2, B7: точный порядок запросов, настройки одним батчем, запись — как у роутера. Мутации: любой шаг
// пропущен или переставлен; настройки разными батчами; имя Linux выведено из имени NDMS; ключ в ответе или
// журнале; `server` без обрезки имени: красный.
#[tokio::test]
async fn create_b8_order_and_record() {
    let h = Keenetic::new("create", vec![]).await;
    let m = h.rig.started(run).await;
    take_lines();
    let before = h.rig.requests().len();
    let (status, answer) = post(&h, &body("3.1")).await;
    assert_eq!(status, 201, "{answer}");
    let id = answer["id"].as_str().unwrap();
    assert!(id.len() == 10 && id.starts_with("s-"), "{id}");
    assert_eq!(answer, json!({"id": id}));
    assert_eq!(
        h.rig.requests()[before..],
        [
            "GET /ndms/interfaces",
            "GET /ndms/rci/show/ip/route",
            "GET /ndms/rci/ip/route",
            "POST /ndms/interfaces",
            "POST /ndms/write",
            "POST /ndms/write",
            "POST /ndms/write",
            "GET /ndms/rci/show/rc/interface/Wireguard0",
            "POST /events",
        ]
    );
    let requests = h.rig.fake.requests();
    assert_eq!(requests[before].query, "fresh=true");
    let bodies: Vec<&Value> = requests[before..].iter().filter(|r| r.path.starts_with("/ndms/") && r.method == "POST").map(|r| &r.body).collect();
    assert_eq!(bodies[0], &json!({"class": "Wireguard", "ownId": id, "description": "Дача"}));
    let file = h.file();
    let record = &file["servers"][0];
    let asc = awgm_proto::asc::body(&crate::fixtures::parse(record["asc"].clone())).unwrap();
    let own = |settings: Value| json!({"interface": {"Wireguard0": settings}});
    let settings = [
        json!({"security-level": {"private": true}}),
        json!({"wireguard": {"listen-port": {"port": 51821}}}),
        json!({"ip": {"address": {"address": "10.10.0.1", "mask": "255.255.255.0"}}}),
        json!({"ip": {"mtu": 1376, "tcp": {"adjust-mss": {"pmtu": true}}}}),
        json!({"wireguard": {"private-key": record["privateKey"]}}),
        json!({"wireguard": {"asc": asc}}),
    ];
    assert_eq!(bodies[1]["cmds"], json!(settings.map(own)));
    assert_eq!(bodies[2]["cmds"], json!([{"ip": {"nat": {"interface": "Wireguard0"}}}]));
    assert_eq!(bodies[3]["cmds"], json!([own(json!({"up": true}))]));

    assert_eq!(file["owned"], json!({id: owned("Wireguard0", "nwg1")}));
    let kept = ["id", "name", "mode", "port", "mtu", "nat", "dns", "peers"].map(|f| record[f].clone());
    assert_eq!(json!(kept), json!([id, "Дача", "3.1", 51821, 1376, "full", [], []]));
    assert_eq!(h.rig.events().last().unwrap(), &json!({"resource": "awgserver.servers", "reason": "created"}));
    let mut texts = take_lines();
    texts.push(answer.to_string());
    no_keys(&h, 2, &texts);
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

/// Отказ на шаге `step`: статус, интерфейс снят, файла нет, ключей ни в ответе, ни в журнале нет.
async fn rolls_back(h: &Keenetic, step: &str, want: u16) -> Value {
    take_lines();
    let (status, answer) = post(h, &body("3.1")).await;
    assert_eq!((status, answer["details"]["step"].as_str()), (want, Some(step)), "{answer}");
    let writes = h.writes();
    assert_eq!(writes.last().unwrap(), "DELETE /ndms/interfaces/Wireguard0", "{writes:?}");
    assert!(h.stand().ifaces.is_empty());
    assert_eq!(h.file(), Value::Null);
    let mut texts = take_lines();
    texts.push(answer.to_string());
    no_keys(h, 2, &texts);
    answer
}

// B8, B5, B7: отказ любого шага после создания снимает интерфейс и называет шаг; NDMS цитирует ключ — модуль
// нет. Мутации: без `discard`; шаг не назван; ключ не вычищен из текста или `details`: красный.
#[tokio::test]
async fn create_b8_rolls_back_on_any_step() {
    let steps = [
        ("listen-port", "settings", 502),
        (r#""nat":{"interface""#, "nat", 502),
        (r#""up":true"#, "up", 504),
        ("show/rc/interface", "asc", 502),
    ];
    for (part, step, status) in steps {
        let h = Keenetic::new("rollback", vec![]).await;
        let m = h.rig.started(run).await;
        h.stand().refuse = Some((part, status));
        rolls_back(&h, step, status).await;
        assert_eq!(m.stop().await, awgm_proto::exit::OK);
    }
}

// B12: маскировка молча не применилась — сервера нет. Мутация: сверка пропущена → 201, красный.
#[tokio::test]
async fn create_b12_refuses_when_asc_is_not_applied() {
    let h = Keenetic::new("asc", vec![]).await;
    let m = h.rig.started(run).await;
    h.stand().deaf_to_asc = true;
    assert_eq!(rolls_back(&h, "asc", 502).await["code"], "awgserver.asc_not_applied");
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B8: запись не легла — интерфейс снят. Мутация: откат только при отказе NDMS → красный.
#[tokio::test]
async fn create_b8_rolls_back_when_the_file_is_not_written() {
    let h = Keenetic::new("disk", vec![]).await;
    let m = h.rig.started(run).await;
    std::fs::remove_dir_all(h.rig.d.join("data")).unwrap();
    rolls_back(&h, "record", 500).await;
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B8: ядро ответило отказом, а интерфейс с нашей меткой остался — снят; остался без метки — человеку сказано,
// где смотреть; определённый отказ об этом молчит. Мутации: без `sweep`; подсказка при любом отказе: красный.
#[tokio::test]
async fn create_b8_interface_refused() {
    for (status, left, hint) in [(409, true, false), (504, true, false), (504, false, true), (500, false, true), (409, false, false)] {
        let h = Keenetic::new("refused", vec![]).await;
        let m = h.rig.started(run).await;
        h.stand().refuse = Some(("POST /ndms/interfaces", status));
        if left {
            let list = h.shared();
            h.rig.fake.on("POST", "/ndms/interfaces", move |r| {
                list.lock().unwrap().ifaces.push(ours("Wireguard7", "Дача", r.body["ownId"].as_str().unwrap(), ""));
            });
        }
        let (got, answer) = post(&h, &body("2.0")).await;
        assert_eq!((got, answer["details"]["step"].as_str()), (status, Some("interface")), "{answer}");
        assert_eq!(answer["message"].as_str().unwrap().contains("Keenetic"), hint, "{status} {left}: {answer}");
        assert!(h.stand().ifaces.is_empty());
        assert_eq!(h.file(), Value::Null);
        assert_eq!(m.stop().await, awgm_proto::exit::OK);
    }
}

// B5, B9: негодное отвергается до первой команды, сервер из записи и сеть роутера — заняты, файл не тронут.
// Мутации: `check::server` не зовётся; занятые сети не читаются; отказ чтения — «занятых нет»: красный.
#[tokio::test]
async fn create_b9_checks_before_the_first_command() {
    let ifaces = vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"), iface("Bridge0", "Bridge", "Home", "192.168.1.1", "255.255.255.0")];
    let h = Keenetic::new("checks", ifaces).await.with(json!([server()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let m = h.rig.started(run).await;
    let before = std::fs::read(h.rig.data()).unwrap();
    let cases = [
        ("name", json!(""), 400, "invalid_body"),
        ("prefix", json!(31), 400, "invalid_body"),
        ("address", json!("10.8.0.1"), 409, "awgserver.subnet_occupied"),
        ("address", json!("192.168.1.9"), 409, "awgserver.subnet_occupied"),
        ("port", json!(51820), 409, "conflict"),
        ("endpointHost", json!("vpn.example.org:1"), 400, "invalid_body"),
        ("dns", json!(["dns"]), 400, "invalid_body"),
        ("nat", json!("none"), 400, "invalid_body"),
    ];
    for (field, value, status, code) in cases {
        let mut body = body("2.0");
        body[field] = value.clone();
        let (got, answer) = post(&h, &body).await;
        assert_eq!((got, answer["code"].as_str()), (status, Some(code)), "{field}={value}: {answer}");
    }
    h.stand().rci.remove("ip/route");
    assert_eq!(post(&h, &body("2.0")).await.0, 404);
    assert_eq!(h.writes(), Vec::<String>::new());
    assert_eq!(std::fs::read(h.rig.data()).unwrap(), before);
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}

// B9: в записи — канонический вид. Мутация: `check::host` или `check::ips` только проверяют → красный.
#[tokio::test]
async fn create_b9_keeps_canonical_addresses() {
    let h = Keenetic::new("canon", vec![]).await;
    let m = h.rig.started(run).await;
    let mut body = body("2.0");
    body["endpointHost"] = json!("[2001:db8::7]");
    body["dns"] = json!([" 2001:DB8::1 ", ""]);
    body["mtu"] = json!(1420);
    assert_eq!(post(&h, &body).await.0, 201);
    let record = &h.file()["servers"][0];
    assert_eq!(json!([record["endpointHost"], record["dns"], record["mtu"]]), json!(["2001:db8::7", ["2001:db8::1"], 1420]));
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
