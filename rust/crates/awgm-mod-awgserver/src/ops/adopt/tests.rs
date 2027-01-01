//! Сервер, который завёл человек, — через ручки модуля и хук удаления.

use awgm_devkit::rig::Running;
use awgm_net::wgnl::{Keys as Secrets, PeerKeys};
use awgm_proto::exit;
use awgm_proto::log::take_lines;
use awgm_proto::ndms::{IfaceOut, WireguardOut};
use serde_json::{Value, json};

use super::*;
use crate::api::SERVERS_PATH;
use crate::fixtures::{human, iface, key, record_on};
use crate::testrig::{Keenetic, exit_iface, settings};

const ADOPT: &str = "/api/m/awgserver/adopt";
const FOREIGN: &str = "/api/m/awgserver/foreign";
const NO_ACL: &str = r#"PUT /ndms/interfaces/Wireguard2/acl {"permit":[]}"#;
const FORGET: &str = "DELETE /ndms/interfaces/Wireguard2/adopt";

/// Роутер с одним сервером [`human`]: «только интернет» поставил тоже человек.
async fn stand(name: &str, description: &str) -> Keenetic {
    let h = Keenetic::new(name, vec![iface("Wireguard2", "Wireguard", description, "10.20.0.1", "255.255.255.0"), exit_iface("PPPoE0")]).await;
    let mut rc = human();
    let peers = rc["wireguard"].as_object_mut().unwrap().remove("peer").unwrap();
    {
        let mut stand = h.stand();
        stand.peers.insert("Wireguard2".into(), peers.as_array().unwrap().clone());
        stand.conf.insert("Wireguard2".into(), rc);
        stand.egress = json!({"nat": false, "static": ["PPPoE0"], "policy": "Policy0"});
        stand.rci.insert("show/ip/policy", json!({"Policy0": {}}));
        stand.wireguard = vec![WireguardOut { peers: 2, builtin: description == BUILTIN_SERVER, ..record_on("Wireguard2", description, 51900) }];
    }
    h.wg.set_keys("nwg9", secrets());
    h
}

fn secrets() -> Secrets {
    let peer = |n, preshared: Option<u8>| PeerKeys { public_key: [n; 32], preshared: preshared.map(|n| [n; 32]) };
    Secrets { private: Some([7; 32]), peers: vec![peer(1, Some(8)), peer(2, None)] }
}

/// Принятый сервер: модуль, путь его карточки и сколько команд уже ушло.
async fn adopted(name: &str, description: &str) -> (Keenetic, Running, String, usize) {
    let h = stand(name, description).await;
    let m = h.started().await;
    let (status, answer) = post(&h).await;
    assert_eq!(status, 201, "{answer}");
    let path = format!("{SERVERS_PATH}/{}", answer["id"].as_str().unwrap());
    let sent = h.writes().len();
    (h, m, path, sent)
}

async fn post(h: &Keenetic) -> (u16, Value) {
    h.rig.call("POST", ADOPT, r#"{"ndms":"Wireguard2"}"#).await
}

async fn foreign(h: &Keenetic) -> Value {
    h.rig.call("GET", FOREIGN, "").await.1
}

fn owner(h: &Keenetic) -> Option<String> {
    h.stand().ifaces[0].owner.as_ref().map(ToString::to_string)
}

// B33, B7: роутеру не уходит ни одной команды; запись — по нему, секреты — от интерфейса, наружу они не выходят; `ip
// static` человека за модулем не числится и сам не дополняется. Мутации: любая запись роутеру; NAT не прочитан; PSK
// перепутаны; `staticNat` заполнен; `cares` без принятых; ключ в ответе или журнале: красный.
#[tokio::test]
async fn adopt_b33_writes_nothing_and_records_the_router() {
    take_lines();
    let (h, m, path, _) = adopted("adopt", "Офис").await;
    let id = path.rsplit('/').next().unwrap().to_owned();
    assert_eq!(h.writes(), [format!(r#"POST /ndms/interfaces/Wireguard2/adopt {{"ownId":"{id}"}}"#)]);
    let file = h.file();
    let peers = &file["servers"][0]["peers"];
    let public = base64(&public_key([7; 32]));
    let peer = |at: usize, name: &str, address: &str, enabled: bool, nets: Value, psk: Option<u8>| {
        let mut p = json!({"id": peers[at]["id"], "name": name, "publicKey": key(at as u8 + 1), "address": address, "enabled": enabled,
                           "dns": [], "allowedIps": [], "remoteSubnets": nets});
        if let Some(n) = psk {
            p["presharedKey"] = json!(key(n));
        }
        p
    };
    assert_eq!(
        file["servers"],
        json!([{"id": id, "name": "Офис", "mode": "wireguard", "address": "10.20.0.1", "prefix": 24, "port": 51900, "mtu": 1400,
                "privateKey": key(7), "publicKey": public, "asc": file["servers"][0]["asc"], "dns": [], "nat": "internet-only",
                "lanSegments": [], "policy": "Policy0",
                "peers": [peer(0, "Ноутбук", "10.20.0.2", true, json!(["192.168.77.0/24"]), Some(8)),
                          peer(1, "Клиент 10.20.0.3", "10.20.0.3", false, json!([]), None)]}])
    );
    assert_eq!(file["owned"], json!({&id: {"link": {"ndms": "Wireguard2", "kernel": "nwg9"}, "staticNat": [], "adopted": true}}));
    let card = h.rig.call("GET", &path, "").await.1;
    assert_eq!(json!([card["mode"], card["adopted"], card["drift"], card["state"]]), json!(["wireguard", true, [], "running"]));
    assert_eq!(card["peers"][0]["hasSecret"], false);
    let said = take_lines().join("\n") + &card.to_string();
    assert!(said.contains("Офис") && !said.contains(&key(7)) && !said.contains(&key(8)), "{said}");
    assert_eq!(foreign(&h).await, json!([]));
    assert_eq!(post(&h).await.0, 409);
    assert_eq!(owner(&h), Some(id));

    // Появился второй выход: правила человека модуль сам не дополняет.
    assert_eq!(m.stop().await, exit::OK);
    h.stand().ifaces.push(exit_iface("LTE0"));
    let m = h.started().await;
    assert_eq!(h.writes().len(), 1);
    assert_eq!(m.stop().await, exit::OK);
}

// B33: не прочитанное и неподходящее не принимается, и ядро об этом сервере забывает. Мутации: отказ без
// `unadopt`; непрочитанный PSK — «не задан»; ключ сервера — пустой: красный.
#[tokio::test]
async fn adopt_b33_refused_is_forgotten() {
    type Change = fn(&Keenetic);
    let cases: [(Change, &str); 5] = [
        (|h| h.wg.set_keys("nwg9", Secrets { private: None, ..secrets() }), "ключ сервера не прочитан"),
        (|h| h.wg.set_keys("nwg9", Secrets { peers: secrets().peers[..1].to_vec(), ..secrets() }), "PSK клиента «Клиент 10.20.0.3» не прочитан"),
        (|h| h.stand().conf.get_mut("Wireguard2").unwrap()["ip"]["address"]["address"] = json!("8.8.8.1"), "клиент «Ноутбук»"),
        (|h| {
            let mut stand = h.stand();
            stand.peers.clear();
            stand.conf.get_mut("Wireguard2").unwrap()["ip"]["address"]["address"] = json!("8.8.8.1");
        }, "не из частных сетей"),
        (|h| h.stand().conf.get_mut("Wireguard2").unwrap()["ip"] = json!({}), "не задан адрес"),
    ];
    for (i, (change, want)) in cases.into_iter().enumerate() {
        let h = stand(&format!("unfit{i}"), "Офис").await;
        change(&h);
        let m = h.started().await;
        let (status, answer) = post(&h).await;
        assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.not_adoptable")), "{answer}");
        assert!(answer["message"].as_str().unwrap().contains(want), "{want}: {answer}");
        assert!(!answer.to_string().contains(&key(7)), "{answer}");
        assert_eq!((owner(&h), h.file()), (None, Value::Null), "{want}");
        assert!(h.writes().iter().all(|w| w.contains("/adopt")), "{:?}", h.writes());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B33: обрыв между ядром и записью или файл удалён вручную: запуск снимает строки доступа модуля и забывает принятое без
// записи, сервер остаётся на роутере и в списке. Роутер молчит — ядро помнит дальше. Мутации: `strays` не зовутся;
// строки не сняты; забыто, хотя они остались → красный; что принятый не сирота — `owned.rs`.
#[tokio::test]
async fn adopt_b33_interrupted_is_back_in_the_list() {
    let h = stand("torn", "Офис").await;
    h.stand().ifaces[0].owner = Some("s-00000007".parse().unwrap());
    let m = h.started().await;
    assert_eq!(h.writes(), [NO_ACL, FORGET]);
    assert_eq!(foreign(&h).await[0]["ndms"], "Wireguard2");
    assert_eq!(m.stop().await, exit::OK);

    let h = stand("mute", "Офис").await;
    h.stand().ifaces[0].owner = Some("s-00000007".parse().unwrap());
    h.stand().refuse = vec![("/acl", 503)];
    let m = h.started().await;
    assert_eq!(h.writes(), [NO_ACL]);
    assert_eq!(m.stop().await, exit::OK);
}

// B35: «Созданы в Keenetic» — не наши серверы с клиентами и встроенный. Мутации: любое условие отбора снято;
// состояние не по `conf`: красный.
#[tokio::test]
async fn adopt_b35_list_of_foreign_servers() {
    let h = stand("list", "").await;
    {
        let mut stand = h.stand();
        let builtin = IfaceOut { conf: "disabled".into(), ..iface("Wireguard0", "Wireguard", BUILTIN_SERVER, "", "") };
        stand.ifaces.push(builtin);
        stand.wireguard.extend([
            WireguardOut { builtin: true, port: None, ..record_on("Wireguard0", BUILTIN_SERVER, 0) },
            WireguardOut { peers: 1, server: false, ..record_on("Wireguard3", "VPN", 51902) },
            WireguardOut { peers: 1, own: true, ..record_on("Wireguard4", "Дом", 51903) },
            record_on("Wireguard5", "без клиентов", 51904),
        ]);
        stand.wireguard[0].awg = true;
    }
    let m = h.started().await;
    assert_eq!(
        foreign(&h).await,
        json!([
            {"ndms": "Wireguard2", "name": "Wireguard2", "subnet": "10.20.0.1/24", "port": 51900, "peers": 2, "awg": true, "state": "running", "builtin": false},
            {"ndms": "Wireguard0", "name": BUILTIN_SERVER, "peers": 0, "awg": false, "state": "stopped", "builtin": true},
        ])
    );
    assert_eq!(h.rig.call("POST", ADOPT, r#"{"ndms":"Wireguard9"}"#).await.0, 404);
    assert_eq!(m.stop().await, exit::OK);
}

// B33: разница названа в карточке; «Взять из Keenetic» правит запись, а не роутер, и не теряет того, чего он не знает.
// Мутации: запись не меняется; ключ клиента потерян; id клиента новый; отказ разбора — поля нет: красный.
#[tokio::test]
async fn adopt_b33_take_follows_the_router() {
    let (h, m, path, _) = adopted("take", "Офис").await;
    let (status, added) = h.rig.call("POST", &format!("{path}/peers"), r#"{"name":"Планшет"}"#).await;
    assert_eq!(status, 201, "{added}");
    let (sent, before) = (h.writes().len(), h.file()["servers"][0]["peers"].clone());
    {
        let mut stand = h.stand();
        stand.conf.get_mut("Wireguard2").unwrap()["wireguard"]["listen-port"]["port"] = json!("51901");
        stand.peers.get_mut("Wireguard2").unwrap().remove(0);
        stand.ifaces[0].description = "Дача".into();
    }
    let drift = async || h.rig.call("GET", &path, "").await.1["drift"].clone();
    assert_eq!(drift().await, json!(["удалён «Ноутбук»", "порт 51900 → 51901"]));
    assert_eq!(h.rig.call("POST", &format!("{path}/take"), "").await, (204, Value::Null));
    let record = h.file()["servers"][0].clone();
    assert_eq!(json!([record["name"], record["port"], record["peers"]]), json!(["Дача", 51901, [before[1], before[2]]]));
    assert!(before[2]["privateKey"].is_string());
    assert_eq!((drift().await, h.writes().len()), (json!([]), sent));

    h.stand().peers.get_mut("Wireguard2").unwrap()[0]["allow-ips"][0]["address"] = json!("10.99.0.1");
    assert!(drift().await[0].as_str().unwrap().starts_with(&format!("клиент «{}»: ", key(2))), "{}", drift().await);
    assert_eq!(h.rig.call("POST", &format!("{path}/take"), "").await.1["code"], "awgserver.not_adoptable");
    assert_eq!(h.file()["servers"][0], record);
    assert_eq!(m.stop().await, exit::OK);
}

// B33: возвращённый остаётся на роутере и снова виден в списке; своего так не вернуть. Мутации: интерфейс снят; ядро не
// забыло; сервер панели отдан: красный.
#[tokio::test]
async fn adopt_b33_release_leaves_the_router_alone() {
    let (h, m, path, sent) = adopted("release", "Офис").await;
    assert_eq!(h.rig.call("POST", &format!("{path}/release"), "").await, (204, Value::Null));
    assert_eq!(h.writes()[sent..], [FORGET]);
    let file = h.file();
    assert_eq!((&file["servers"], &file["owned"]), (&json!([]), &json!({})));
    assert_eq!(foreign(&h).await[0]["ndms"], "Wireguard2");
    assert_eq!(m.stop().await, exit::OK);

    let h = Keenetic::two("panel").await;
    let m = h.started().await;
    for what in ["release", "take"] {
        let (status, answer) = h.rig.call("POST", &format!("{}/{what}", crate::testrig::SERVER), "").await;
        assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.not_adopted")), "{what}");
    }
    assert_eq!(h.file()["servers"].as_array().unwrap().len(), 2);
    assert_eq!(m.stop().await, exit::OK);
}

// B33: имя встроенного меняется только в панели, у остальных — и на роутере, без метки. Мутации: `is_builtin` снят в
// правке или в «Применить заново»: красный.
#[tokio::test]
async fn adopt_b33_builtin_keeps_its_description() {
    for (description, want) in [(BUILTIN_SERVER, BUILTIN_SERVER), ("Офис", "Дача")] {
        let (h, m, path, _) = adopted("names", description).await;
        let mut body = settings(&h.file()["servers"][0]);
        (body["name"], body["policy"]) = (json!("Дача"), json!("Policy0"));
        assert_eq!(h.rig.call("PUT", &path, &body.to_string()).await, (204, Value::Null));
        assert_eq!(h.file()["servers"][0]["name"], "Дача");
        assert_eq!(h.stand().ifaces[0].description, want);
        assert_eq!(h.rig.call("POST", &format!("{path}/apply"), "").await.0, 200);
        let stands = h.stand().ifaces[0].clone();
        assert_eq!((stands.description.as_str(), stands.owner.is_some()), (want, true));
        assert_eq!(h.rig.call("POST", &format!("{path}/take"), "").await.0, 204);
        assert_eq!(h.file()["servers"][0]["name"], "Дача");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B33: обычному WireGuard маскировка не пишется, не сверяется и не выдаётся. Мутации: `asc_applied` сверяет; отказ
// ручки или сигнатуры снят; правка требует маскировки: красный.
#[tokio::test]
async fn adopt_b33_plain_wireguard_has_no_masking() {
    let (h, m, path, sent) = adopted("plain", "Офис").await;
    h.stand().asc.insert("Wireguard2".into(), awgm_proto::asc::body(&crate::fixtures::data().servers[0].asc).unwrap());
    assert_eq!(h.rig.call("POST", &format!("{path}/apply"), "").await.0, 200);
    assert!(h.writes()[sent..].iter().all(|w| !w.contains("asc")), "{:?}", h.writes());
    let signed = json!({"name": "Планшет", "signature": {"profile": "x", "i1": "", "i2": "", "i3": "", "i4": "", "i5": ""}});
    for (what, body) in [("asc/generate", String::new()), ("peers", signed.to_string())] {
        let (status, answer) = h.rig.call("POST", &format!("{path}/{what}"), &body).await;
        assert_eq!((status, answer["code"].as_str()), (409, Some("awgserver.no_masking")), "{what}");
    }
    let mut body = settings(&h.file()["servers"][0]);
    (body["mtu"], body["policy"]) = (json!(1380), json!("Policy0"));
    assert_eq!(h.rig.call("PUT", &path, &body.to_string()).await, (204, Value::Null));
    body["asc"]["jc"] = json!(4);
    assert_eq!(h.rig.call("PUT", &path, &body.to_string()).await.1["details"]["field"], "asc");
    assert_eq!(m.stop().await, exit::OK);
}

// B33: после удаления в Keenetic «Восстановить» заводит обычный сервер панели: метка, прежний ключ, принятым он больше
// не числится. Мутация: `adopted` переносится на созданный → красный.
#[tokio::test]
async fn adopt_b33_restored_is_the_panels_own() {
    let (h, m, path, _) = adopted("restore", "Офис").await;
    h.stand().ifaces.remove(0);
    h.stand().rci.insert("ip/route", json!([]));
    let (status, answer) = h.rig.call("POST", &format!("{path}/apply"), "").await;
    assert_eq!(status, 200, "{answer}");
    let id = path.rsplit('/').next().unwrap();
    assert_eq!(h.file()["owned"][id].get("adopted"), None);
    assert_eq!(h.stand().ifaces.last().unwrap().description, format!("Офис [awgm:awgserver/{id}]"));
    assert!(h.writes().iter().any(|w| w.contains("private-key") && w.contains(&key(7))));
    assert_eq!(m.stop().await, exit::OK);
}

/// Открыть клиентам принятого дом.
async fn open_home(h: &Keenetic, path: &str) {
    h.stand().ifaces.push(iface("Bridge0", "Bridge", "", "192.168.1.1", "255.255.255.0"));
    let mut body = settings(&h.file()["servers"][0]);
    (body["lanSegments"], body["policy"]) = (json!(["Bridge0"]), json!("Policy0"));
    assert_eq!(h.rig.call("PUT", path, &body.to_string()).await.0, 204);
}

// B33: возвращённый не оставляет клиентам доступа, который открыла панель; роутер отказал — сервер остаётся в панели.
// Открытое правкой, которая до записи не дошла, тоже уходит. Мутации: набор не снят; снят после записи; отказ
// проглочен; снимается и тому, кто его не просил; отметка не смотрится: красный.
#[tokio::test]
async fn adopt_b33_release_closes_the_access() {
    let (h, m, path, _) = adopted("close", "Офис").await;
    open_home(&h, &path).await;
    let (sent, file) = (h.writes().len(), h.file());
    h.stand().refuse = vec![("/acl", 502)];
    let (status, answer) = h.rig.call("POST", &format!("{path}/release"), "").await;
    assert_eq!((status, &answer["details"]["step"]), (502, &json!("acl")), "{answer}");
    assert_eq!((h.writes()[sent..].to_vec(), h.file()), (vec![NO_ACL.to_owned()], file));
    h.stand().refuse.clear();
    assert_eq!(h.rig.call("POST", &format!("{path}/release"), "").await.0, 204);
    assert_eq!(h.writes()[sent + 1..], [NO_ACL, FORGET]);
    assert_eq!(h.file()["servers"], json!([]));
    assert_eq!(m.stop().await, exit::OK);

    let (h, m, path, _) = adopted("half", "Офис").await;
    h.stand().ifaces.push(iface("Bridge0", "Bridge", "", "192.168.1.1", "255.255.255.0"));
    h.stand().refuse = vec![(r#""static""#, 502)];
    let mut body = settings(&h.file()["servers"][0]);
    (body["lanSegments"], body["policy"], body["nat"]) = (json!(["Bridge0"]), json!("Policy0"), json!("none"));
    assert_eq!(h.rig.call("PUT", &path, &body.to_string()).await.1["details"]["step"], "nat");
    assert_eq!(h.file()["servers"][0]["lanSegments"], json!([]));
    let sent = h.writes().len();
    assert_eq!(h.rig.call("POST", &format!("{path}/release"), "").await.0, 204);
    assert_eq!(h.writes()[sent..], [NO_ACL, FORGET]);
    assert_eq!(m.stop().await, exit::OK);
}

// B33, B23: «только интернет» поставил человек. Правка без смены режима, «Применить заново» и новый запуск его `ip
// static` не трогают; смена режима в панели снимает все. Мутации: стоящее не взято за своё; взято и без смены режима;
// взято в «Применить заново»: красный.
#[tokio::test]
async fn adopt_b33_changed_nat_takes_all_static() {
    for (nat, on) in [("none", false), ("full", true)] {
        let h = stand(nat, "Офис").await;
        h.stand().ifaces.push(iface("OpkgTun5", "OpkgTun", "", "", ""));
        h.stand().egress["static"] = json!(["PPPoE0", "OpkgTun5"]);
        let m = h.started().await;
        let id = post(&h).await.1["id"].as_str().unwrap().to_owned();
        let path = format!("{SERVERS_PATH}/{id}");
        let bound = || {
            let stand = h.stand();
            stand.bound.get("Wireguard2").unwrap_or(&stand.egress).clone()
        };
        let mut body = settings(&h.file()["servers"][0]);
        (body["mtu"], body["policy"]) = (json!(1380), json!("Policy0"));
        assert_eq!(h.rig.call("PUT", &path, &body.to_string()).await.0, 204);
        let (status, said) = h.rig.call("POST", &format!("{path}/apply"), "").await;
        assert_eq!((status, &said["left"][0]["name"]), (200, &json!("OpkgTun5")), "{said}");
        assert_eq!(m.stop().await, exit::OK);
        let m = h.started().await;
        assert_eq!(bound()["static"], json!(["PPPoE0", "OpkgTun5"]));

        body["nat"] = json!(nat);
        assert_eq!(h.rig.call("PUT", &path, &body.to_string()).await, (204, Value::Null));
        assert_eq!((&bound()["static"], &bound()["nat"]), (&json!([]), &json!(on)));
        assert_eq!(h.file()["owned"][&id]["staticNat"], json!([]));
        let sent = h.writes().len();
        assert_eq!(h.rig.call("POST", &format!("{path}/apply"), "").await.1["left"], json!([]));
        assert!(h.writes()[sent..].iter().all(|w| !w.contains(r#""static""#) && !w.contains(r#""nat""#)), "{:?}", h.writes());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B33, L5: хук удаления принятого не касается — ни команд, ни правки файла. Поставленный снова модуль показывает его
// своим, один раз, с прежними ключами клиентов, а среди заведённых в Keenetic его нет. Мутации: `strip` или пустой
// набор принятому; запись убрана: красный.
#[tokio::test]
async fn adopt_b33_uninstall_leaves_the_server() {
    let (h, m, path, _) = adopted("hook", "Офис").await;
    open_home(&h, &path).await;
    assert_eq!(h.rig.call("POST", &format!("{path}/peers"), r#"{"name":"Планшет"}"#).await.0, 201);
    assert_eq!(m.stop().await, exit::OK);
    let (sent, file) = (h.rig.requests().len(), h.file());
    let env = h.rig.env.clone();
    assert_eq!(crate::uninstall::run(move |k| env.get(k).cloned()).await, exit::OK);
    assert_eq!((h.rig.requests().len(), h.file()), (sent, file));

    let writes = h.writes().len();
    let m = h.started().await;
    let (all, card) = (h.rig.call("GET", SERVERS_PATH, "").await.1, h.rig.call("GET", &path, "").await.1);
    assert_eq!((all.as_array().unwrap().len(), &card["adopted"], &card["state"]), (1, &json!(true), &json!("running")), "{all}");
    assert_eq!(h.file()["servers"][0]["peers"][2]["privateKey"].as_str().map(str::len), Some(44));
    assert_eq!((foreign(&h).await, h.writes().len()), (json!([]), writes));
    assert_eq!(m.stop().await, exit::OK);
}
