//! Создание через ручку модуля: порядок запросов, запись, откат.

use awgm_proto::exit;
use awgm_proto::log::take_lines;
use awgm_proto::ndms::WireguardOut;
use serde_json::{Value, json};

use crate::api::SERVERS_PATH;
use crate::fixtures::{iface, ours, owned, record_on, server};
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
// журнале; `server` без обрезки имени; нет строки журнала: красный.
#[tokio::test]
async fn create_b8_order_and_record() {
    let h = Keenetic::new("create", vec![]).await;
    let m = h.started().await;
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
            "GET /ndms/wireguard",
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
    assert!(texts.iter().any(|l| l.starts_with("I ") && ["Дача", id, "Wireguard0"].iter().all(|p| l.contains(p))), "{texts:?}");
    texts.push(answer.to_string());
    no_keys(&h, 2, &texts);
    assert_eq!(m.stop().await, exit::OK);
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
// нет. Мутации: без `discard`; шаг не назван; ключ не вычищен из текста или `details`; `details` ядра теряются:
// красный.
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
        let m = h.started().await;
        h.stand().refuse = vec![(part, status)];
        let answer = rolls_back(&h, step, status).await;
        assert_eq!(answer["details"]["cmds"].is_string(), step != "asc", "{answer}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B12: маскировка молча не применилась — сервера нет, вместо режима 3.1 предложен 2.0. Мутации: сверка
// пропущена → 201; подсказка и в режиме 2.0: красный.
#[tokio::test]
async fn create_b12_refuses_when_asc_is_not_applied() {
    let h = Keenetic::new("asc", vec![]).await;
    let m = h.started().await;
    h.stand().deaf_to_asc = true;
    let answer = rolls_back(&h, "asc", 502).await;
    assert_eq!(answer["code"], "awgserver.asc_not_applied");
    assert_eq!(answer["details"]["field"], "mode", "{answer}");
    let hinted = |answer: &Value| answer["message"].as_str().unwrap().contains("режим 2.0");
    assert!(hinted(&answer), "{answer}");
    let (status, answer) = post(&h, &body("2.0")).await;
    assert_eq!((status, hinted(&answer)), (502, false), "{answer}");
    assert_eq!(m.stop().await, exit::OK);
}

// B8: запись не легла — интерфейс снят. Мутация: откат только при отказе NDMS → красный.
#[tokio::test]
async fn create_b8_rolls_back_when_the_file_is_not_written() {
    let h = Keenetic::new("disk", vec![]).await;
    let m = h.started().await;
    std::fs::remove_dir_all(h.rig.d.join("data")).unwrap();
    rolls_back(&h, "record", 500).await;
    assert_eq!(m.stop().await, exit::OK);
}

// B8: привязки при откате не прочитались — `no ip nat` всё равно уходит; ни он, ни его отказ снятия интерфейса не
// отменяют; отказы — в журнале. Мутации: без чтения снимать нечего; отказ `unbind` кончает откат; нет строк `W`:
// красный.
#[tokio::test]
async fn create_b8_rolls_back_without_the_bindings() {
    for (refused, warned) in [("/egress", "привязки не прочитаны"), (r#""no":true"#, "привязки не сняты")] {
        let h = Keenetic::new("bindings", vec![]).await;
        let m = h.started().await;
        h.stand().refuse = vec![(r#""up":true"#, 502), (refused, 504)];
        take_lines();
        assert_eq!(post(&h, &body("2.0")).await.0, 502);
        let lines = take_lines();
        assert!(lines.iter().any(|l| l.starts_with("W ") && l.contains("Wireguard0") && l.contains(warned)), "{lines:?}");
        let writes = h.writes();
        let last = [r#"POST /ndms/write [{"ip":{"nat":[{"interface":"Wireguard0","no":true}]}}]"#, "DELETE /ndms/interfaces/Wireguard0"];
        assert_eq!(writes[writes.len() - 2..], last);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B8, B27: откат не удался — человеку сказано, что осталось; повтор снимает остаток до проверки подсети и
// создаёт сервер. Мутации: отказ снятия не в ответе или не в журнале; сироты в `create` не снимаются или
// остаются в списке занятых → 409: красный.
#[tokio::test]
async fn create_b8_the_leftover_goes_with_the_next_attempt() {
    let h = Keenetic::new("leftover", vec![]).await;
    let m = h.started().await;
    h.stand().refuse = vec![(r#""up":true"#, 504), ("DELETE", 504)];
    take_lines();
    let (status, answer) = post(&h, &body("2.0")).await;
    assert_eq!((status, answer["details"]["step"].as_str()), (504, Some("up")), "{answer}");
    assert!(answer["message"].as_str().unwrap().contains("Wireguard0 мог остаться"), "{answer}");
    let lines = take_lines();
    assert!(lines.iter().any(|l| l.starts_with("W ") && l.contains("Wireguard0 не снят")), "{lines:?}");
    assert_eq!(h.stand().ifaces.len(), 1);

    h.stand().refuse.clear();
    let (status, answer) = post(&h, &body("2.0")).await;
    assert_eq!(status, 201, "{answer}");
    let left: Vec<_> = h.stand().ifaces.iter().map(|i| i.description.clone()).collect();
    assert_eq!(left, [format!("Дача [awgm:awgserver/{}]", answer["id"].as_str().unwrap())]);
    assert_eq!(m.stop().await, exit::OK);
}

// B8: ядро ответило отказом, а интерфейс с меткой этого сервера остался — снят, а не снялся — назван; не найден —
// человеку сказано, где смотреть, даже если на роутере есть чужой неснятый остаток; определённый отказ об этом
// молчит. Мутации: найденный не снимается; остаток не назван; своим считается любой сирота; подсказка при любом
// отказе: красный.
#[tokio::test]
async fn create_b8_interface_refused() {
    const LOOK: &str = "проверьте список WireGuard";
    const LEFT: &str = "Wireguard7 мог остаться";
    let cases = [
        (409, true, false, None),
        (504, true, false, None),
        (504, false, false, Some(LOOK)),
        (500, false, false, Some(LOOK)),
        (409, false, false, None),
        (504, true, true, Some(LEFT)),
        (504, false, true, Some(LOOK)),
    ];
    for (status, left, stuck, text) in cases {
        let old = ours("Wireguard3", "Старый", "s-00000009", "10.7.0.1");
        let h = Keenetic::new("refused", if stuck { vec![old] } else { vec![] }).await;
        h.stand().refuse = vec![("POST /ndms/interfaces", status)];
        if stuck {
            h.stand().refuse.push(("DELETE", 502));
        }
        let m = h.started().await;
        if left {
            let list = h.shared();
            h.rig.fake.on("POST", "/ndms/interfaces", move |r| {
                list.lock().unwrap().ifaces.push(ours("Wireguard7", "Дача", r.body["ownId"].as_str().unwrap(), ""));
            });
        }
        let (got, answer) = post(&h, &body("2.0")).await;
        assert_eq!((got, answer["details"]["step"].as_str()), (status, Some("interface")), "{answer}");
        let message = answer["message"].as_str().unwrap();
        let told: Vec<_> = [LOOK, LEFT].into_iter().filter(|t| message.contains(t)).collect();
        assert_eq!(told, text.into_iter().collect::<Vec<_>>(), "{status} {left} {stuck}: {answer}");
        assert_eq!(h.stand().ifaces.len(), if stuck { 1 + usize::from(left) } else { 0 });
        assert_eq!(h.file(), Value::Null);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B5, B9: негодное отвергается до первой команды, сервер из записи и сеть роутера — заняты, файл не тронут.
// Мутации: `check::server` не зовётся; занятые сети не читаются; отказ чтения — «занятых нет»: красный.
#[tokio::test]
async fn create_b9_checks_before_the_first_command() {
    let ifaces = vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1"), iface("Bridge0", "Bridge", "Home", "192.168.1.1", "255.255.255.0")];
    let h = Keenetic::new("checks", ifaces).await.with(json!([server()]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let m = h.started().await;
    let before = std::fs::read(h.rig.data()).unwrap();
    let cases = [
        ("name", json!(""), 400, "invalid_body"),
        ("name", json!("а".repeat(300)), 400, "invalid_body"),
        ("prefix", json!(31), 400, "invalid_body"),
        ("address", json!("8.8.8.8"), 400, "invalid_body"),
        ("address", json!("10.10.0.0"), 400, "invalid_body"),
        ("address", json!("10.8.0.1"), 409, "awgserver.subnet_occupied"),
        ("address", json!("192.168.1.9"), 409, "awgserver.subnet_occupied"),
        ("port", json!(0), 400, "invalid_body"),
        ("port", json!(51820), 409, "conflict"),
        ("mtu", json!(100), 400, "invalid_body"),
        ("endpointHost", json!("vpn.example.org:1"), 400, "invalid_body"),
        ("dns", json!(["dns"]), 400, "invalid_body"),
        ("nat", json!("none"), 400, "invalid_body"),
    ];
    for (field, value, status, code) in cases {
        let mut body = body("2.0");
        body[field] = value.clone();
        let (got, answer) = post(&h, &body).await;
        assert_eq!((got, answer["code"].as_str()), (status, Some(code)), "{field}={value}: {answer}");
        // Незнакомое значение `nat` отвергает разбор тела, а не проверка поля.
        assert_eq!(answer["details"]["field"].as_str(), (field != "nat").then_some(field), "{field}={value}: {answer}");
    }
    h.stand().rci.remove("ip/route");
    assert_eq!(post(&h, &body("2.0")).await.0, 404);
    assert_eq!(h.writes(), Vec::<String>::new());
    assert_eq!(std::fs::read(h.rig.data()).unwrap(), before);
    assert_eq!(m.stop().await, exit::OK);
}

// B9: в записи — канонический вид. Мутация: `check::host` или `check::ips` только проверяют → красный.
#[tokio::test]
async fn create_b9_keeps_canonical_addresses() {
    let h = Keenetic::new("canon", vec![]).await;
    let m = h.started().await;
    let mut body = body("2.0");
    body["endpointHost"] = json!("[2001:db8::7]");
    body["dns"] = json!([" 2001:DB8::1 ", ""]);
    body["mtu"] = json!(1420);
    assert_eq!(post(&h, &body).await.0, 201);
    let record = &h.file()["servers"][0];
    assert_eq!(json!([record["endpointHost"], record["dns"], record["mtu"]]), json!(["2001:db8::7", ["2001:db8::1"], 1420]));
    assert_eq!(m.stop().await, exit::OK);
}

// R150: порт записи роутера — выключенной или клиентской, с описанием или без — занят, отказ называет запись без метки;
// список не прочитался — не «свободно». Ни одной команды. Мутации: `check::port` в `create` снят; отказ чтения —
// пустой список; метка не срезана: красный.
#[tokio::test]
async fn create_r150_port_of_a_router_record() {
    let h = Keenetic::new("port", vec![]).await;
    let off = record_on("Wireguard0", "Wireguard VPN Server [awgm:x-other/s1]", 51821);
    let client = WireguardOut { server: false, ..record_on("Wireguard5", "", 42104) };
    h.stand().wireguard = vec![off, client];
    let m = h.started().await;
    let cases = [(51821, "порт 51821 занят на роутере: «Wireguard VPN Server» (Wireguard0)"), (42104, "порт 42104 занят на роутере: Wireguard5")];
    for (port, message) in cases {
        let mut body = body("2.0");
        body["port"] = json!(port);
        let (got, answer) = post(&h, &body).await;
        assert_eq!(json!([got, answer["code"], answer["details"]["field"], answer["message"]]), json!([409, "conflict", "port", message]));
    }
    h.stand().refuse = vec![("GET /ndms/wireguard", 503)];
    assert_eq!(post(&h, &body("2.0")).await.0, 503);
    assert_eq!(h.writes(), Vec::<String>::new());
    assert_eq!(h.file(), Value::Null);
    assert_eq!(m.stop().await, exit::OK);
}
