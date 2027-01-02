//! Сети за клиентом через ручки модуля: порядок команд, чужие маршруты, откат. Случаи — `peersubnet` 2.x.

use awgm_devkit::unread;
use awgm_proto::exit;
use awgm_proto::log::take_lines;
use awgm_proto::net::Net;
use serde_json::{Value, json};

use crate::api::SERVERS_PATH;
use crate::testrig::{Keenetic, ONE, PEERS};

/// Метка клиента `PEER-PUBLIC`.
const MINE: &str = "awgm-peer:PEER-PUB";

fn pair(net: &str) -> Value {
    let (address, mask) = crate::forms::pair(Net::parse(net).unwrap());
    json!({"address": address, "mask": mask})
}

fn route(iface: &str, net: &str, comment: &str) -> Value {
    awgm_proto::ndms::route::route_add(iface, Net::parse(net).unwrap(), comment, false)["ip"]["route"].clone()
}

/// У первого клиента за спиной `nets`: в записи, в allow-ips и маршрутами.
async fn behind(name: &str, nets: &[&str]) -> Keenetic {
    let h = Keenetic::with_peers(name).await;
    let mut file = h.file();
    file["servers"][0]["peers"][0]["remoteSubnets"] = json!(nets);
    std::fs::write(h.rig.data(), file.to_string()).unwrap();
    for net in nets {
        h.stand().peers.get_mut("Wireguard2").unwrap()[0]["allow-ips"].as_array_mut().unwrap().push(pair(net));
        h.stand().routes().push(route("Wireguard2", net, MINE));
    }
    h
}

fn cidr(net: &Value, address: &str) -> String {
    Net::with_mask(net[address].as_str().unwrap(), net["mask"].as_str().unwrap()).unwrap().to_string()
}

/// Команды роутеру по порядку, коротко. Команда о пире без имени — провал: роутер стёр бы его (B18).
fn told(h: &Keenetic) -> Vec<String> {
    let mut all = Vec::new();
    for request in h.rig.fake.requests().iter().filter(|r| r.path == "/ndms/write") {
        for cmd in request.body["cmds"].as_array().unwrap() {
            let sign = |v: &Value| if v["no"] == true { "-" } else { "+" };
            if let Some(r) = cmd.pointer("/ip/route") {
                let comment = r["comment"].as_str().map(|c| format!(" {c}")).unwrap_or_default();
                all.push(format!("route{} {}{comment}", sign(r), cidr(r, "network")));
                continue;
            }
            let peer = &cmd["interface"]["Wireguard2"]["wireguard"]["peer"][0];
            assert!(peer["no"] == true || peer["comment"].is_string(), "{cmd}");
            let nets = peer["allow-ips"].as_array().into_iter().flatten();
            all.extend(nets.map(|n| format!("allow{} {}", sign(n), cidr(n, "address"))));
            match &peer["connect"] {
                _ if peer["no"] == true => all.push("peer-".into()),
                Value::Null if peer["allow-ips"].is_null() => all.push(format!("name {}", peer["comment"].as_str().unwrap())),
                Value::Null => {}
                on => all.push(format!("connect {on}")),
            }
        }
    }
    all
}

/// Что стоит на роутере: пиры первого сервера и маршруты, без порядка.
fn stands(h: &Keenetic) -> Value {
    let mut peers = h.stand().peers["Wireguard2"].clone();
    for p in &mut peers {
        p["allow-ips"].as_array_mut().unwrap().sort_by_key(Value::to_string);
    }
    let mut routes = h.stand().routes().clone();
    routes.sort_by_key(Value::to_string);
    json!({"peers": peers, "routes": routes})
}

async fn put(h: &Keenetic, body: Value) -> (u16, Value) {
    h.rig.call("PUT", ONE, &body.to_string()).await
}

async fn state(h: &Keenetic) -> Value {
    h.rig.call("GET", SERVERS_PATH, "").await.1[0]["state"].clone()
}

// B17, B39: новый клиент → его сеть в allow-ips → маршрут с меткой → запись в каноническом виде. Мутации: маршрут
// раньше allow-ips; нет маршрута; метка не из 8 знаков ключа; сети не в записи: красный.
#[tokio::test]
async fn peernets_b39_a_new_client() {
    let h = Keenetic::with_peers("net-add").await;
    let m = h.started().await;
    let (status, answer) = h.rig.call("POST", PEERS, r#"{"name":"Дача","remoteSubnets":["192.168.77.5/24",""]}"#).await;
    assert_eq!(status, 201, "{answer}");
    let peer = h.file()["servers"][0]["peers"][1].clone();
    let mark = format!("awgm-peer:{}", &peer["publicKey"].as_str().unwrap()[..8]);
    assert_eq!(
        told(&h),
        ["allow+ 10.8.0.3/32", "connect true", "allow+ 192.168.77.0/24", &format!("route+ 192.168.77.0/24 {mark}")]
    );
    assert_eq!(peer["remoteSubnets"], json!(["192.168.77.0/24"]));
    assert_eq!(h.stand().routes(), &[route("Wireguard2", "192.168.77.0/24", &mark)]);
    assert_eq!(state(&h).await, "running");
    assert_eq!(m.stop().await, exit::OK);
}

// B39, B42: разница, а не всё заново; старый и новый адрес клиента — не сети; `0.0.0.0/0` и IPv6 не тронуты;
// имя — последним. Мутации: порядок шагов; старый /32 остаётся; маршрут на /32; чужие allow-ips снимаются: красный.
#[tokio::test]
async fn peernets_b39_an_edit_sends_the_difference() {
    let h = behind("net-edit", &["192.168.76.0/24", "192.168.78.0/24"]).await;
    let foreign = [json!({"address": "0.0.0.0", "mask": "0.0.0.0"}), json!({"address": "fd00::", "mask": "64"})];
    h.stand().peers.get_mut("Wireguard2").unwrap()[0]["allow-ips"].as_array_mut().unwrap().extend(foreign.clone());
    let m = h.started().await;
    let body = json!({"name": "Дача", "address": "10.8.0.9", "remoteSubnets": ["192.168.77.0/24", "192.168.76.0/24"]});
    assert_eq!(put(&h, body.clone()).await, (204, Value::Null));
    let want = [
        "allow+ 10.8.0.9/32", "allow+ 192.168.77.0/24", "allow- 10.8.0.2/32", "allow- 192.168.78.0/24",
        &format!("route+ 192.168.77.0/24 {MINE}"), "route- 192.168.78.0/24", "name Дача",
    ];
    assert_eq!(told(&h), want);
    let peer = h.file()["servers"][0]["peers"][0].clone();
    assert_eq!(json!([peer["name"], peer["address"], peer["remoteSubnets"]]), json!([body["name"], body["address"], body["remoteSubnets"]]));
    let standing = stands(&h);
    assert_eq!(standing["peers"][0]["comment"], "Дача");
    let allow = standing["peers"][0]["allow-ips"].as_array().unwrap();
    assert!(allow.len() == 5 && foreign.iter().all(|n| allow.contains(n)), "{allow:?}");
    // Те же сети ещё раз — ни команды: роутер уже такой.
    assert_eq!(put(&h, json!({"remoteSubnets": body["remoteSubnets"]})).await.0, 204);
    assert_eq!(told(&h).len(), want.len());
    assert_eq!(m.stop().await, exit::OK);
}

// B39, B41: сети не присланы — их не касаются; выключение клиента маршруты и allow-ips не трогает; `[]` снимает все.
// Мутации: `None` принят за пустой список; маршруты читаются и без сетей: красный.
#[tokio::test]
async fn peernets_b41_switching_off_keeps_the_nets() {
    let h = behind("net-off", &["192.168.77.0/24"]).await;
    let m = h.started().await;
    let mut before = stands(&h);
    assert_eq!(put(&h, json!({"enabled": false})).await.0, 204);
    before["peers"][0]["connect"] = json!({"no": true});
    assert_eq!(told(&h), ["connect false"]);
    assert_eq!(stands(&h), before);
    assert_eq!(h.file()["servers"][0]["peers"][0]["remoteSubnets"], json!(["192.168.77.0/24"]));
    assert_eq!(h.rig.count("GET /ndms/rci/ip/route"), 0);
    assert_eq!(put(&h, json!({"remoteSubnets": []})).await.0, 204);
    assert_eq!(told(&h)[1..], ["allow- 192.168.77.0/24", "route- 192.168.77.0/24"]);
    assert_eq!(h.file()["servers"][0]["peers"][0]["remoteSubnets"], json!([]));
    // Снимать нечего — роутер не спрашивается.
    let reads = h.rig.requests().len();
    assert_eq!(put(&h, json!({"remoteSubnets": []})).await.0, 204);
    assert_eq!(h.rig.requests().len(), reads);
    assert_eq!(m.stop().await, exit::OK);
}

// B39: пира на роутере нет — ни одной записи: команда создала бы его. Мутация: отсутствующий пир — пустые
// allow-ips → красный.
#[tokio::test]
async fn peernets_b39_a_missing_peer_gets_nothing() {
    let h = behind("net-absent", &["192.168.78.0/24"]).await;
    h.stand().peers.get_mut("Wireguard2").unwrap().clear();
    let m = h.started().await;
    let (status, answer) = put(&h, json!({"remoteSubnets": ["192.168.77.0/24"]})).await;
    assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.peer_not_on_router")));
    assert_eq!(h.writes(), [""; 0]);
    assert_eq!(m.stop().await, exit::OK);
}

// B39: маршрут человека на ту же сеть не переписан и не снят; метка другого клиента записи и другой интерфейс не
// тронуты; след неудачного отката — свой: переходит к владельцу сети или снимается. Мутации: `ours` всегда
// верен; `others` не смотрится; метка другого клиента — чужая; интерфейс не сверяется: красный.
#[tokio::test]
async fn peernets_b39_foreign_routes_stay() {
    let h = behind("net-foreign", &[]).await;
    let mut file = h.file();
    let mut other = file["servers"][0]["peers"][0].clone();
    for (field, value) in [("id", "p-2"), ("publicKey", "OTHER-PUBLIC"), ("address", "10.8.0.3")] {
        other[field] = json!(value);
    }
    other["remoteSubnets"] = json!(["192.168.81.0/24"]);
    file["servers"][0]["peers"].as_array_mut().unwrap().push(other);
    std::fs::write(h.rig.data(), file.to_string()).unwrap();
    let theirs = [
        route("Wireguard2", "192.168.77.0/24", "вручную"),
        route("Wireguard2", "192.168.81.0/24", "awgm-peer:OTHER-PU"),
        route("Wireguard3", "192.168.82.0/24", MINE),
    ];
    let stray = [route("Wireguard2", "192.168.79.0/24", "awgm-peer:GONE-PUB"), route("Wireguard2", "192.168.80.0/24", "awgm-peer:OTHER-PU")];
    h.stand().routes().extend(theirs.iter().chain(&stray).cloned());
    let m = h.started().await;
    assert_eq!(put(&h, json!({"remoteSubnets": ["192.168.77.0/24", "192.168.80.0/24"]})).await, (204, Value::Null));
    let want = ["allow+ 192.168.77.0/24", "allow+ 192.168.80.0/24", &format!("route+ 192.168.80.0/24 {MINE}"), "route- 192.168.79.0/24"];
    assert_eq!(told(&h), want);
    assert_eq!(put(&h, json!({"remoteSubnets": []})).await.0, 204);
    assert_eq!(told(&h)[4..], ["allow- 192.168.77.0/24", "allow- 192.168.80.0/24", "route- 192.168.80.0/24"]);
    assert_eq!(h.stand().routes(), &theirs);
    assert_eq!(m.stop().await, exit::OK);
}

// B40: отказ любого шага возвращает роутер к стоявшему, в обратном порядке, частично применённое — тоже; файл
// прежний, расхождения нет. Мутации: отката нет; откат снимает и стоявшее раньше; порядок отката прямой: красный.
#[tokio::test]
async fn peernets_b40_a_refusal_restores_the_router() {
    let cases = [
        (r#""address":"192.168.78.0""#, "allow-ips"),
        (r#""network":"192.168.78.0""#, "routes"),
        (r#""network":"192.168.79.0","no":true"#, "routes"),
    ];
    for (part, step) in cases {
        let h = behind("net-back", &["192.168.76.0/24", "192.168.79.0/24"]).await;
        let m = h.started().await;
        let (file, before) = (std::fs::read(h.rig.data()).unwrap(), stands(&h));
        h.stand().refuse = vec![(part, 502)];
        take_lines();
        let (status, answer) = put(&h, json!({"remoteSubnets": ["192.168.76.0/24", "192.168.77.0/24", "192.168.78.0/24"]})).await;
        assert_eq!((status, answer["details"]["step"].as_str()), (502, Some(step)), "{answer}");
        assert!(take_lines().iter().any(|l| l.starts_with("W ") && l.contains(step)));
        assert_eq!(stands(&h), before, "{part}");
        assert_eq!(std::fs::read(h.rig.data()).unwrap(), file);
        assert_eq!(state(&h).await, "running");
        if step == "routes" {
            let told = told(&h);
            let last = |what: &str| told.iter().rposition(|t| t.starts_with(what)).unwrap();
            assert!(last("route") < last("allow"), "{told:?}");
        }
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B40: откат не удался — файл прежний, «не совпадает с записью», причина и шаг в ответе и журнале; следующее
// сохранение, даже с пустым списком, убирает остаток. Мутации: отказ отката не виден; нет отметки; `[]` при
// отметке пропускается: красный.
#[tokio::test]
async fn peernets_b40_a_failed_rollback_is_healed_by_the_next_save() {
    let h = behind("net-stuck", &[]).await;
    let m = h.started().await;
    let (file, before) = (h.file(), stands(&h));
    h.stand().refuse = vec![(r#""network":"192.168.78.0""#, 502), (r#""no":true"#, 502)];
    take_lines();
    let (status, answer) = put(&h, json!({"remoteSubnets": ["192.168.77.0/24", "192.168.78.0/24"]})).await;
    assert_eq!((status, answer["details"]["step"].as_str()), (502, Some("routes")));
    assert!(answer["message"].as_str().unwrap().contains("Вернуть прежнее на роутере не удалось"), "{answer}");
    assert!(take_lines().iter().any(|l| l.starts_with("W ") && l.contains("routes") && l.contains("Вернуть прежнее")));
    assert_eq!((h.file(), state(&h).await), (file.clone(), json!("mismatch")));
    assert_ne!(stands(&h), before);
    h.stand().refuse.clear();
    assert_eq!(put(&h, json!({"remoteSubnets": []})).await.0, 204);
    assert_eq!((h.file(), stands(&h)), (file, before));
    assert_eq!(m.stop().await, exit::OK);
}

// B5, B40: 504 — команда могла примениться: не повторяется, снимается найденное чтением, сервер «не совпадает с
// записью». 503 — не отправлено: отката и отметки нет. Мутации: `uncertain` не смотрится; откат по догадке, а не
// по чтению; откат при 503: красный.
#[tokio::test]
async fn peernets_b40_an_unanswered_step_is_not_repeated() {
    let h = behind("net-late", &[]).await;
    let m = h.started().await;
    let (file, before) = (h.file(), stands(&h));
    h.stand().refuse = vec![("/ndms/write", 503)];
    assert_eq!(put(&h, json!({"remoteSubnets": ["192.168.77.0/24"]})).await.0, 503);
    assert_eq!((h.writes().len(), state(&h).await), (1, json!("running")));
    // Занятые и «было»; третьим было бы чтение отката.
    assert_eq!(h.rig.count("GET /ndms/rci/ip/route"), 2);
    h.stand().refuse = vec![(r#""auto":true"#, 504)];
    assert_eq!(put(&h, json!({"remoteSubnets": ["192.168.77.0/24"]})).await.0, 504);
    let want = ["allow+ 192.168.77.0/24", &format!("route+ 192.168.77.0/24 {MINE}"), "route- 192.168.77.0/24", "allow- 192.168.77.0/24"];
    assert_eq!(told(&h)[1..], want);
    assert_eq!((h.file(), stands(&h)), (file, before));
    assert_eq!(state(&h).await, "mismatch");
    assert_eq!(m.stop().await, exit::OK);
}

// B40, B5: отказ шага после сетей — и сбой записи — тоже возвращает сети и адрес; ушедшая команда об имени —
// расхождение. Мутации: `returning` пропускает откат; `told` не в счёт: красный.
#[tokio::test]
async fn peernets_b40_a_later_refusal_returns_the_nets() {
    for (disk, name, wanted, state_after) in [(false, None, 502, "mismatch"), (true, None, 500, "running"), (true, Some("Дача"), 500, "mismatch")] {
        let h = behind("net-later", &["192.168.78.0/24"]).await;
        let m = h.started().await;
        let before = stands(&h);
        let mut body = json!({"name": name, "address": "10.8.0.9", "remoteSubnets": ["192.168.77.0/24"]});
        if disk {
            std::fs::remove_dir_all(h.rig.d.join("data")).unwrap();
        } else {
            body["enabled"] = json!(false);
            h.stand().refuse = vec![(r#""connect":false"#, 502)];
        }
        assert_eq!(put(&h, body).await.0, wanted);
        assert_eq!(stands(&h), before);
        assert_eq!(state(&h).await, state_after);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B17, B40: новый клиент, чей маршрут роутер не взял или чья запись не легла, не остаётся: ни пира, ни маршрута.
// Мутации: пир не снимается; маршрут остаётся при сбое записи: красный.
#[tokio::test]
async fn peernets_b17_a_refused_client_leaves_nothing() {
    for (disk, wanted) in [(false, 502), (true, 500)] {
        let h = behind("net-undo", &[]).await;
        let m = h.started().await;
        let before = stands(&h);
        if disk {
            std::fs::remove_dir_all(h.rig.d.join("data")).unwrap();
        } else {
            h.stand().refuse = vec![(r#""network":"192.168.78.0""#, 502)];
        }
        let (status, answer) = h.rig.call("POST", PEERS, r#"{"name":"Дача","remoteSubnets":["192.168.77.0/24","192.168.78.0/24"]}"#).await;
        assert_eq!(status, wanted, "{answer}");
        assert_eq!(stands(&h), before);
        assert_eq!(told(&h).last().unwrap(), "peer-");
        assert_eq!((h.rig.call("GET", PEERS.trim_end_matches("/peers"), "").await.1["peers"].as_array().unwrap().len(), state(&h).await), (1, json!("running")));
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B38: занятая сеть и непрочитанные маршруты — отказ без команд; свои сети клиента — не помеха. Мутации:
// занятость не проверяется при правке или добавлении; отказ чтения — «занятых нет»: красный.
#[tokio::test]
async fn peernets_b38_an_occupied_net_is_refused() {
    let h = behind("net-busy", &["192.168.78.0/24"]).await;
    h.stand().rci.insert("show/ip/route", json!([
        {"destination": "192.168.77.0/24", "interface": "PPPoE0"},
        {"destination": "192.168.78.0/24", "interface": "Wireguard2"},
    ]));
    let m = h.started().await;
    let body = |net: &str| json!({"name": "Дача", "remoteSubnets": [net]}).to_string();
    for (method, path) in [("POST", PEERS), ("PUT", ONE)] {
        let (status, answer) = h.rig.call(method, path, &body("192.168.77.0/25")).await;
        assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.subnet_occupied")), "{method}");
        assert_eq!(answer["details"], json!({"net": "192.168.77.0/24", "label": "маршрут через PPPoE0", "field": "remoteSubnets"}));
        assert_eq!(h.rig.call(method, path, &body("0.0.0.0/0")).await.1["details"]["field"], "remoteSubnets");
    }
    // Сеть другого клиента занята, своя — нет.
    assert_eq!(h.rig.call("POST", PEERS, &body("192.168.78.0/24")).await.1["details"]["label"], "клиент «Ноутбук» сервера «Дом»");
    h.stand().refuse = vec![("GET /ndms/rci/show/ip/route", 503)];
    assert_eq!(h.rig.call("PUT", ONE, &body("192.168.90.0/24")).await.0, 503);
    assert_eq!(h.writes(), [""; 0]);
    h.stand().refuse.clear();
    assert_eq!(put(&h, json!({"remoteSubnets": ["192.168.78.0/25"]})).await, (204, Value::Null));
    assert_eq!(m.stop().await, exit::OK);
}

// B41: маршруты — раньше пира и по метке, а не по записи; не сняты или не прочитаны — пир и запись на месте.
// Мутации: пир раньше маршрутов; сети берутся из записи; отказ маршрута не держит; `file exists` — отказ: красный.
#[tokio::test]
async fn peernets_b41_delete_takes_the_routes_first() {
    let h = behind("net-del", &["192.168.77.0/24"]).await;
    let kept = [route("Wireguard2", "192.168.78.0/24", "вручную"), route("Wireguard3", "192.168.79.0/24", MINE)];
    h.stand().routes().extend(kept.iter().cloned().chain([route("Wireguard2", "192.168.80.0/24", MINE)]));
    let m = h.started().await;
    let (file, statics) = (h.file(), h.stand().rci["ip/route"].clone());
    h.stand().rci.insert("ip/route", json!("не список"));
    assert_eq!(h.rig.call("DELETE", ONE, "").await.0, 503);
    h.stand().rci.insert("ip/route", statics);
    assert_eq!((h.writes().len(), state(&h).await), (0, json!("running")));
    h.stand().refuse = vec![(r#""network":"192.168.80.0""#, 502)];
    let (status, answer) = h.rig.call("DELETE", ONE, "").await;
    assert_eq!((status, answer["details"]["step"].as_str()), (502, Some("routes")));
    assert_eq!((h.file(), state(&h).await), (file.clone(), json!("mismatch")));
    assert_eq!(h.stand().peers["Wireguard2"].len(), 1);
    h.stand().refuse.clear();
    assert_eq!(h.rig.call("DELETE", ONE, "").await.0, 204);
    assert_eq!(told(&h), ["route- 192.168.77.0/24", "route- 192.168.80.0/24", "route- 192.168.80.0/24", "peer-"]);
    let removals: Vec<_> = h.rig.fake.requests().into_iter().filter(|r| r.body.to_string().contains("ip\":{\"route")).collect();
    assert!(removals.iter().all(|r| r.body["tolerate"].as_array().unwrap().contains(&json!("file exists"))));
    assert_eq!(h.stand().routes(), &kept);
    assert_eq!(h.file()["servers"][0]["peers"], json!([]));
    assert_eq!(m.stop().await, exit::OK);
}

// B41: отказ внутри ответа 200 — «не прочитано»: без своих маршрутов и без пира клиент ушёл бы из записи, а на роутере
// остался. Чужой непонятный маршрут удалению не мешает. Мутации: отказ в `ip/route` — «маршрутов нет»; в настройках
// интерфейса — «пиров нет»; сеть требуют у любого маршрута: красный.
#[tokio::test]
async fn peernets_b41_an_unread_router_keeps_the_client() {
    let h = behind("net-unread", &["192.168.77.0/24"]).await;
    h.stand().routes().push(json!({"interface": "PPPoE0", "gateway": "10.0.0.1"}));
    let m = h.started().await;
    let (file, statics) = (h.file(), h.stand().rci.insert("ip/route", unread()).unwrap());
    assert_eq!(h.rig.call("DELETE", ONE, "").await.0, 503);
    h.stand().rci.insert("ip/route", statics);
    let peers = h.stand().peers.remove("Wireguard2").unwrap();
    h.stand().conf.insert("Wireguard2".into(), unread());
    assert_eq!(h.rig.call("DELETE", ONE, "").await.0, 503);
    assert_eq!((told(&h), h.file(), state(&h).await), (vec![], file, json!("running")));
    h.stand().conf.clear();
    h.stand().peers.insert("Wireguard2".into(), peers);
    assert_eq!(h.rig.call("DELETE", ONE, "").await.0, 204);
    assert_eq!(told(&h), ["route- 192.168.77.0/24", "peer-"]);
    assert_eq!(m.stop().await, exit::OK);
}

// B41, B5: маршруты сняты, а команда о пире не ушла — запись на месте и сервер с ней не совпадает. Мутация:
// снятые маршруты не в счёт → красный.
#[tokio::test]
async fn peernets_b41_a_peer_left_without_routes_is_a_mismatch() {
    let h = behind("net-half", &["192.168.77.0/24"]).await;
    let m = h.started().await;
    let file = h.file();
    h.stand().refuse = vec![(r#""key":"PEER-PUBLIC","no":true"#, 503)];
    assert_eq!(h.rig.call("DELETE", ONE, "").await.0, 503);
    assert_eq!((h.file(), state(&h).await), (file, json!("mismatch")));
    assert_eq!(m.stop().await, exit::OK);
}

// B39: маршрут, который человек поставил посреди нашей правки, откат не снимает. Мутация: снимается всё, чего не
// было → красный.
#[tokio::test]
async fn peernets_b40_the_rollback_spares_a_new_foreign_route() {
    let h = behind("net-spare", &[]).await;
    let m = h.started().await;
    let (stand, manual) = (h.shared(), route("Wireguard2", "192.168.90.0/24", "вручную"));
    let theirs = manual.clone();
    h.rig.fake.on("POST", "/ndms/write", move |r| {
        if r.body.to_string().contains(r#""auto":true"#) {
            stand.lock().unwrap().routes().push(theirs.clone());
        }
    });
    h.stand().refuse = vec![(r#""auto":true"#, 502)];
    assert_eq!(put(&h, json!({"remoteSubnets": ["192.168.77.0/24"]})).await.0, 502);
    assert_eq!(h.stand().routes(), &[manual]);
    assert_eq!(told(&h)[2..], ["allow- 192.168.77.0/24"]);
    assert_eq!(m.stop().await, exit::OK);
}
