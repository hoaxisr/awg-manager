//! Правка сервера через ручку модуля.

use awgm_devkit::rig::mtime;
use awgm_proto::exit;
use awgm_proto::log::take_lines;
use serde_json::{Value, json};

use crate::fixtures::{ours, owned, record_on, server};
use crate::testrig::{Keenetic, SERVER, settings};

async fn put(h: &Keenetic, body: &Value) -> (u16, Value) {
    h.rig.call("PUT", SERVER, &body.to_string()).await
}

/// Раздел из записи с правками.
fn with(changes: Value) -> Value {
    let mut body = settings(&server());
    body.as_object_mut().unwrap().extend(changes.as_object().unwrap().clone());
    body
}

fn asc(field: &str, value: Value) -> Value {
    let mut asc = server()["asc"].clone();
    asc[field] = value;
    json!({"asc": asc})
}

async fn state(h: &Keenetic) -> Value {
    h.rig.call("GET", SERVER, "").await.1["state"].clone()
}

fn iface(settings: Value) -> Value {
    json!({"interface": {"Wireguard2": settings}})
}

// B14: без изменений — ни одного запроса, файл не переписан. Только запись (адрес для клиентов, DNS) — без роутера.
// Мутации: `same` не смотрится; список читается до сравнения; `tell` без раннего выхода: красный.
#[tokio::test]
async fn edit_b14_nothing_changed_sends_nothing() {
    let h = Keenetic::with_peers("same").await;
    let m = h.started().await;
    let (bytes, written) = (std::fs::read(h.rig.data()).unwrap(), mtime(&h.rig.data()));
    let before = h.rig.requests().len();
    // Имя с пробелами и пустой адрес — та же запись.
    assert_eq!(put(&h, &with(json!({"name": " Дом ", "endpointHost": " "}))).await, (204, Value::Null));
    assert_eq!(h.rig.requests()[before..], [""; 0]);
    assert_eq!((std::fs::read(h.rig.data()).unwrap(), mtime(&h.rig.data())), (bytes, written));

    assert_eq!(put(&h, &with(json!({"endpointHost": "[2001:db8::7]", "dns": ["1.1.1.1"]}))).await.0, 204);
    assert_eq!(h.rig.requests()[before..], ["POST /events"]);
    let record = &h.file()["servers"][0];
    assert_eq!((&record["endpointHost"], &record["dns"]), (&json!("2001:db8::7"), &json!(["1.1.1.1"])));
    assert_eq!(h.rig.events(), [json!({"resource": "awgserver.servers", "reason": "edited"})]);
    assert_eq!(put(&h, &with(json!({}))).await.0, 204);
    assert!(h.file()["servers"][0].get("endpointHost").is_none(), "не прислан — снят");
    assert_eq!(m.stop().await, exit::OK);
}

// B14, B2: на роутер уходит только разница; маскировка сверяется; запись — после команд. Мутации: любое поле шлётся
// всегда или не шлётся; имя — не ручкой ядра; `asc_applied` снят; ключ сервера среди команд: красный.
#[tokio::test]
async fn edit_b14_sends_only_the_difference() {
    let h = Keenetic::with_peers("diff").await;
    let m = h.started().await;
    take_lines();
    let mut params = awgm_proto::asc::body(&crate::fixtures::record(server()).asc).unwrap();
    params["jc"] = json!(5);
    let mask = "255.255.255.128";
    let mut masking = asc("jc", json!(5));
    masking["reissue"] = json!(true);
    let cases = [
        (json!({"name": "Дача"}), vec![(None, json!({"description": "Дача"}))]),
        (json!({"mtu": 1400}), vec![(Some(()), iface(json!({"ip": {"mtu": 1400, "tcp": {"adjust-mss": {"pmtu": true}}}})))]),
        (json!({"port": 51900, "reissue": true}), vec![(Some(()), iface(json!({"wireguard": {"listen-port": {"port": 51900}}})))]),
        (json!({"prefix": 25, "reissue": true}), vec![(Some(()), iface(json!({"ip": {"address": {"address": "10.8.0.1", "mask": mask}}})))]),
        (masking, vec![(Some(()), iface(json!({"wireguard": {"asc": params}})))]),
    ];
    for (change, commands) in cases {
        let before = h.writes().len();
        assert_eq!(put(&h, &with(change.clone())).await, (204, Value::Null), "{change}");
        let sent = commands.iter().map(|(ndms, body)| match ndms {
            Some(()) => format!("POST /ndms/write [{body}]"),
            None => format!("PUT /ndms/interfaces/Wireguard2/description {body}"),
        });
        assert_eq!(h.writes()[before..], sent.collect::<Vec<_>>(), "{change}");
        for (field, value) in change.as_object().unwrap().iter().filter(|(f, _)| *f != "reissue") {
            assert_eq!(h.file()["servers"][0][field], *value, "{change}");
        }
        // Вернуть, как было: разница снова одна.
        assert_eq!(put(&h, &with(json!({"reissue": true}))).await.0, 204);
        assert_eq!(h.writes().len(), before + 2, "{change}");
    }
    assert!(h.lists_are_fresh());
    // Чужой сервер и клиенты не тронуты.
    assert_eq!(h.file()["servers"][0], server());
    assert!(h.writes().iter().all(|w| w.contains("Wireguard2")));
    assert_eq!(h.rig.count("GET /ndms/rci/show/rc/interface/Wireguard2"), 2);
    assert!(take_lines().iter().any(|l| l.contains("«Дача» (s-0a1b2c3d) изменён")));
    assert_eq!(m.stop().await, exit::OK);
}

// B16, B9: клиент вне новой подсети (и на адресе сервера), занятая сеть, режим, негодные поля — отказ без единой
// команды; клиент назван. Мутации: `fits` или занятость снята; адрес сервера не сверяется; своя подсеть занята сама
// собой; режим не сверяется: красный.
#[tokio::test]
async fn edit_b16_refuses_before_the_first_command() {
    let h = Keenetic::with_peers("refuses").await;
    h.stand().rci.insert("show/ip/route", json!([{"destination": "10.8.128.0/24", "interface": "PPPoE0"}]));
    let m = h.started().await;
    let (file, requests) = (h.file(), h.rig.requests().len());
    let outside = "awgserver.peers_outside_subnet";
    let cases = [
        (json!({"address": "10.20.0.1", "reissue": true}), 409, outside, "address"),
        (json!({"address": "10.8.0.2", "reissue": true}), 409, outside, "address"),
        (json!({"asc": awgm_proto::asc::fixtures::awg31(), "reissue": true}), 400, "invalid_body", "asc"),
        (json!({"name": " "}), 400, "invalid_body", "name"),
        (json!({"prefix": 31}), 400, "invalid_body", "prefix"),
        (json!({"port": 51821}), 409, "conflict", "port"),
        (json!({"mtu": 1200}), 400, "invalid_body", "mtu"),
        (json!({"mode": "3.1"}), 400, "invalid_body", ""),
        (json!({"endpointHost": "a b"}), 400, "invalid_body", "endpointHost"),
        (json!({"dns": ["1.1.1.1\nPostUp = id"]}), 400, "invalid_body", "dns"),
    ];
    for (change, status, code, field) in cases {
        let (got, answer) = put(&h, &with(change.clone())).await;
        assert_eq!((got, answer["code"].as_str()), (status, Some(code)), "{change}: {answer}");
        assert_eq!(answer["details"]["field"].as_str().unwrap_or(""), field, "{change}: {answer}");
        assert_eq!(answer["message"].as_str().unwrap().contains("«Ноутбук» (10.8.0.2)"), code == outside, "{answer}");
    }
    assert_eq!(h.rig.requests().len(), requests, "роутер не спрошен");
    // Занятость видна только по чтению; своя прежняя подсеть новой не мешает.
    let (status, answer) = put(&h, &with(json!({"prefix": 16, "reissue": true}))).await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.subnet_occupied")), "{answer}");
    assert_eq!((&answer["details"]["field"], answer["details"]["net"].is_string()), (&json!("address"), true), "{answer}");
    // Сегмент и политику проверяют по роутеру.
    for (change, field) in [(json!({"lanSegments": ["Bridge9"]}), "lanSegments"), (json!({"policy": "Policy9"}), "policy")] {
        let (status, answer) = put(&h, &with(change)).await;
        assert_eq!((status, answer["details"]["field"].as_str()), (400, Some(field)), "{answer}");
    }
    assert_eq!((h.writes(), h.file()), (vec![], file));
    assert_eq!(put(&h, &with(json!({"prefix": 23, "reissue": true}))).await.0, 204);
    assert_eq!(h.rig.call("PUT", "/api/m/awgserver/servers/s-00000009", &with(json!({})).to_string()).await.0, 404);
    assert_eq!(m.stop().await, exit::OK);
}

// B15: правка, после которой выданные файлы не работают, без согласия — отказ, который называет поля и число
// клиентов; клиентов нет — согласие не нужно. Мутации: `warned` снят; поле не названо; пустой список клиентов не
// в счёт: красный.
#[tokio::test]
async fn edit_b15_breaking_the_issued_files_needs_consent() {
    let h = Keenetic::with_peers("consent").await;
    let m = h.started().await;
    let mut all = asc("s1", json!(21));
    all.as_object_mut().unwrap().extend(json!({"port": 51900, "prefix": 25, "mtu": 1400}).as_object().unwrap().clone());
    for (change, fields) in [(json!({"port": 51900}), json!(["port"])), (all, json!(["port", "address", "asc"]))] {
        let (status, answer) = put(&h, &with(change)).await;
        assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.reissue_needed")), "{answer}");
        assert_eq!(answer["details"], json!({"fields": fields, "peers": 1}));
    }
    assert_eq!(h.writes(), [""; 0]);
    assert_eq!(h.rig.call("DELETE", crate::testrig::ONE, "").await.0, 204);
    assert_eq!(put(&h, &with(json!({"port": 51900}))).await.0, 204);
    assert_eq!(m.stop().await, exit::OK);
}

// B7: карточка ключа защиты заголовков не отдаёт — присланное без него его не снимает; ключа нет в отказах.
// Мутации: пустой ключ затирает прежний; `without_secrets` снят; `body::json` вместо `secret`: красный.
#[tokio::test]
async fn edit_b7_keeps_the_hidden_key() {
    let mut record = server();
    record["mode"] = json!("3.1");
    record["asc"] = serde_json::to_value(awgm_proto::asc::fixtures::awg31()).unwrap();
    let key = record["asc"]["headerProtectionKey"].as_str().unwrap().to_owned();
    let h = Keenetic::new("hidden", vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1")]).await.with(json!([record]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let m = h.started().await;
    let mut body = settings(&record);
    body["asc"].as_object_mut().unwrap().remove("headerProtectionKey");
    assert_eq!(put(&h, &body).await.0, 204);
    assert_eq!(h.file()["servers"][0], record);
    assert_eq!(h.writes(), [""; 0]);

    body["asc"]["jc"] = json!(7);
    body["reissue"] = json!(true);
    h.stand().refuse = vec![("asc", 502)];
    take_lines();
    let (status, answer) = put(&h, &body).await;
    assert_eq!((status, answer["details"]["step"].as_str()), (502, Some("settings")), "{answer}");
    assert!(h.writes()[0].contains(&key));
    // Ключ не в том поле: разбор сослался бы на значение.
    body["asc"]["jc"] = json!(key);
    let refused = put(&h, &body).await;
    assert_eq!(refused.0, 400);
    assert!(!format!("{answer}{}{}", refused.1, take_lines().join("\n")).contains(&key));
    assert_eq!(m.stop().await, exit::OK);
}

// B5: отказ посреди правки — файл прежний, шаг назван, отката и повтора нет, «не совпадает с записью»; не
// отправленное отметки не ставит. Мутации: запись до команд; отметка при 503; её нет при 502/504; маскировка,
// которой роутер не взял, — успех: красный.
#[tokio::test]
async fn edit_b5_a_refusal_leaves_the_record_and_the_mark() {
    for (part, refusal, step, status, marked) in [
        ("\"mtu\"", 502, "settings", 502, "mismatch"),
        ("\"mtu\"", 504, "settings", 504, "mismatch"),
        ("/description", 503, "name", 503, "running"),
        ("", 0, "asc", 502, "mismatch"),
    ] {
        let h = Keenetic::with_peers("broken").await;
        let m = h.started().await;
        let file = h.file();
        let mut change = asc("jc", json!(5));
        change.as_object_mut().unwrap().extend(json!({"name": "Дача", "mtu": 1400, "reissue": true}).as_object().unwrap().clone());
        match refusal {
            0 => h.stand().deaf_to_asc = true,
            _ => h.stand().refuse = vec![(part, refusal)],
        }
        let (got, answer) = put(&h, &with(change)).await;
        assert_eq!((got, answer["details"]["step"].as_str()), (status, Some(step)), "{answer}");
        assert_eq!(h.writes().len(), if step == "name" { 1 } else { 2 });
        assert_eq!((h.file(), state(&h).await), (file, json!(marked)), "{part} {refusal}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B2, B25: интерфейса сервера на роутере нет — отказ без команд; записи не касается то, что роутера не требует.
// Мутация: `proved` заменён именем из записи → красный.
#[tokio::test]
async fn edit_b2_needs_the_interface() {
    let h = Keenetic::with_peers("absent").await;
    h.stand().ifaces.remove(0);
    let m = h.started().await;
    let (status, answer) = put(&h, &with(json!({"mtu": 1400}))).await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.not_on_router")));
    assert_eq!(h.writes(), [""; 0]);
    assert_eq!(put(&h, &with(json!({"dns": ["1.1.1.1"]}))).await.0, 204);
    assert_eq!(m.stop().await, exit::OK);
}

// R150: смена порта сверяется с записями роутера, своя запись не мешает; другой правке список не нужен. Мутации:
// `check::port` в `edit` снят; своя запись не исключается; список читается при любой правке: красный.
#[tokio::test]
async fn edit_r150_port_of_a_router_record() {
    let h = Keenetic::with_peers("port").await;
    h.stand().wireguard = vec![record_on("Wireguard2", "Дом", 51900), record_on("Wireguard9", "VPN", 51901)];
    let m = h.started().await;
    let (status, answer) = put(&h, &with(json!({"port": 51901, "reissue": true}))).await;
    assert_eq!(json!([status, answer["details"]["field"], answer["message"]]), json!([409, "port", "порт 51901 занят на роутере: «VPN» (Wireguard9)"]));
    assert_eq!(h.writes(), Vec::<String>::new());
    assert_eq!(put(&h, &with(json!({"port": 51900, "reissue": true}))).await.0, 204);
    h.stand().refuse = vec![("GET /ndms/wireguard", 503)];
    assert_eq!(put(&h, &with(json!({"port": 51900, "mtu": 1400}))).await.0, 204);
    let sent = h.writes().len();
    assert_eq!(put(&h, &with(json!({"port": 51902, "reissue": true}))).await.0, 503);
    assert_eq!(h.writes().len(), sent);
    assert_eq!(m.stop().await, exit::OK);
}
