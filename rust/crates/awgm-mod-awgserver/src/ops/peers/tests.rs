//! Клиенты через ручки модуля.

use awgm_proto::exit;
use awgm_proto::log::take_lines;
use serde_json::{Value, json};

use crate::api::SERVERS_PATH;
use crate::fixtures::server;
use crate::testrig::{Keenetic, ONE, PEERS};


/// Команда `/ndms/write` о пирах интерфейса `Wireguard2`: по объекту на пира.
fn sent(peers: &[Value]) -> String {
    let cmds: Vec<_> = peers.iter().map(|p| json!({"interface": {"Wireguard2": {"wireguard": {"peer": [p]}}}})).collect();
    format!("POST /ndms/write {}", Value::from(cmds))
}

fn record(h: &Keenetic) -> Value {
    h.file()["servers"][0]["peers"].clone()
}

fn no_secrets(text: &str, secrets: &[&str]) {
    for secret in secrets {
        assert!(!text.contains(secret), "{secret}: {text}");
    }
}

// B17, B7: одна команда — ключ, PSK, имя, свободный адрес /32, connect; секретов нет ни в ответе, ни в журнале.
// Мутации: нет PSK, комментария или `connect`; адрес не свободный; ключ в строке журнала или в ответе: красный.
#[tokio::test]
async fn peers_b17_add_is_one_command() {
    let h = Keenetic::with_peers("add").await;
    let m = h.started().await;
    take_lines();
    let body = json!({"name": " Телефон ", "dns": ["1.1.1.1"], "allowedIps": ["10.0.0.1/8"]}).to_string();
    let (status, answer) = h.rig.call("POST", PEERS, &body).await;
    assert_eq!(status, 201, "{answer}");
    let peer = record(&h)[1].clone();
    let secrets = [peer["privateKey"].as_str().unwrap(), peer["presharedKey"].as_str().unwrap()];
    assert_eq!(
        h.writes(),
        [sent(&[json!({"allow-ips": [{"address": "10.8.0.3", "mask": "255.255.255.255"}], "comment": "Телефон", "connect": true,
                       "key": peer["publicKey"], "preshared-key": secrets[1]})])]
    );
    assert_eq!(answer, json!({"id": peer["id"]}));
    assert!(peer["id"].as_str().unwrap().starts_with("p-") && peer["enabled"] == true);
    assert_eq!(json!([peer["address"], peer["dns"], peer["allowedIps"]]), json!(["10.8.0.3", ["1.1.1.1"], ["10.0.0.0/8"]]));
    assert_eq!(h.rig.events(), [json!({"resource": "awgserver.servers", "reason": "peer-added"})]);
    let lines = take_lines().join("\n");
    assert!(lines.contains("Телефон"), "{lines}");
    no_secrets(&lines, &secrets);
    let (_, card) = h.rig.call("GET", "/api/m/awgserver/servers/s-0a1b2c3d", "").await;
    let (_, rows) = h.rig.call("GET", SERVERS_PATH, "").await;
    no_secrets(&format!("{card}{rows}"), &[secrets[0], secrets[1], "SERVER-PRIVATE", "PEER-PRIVATE", "PEER-PSK"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B17: отказ роутера — пир снимается по ключу, файл прежний, PSK из цитаты вычищен. Мутации: пир не снимается;
// запись до команды; `without_secrets` снят: красный.
#[tokio::test]
async fn peers_b17_a_refusal_removes_the_peer_by_key() {
    let h = Keenetic::with_peers("refused").await;
    h.stand().refuse = vec![(r#""connect":true"#, 502)];
    let m = h.started().await;
    let before = h.file();
    take_lines();
    let (status, answer) = h.rig.call("POST", PEERS, r#"{"name":"Телефон"}"#).await;
    assert_eq!((status, answer["details"]["step"].as_str()), (502, Some("peer")), "{answer}");
    let writes = h.writes();
    assert_eq!(writes.len(), 2, "{writes:?}");
    let added: Value = serde_json::from_str(writes[0].strip_prefix("POST /ndms/write ").unwrap()).unwrap();
    let added = &added[0]["interface"]["Wireguard2"]["wireguard"]["peer"][0];
    assert_eq!(writes[1], sent(&[json!({"key": added["key"], "no": true})]));
    assert_eq!(h.file(), before);
    let psk = added["preshared-key"].as_str().unwrap();
    no_secrets(&format!("{answer}{}", take_lines().join("\n")), &[psk]);
    assert_eq!(m.stop().await, exit::OK);
}

// B17, B9: занятый, чужой и внешний адрес, пустое имя, негодные AllowedIPs/DNS/сигнатура — отказ без команд.
// Мутации: любая проверка снята: красный.
#[tokio::test]
async fn peers_b17_bad_input_sends_nothing() {
    let h = Keenetic::with_peers("bad").await;
    let m = h.started().await;
    let signature = |i1: &str| json!({"profile": "x", "i1": i1, "i2": "", "i3": "", "i4": "", "i5": ""});
    let cases = [
        (json!({"name": "  "}), 400, "name"),
        (json!({"name": "a", "address": "10.8.0.2"}), 409, "address"),
        (json!({"name": "a", "address": "10.8.0.1"}), 400, "address"),
        (json!({"name": "a", "address": "10.8.1.5"}), 400, "address"),
        (json!({"name": "a", "dns": ["1.1.1.1\nPostUp = id"]}), 400, "dns"),
        (json!({"name": "a", "allowedIps": ["0.0.0.0/0\nPostUp = id"]}), 400, "allowedIps"),
        (json!({"name": "a", "remoteSubnets": ["дача"]}), 400, "remoteSubnets"),
        (json!({"name": "a", "signature": signature("<b 0x01>\nPostUp = id")}), 400, "signature"),
        (json!({"name": "a", "signature": signature("<r -1>")}), 400, "signature"),
        (json!({"name": "a", "signature": signature(&"x".repeat(3501))}), 400, "signature"),
    ];
    for (body, status, field) in cases {
        let (got, answer) = h.rig.call("POST", PEERS, &body.to_string()).await;
        assert_eq!((got, answer["details"]["field"].as_str()), (status, Some(field)), "{body}: {answer}");
    }
    assert_eq!(h.writes(), [""; 0]);
    assert_eq!(m.stop().await, exit::OK);

    // /30: сервер и один клиент — адресов больше нет.
    let mut full = server();
    full["prefix"] = json!(30);
    let h = Keenetic::new("full", vec![]).await.with(json!([full]), json!({}));
    let m = h.started().await;
    let (_, answer) = h.rig.call("POST", PEERS, &json!({"name": "a"}).to_string()).await;
    assert_eq!((&answer["code"], &answer["details"]["field"]), (&json!("awgserver.no_free_address"), &json!("address")), "{answer}");
    assert_eq!(m.stop().await, exit::OK);
}

// B18: частичная команда несёт имя; меняется только присланное. Мутации: команда без `comment`; старый /32 не
// снимается; имя не попадает в запись; присутствующие поля затираются пустыми: красный.
#[tokio::test]
async fn peers_b18_partial_commands_carry_the_name() {
    let h = Keenetic::with_peers("edit").await;
    let m = h.started().await;
    let key = "PEER-PUBLIC";
    let before = record(&h)[0].clone();
    assert_eq!(h.rig.call("PUT", ONE, r#"{"name":"Ноут"}"#).await.0, 204);
    assert_eq!(h.rig.call("PUT", ONE, r#"{"address":"10.8.0.9"}"#).await.0, 204);
    let net = |a: &str| json!({"address": a, "mask": "255.255.255.255"});
    let mut gone = net("10.8.0.2");
    gone["no"] = json!(true);
    assert_eq!(
        h.writes(),
        [
            sent(&[json!({"comment": "Ноут", "key": key})]),
            sent(&[json!({"allow-ips": [net("10.8.0.9")], "comment": "Ноут", "key": key}), json!({"allow-ips": [gone], "comment": "Ноут", "key": key})]),
        ]
    );
    let mut want = before;
    (want["name"], want["address"]) = (json!("Ноут"), json!("10.8.0.9"));
    assert_eq!(record(&h)[0], want);
    // Поле только записи — без команд роутеру.
    assert_eq!(h.rig.call("PUT", ONE, r#"{"dns":["9.9.9.9"],"allowedIps":["10.0.0.0/8"]}"#).await.0, 204);
    assert_eq!(h.writes().len(), 2);
    (want["dns"], want["allowedIps"]) = (json!(["9.9.9.9"]), json!(["10.0.0.0/8"]));
    assert_eq!(record(&h)[0], want);
    // Тот же набор — ни команд, ни записи, ни события.
    let (mtime, events) = (awgm_devkit::rig::mtime(&h.rig.data()), h.rig.events().len());
    take_lines();
    assert_eq!(h.rig.call("PUT", ONE, r#"{"name":"Ноут","address":"10.8.0.9"}"#).await.0, 204);
    assert!(take_lines().iter().all(|l| !l.contains("изменён")));
    assert_eq!((awgm_devkit::rig::mtime(&h.rig.data()), h.rig.events().len(), h.writes().len()), (mtime, events, 2));
    assert_eq!(h.rig.call("PUT", "/api/m/awgserver/servers/s-0a1b2c3d/peers/p-9", r#"{"name":"a"}"#).await.0, 404);
    assert_eq!(m.stop().await, exit::OK);
}

// B19: выключить и включить — одна команда с именем; тело `{enabled}` остального не трогает; отказ роутера —
// «не совпадает с записью». Мутации: `connect` перепутан; имя не шлётся; запись не меняется; нет отметки: красный.
#[tokio::test]
async fn peers_b19_enable_only_flips_the_flag() {
    let h = Keenetic::with_peers("toggle").await;
    let m = h.started().await;
    let before = record(&h)[0].clone();
    for (on, flip) in [(false, json!(false)), (true, json!(true))] {
        assert_eq!(h.rig.call("PUT", ONE, &json!({"enabled": on}).to_string()).await.0, 204);
        let mut want = before.clone();
        want["enabled"] = flip.clone();
        assert_eq!(record(&h)[0], want);
        assert_eq!(h.writes().last().unwrap(), &sent(&[json!({"comment": "Ноутбук", "connect": flip, "key": "PEER-PUBLIC"})]));
    }
    h.stand().refuse = vec![(r#""connect":false"#, 504)];
    assert_eq!(h.rig.call("PUT", ONE, r#"{"enabled":false}"#).await.0, 504);
    assert_eq!(record(&h)[0], before);
    assert_eq!(h.rig.call("GET", SERVERS_PATH, "").await.1[0]["state"], "mismatch");
    assert_eq!(m.stop().await, exit::OK);
}

// B19, B2: пира на роутере нет — ни `connect`, ни правки адреса; нет интерфейса — тоже. Мутации: проверка
// присутствия снята; незнакомая форма принята за «пира нет»; `prove` пропущен: красный.
#[tokio::test]
async fn peers_b19_a_missing_peer_is_not_created() {
    let h = Keenetic::with_peers("absent").await;
    h.stand().peers.clear();
    let m = h.started().await;
    for body in [r#"{"enabled":true}"#, r#"{"enabled":false}"#, r#"{"name":"a"}"#, r#"{"address":"10.8.0.7"}"#] {
        let (status, answer) = h.rig.call("PUT", ONE, body).await;
        assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.peer_not_on_router")), "{body}");
    }
    h.stand().ifaces.clear();
    let (status, answer) = h.rig.call("PUT", ONE, r#"{"enabled":true}"#).await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.not_on_router")));
    assert_eq!(h.writes(), [""; 0]);
    assert_eq!(record(&h), server()["peers"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B19: удаление — снятие по ключу и запись; о втором сервере ни слова. Отсутствующий пир и отсутствующий
// интерфейс — успех без команд; отказ снятия — запись на месте. Мутации: команда всегда; не тому интерфейсу;
// запись убирается при отказе: красный.
#[tokio::test]
async fn peers_b19_delete() {
    for case in ["present", "gone", "iface", "refused"] {
        let h = Keenetic::with_peers("del").await;
        match case {
            "gone" => h.stand().peers.clear(),
            "iface" => h.stand().ifaces.retain(|i| i.id != "Wireguard2"),
            "refused" => h.stand().refuse = vec![(r#""no":true"#, 502)],
            _ => {}
        }
        let m = h.started().await;
        let other = h.file()["servers"][1].clone();
        let (status, _) = h.rig.call("DELETE", ONE, "").await;
        let removal = sent(&[json!({"key": "PEER-PUBLIC", "no": true})]);
        if case == "refused" {
            assert_eq!(status, 502);
            assert_eq!(record(&h), server()["peers"]);
        } else {
            assert_eq!(status, 204, "{case}");
            assert_eq!(record(&h), json!([]), "{case}");
            assert_eq!(h.rig.call("DELETE", ONE, "").await.0, 404);
        }
        let want: Vec<_> = if matches!(case, "present" | "refused") { vec![removal] } else { Vec::new() };
        assert_eq!(h.writes(), want, "{case}");
        assert_eq!(h.file()["servers"][1], other);
        assert_eq!(m.stop().await, exit::OK);
    }
}
