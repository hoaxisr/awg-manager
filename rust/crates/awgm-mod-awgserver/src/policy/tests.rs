//! Политика через правку сервера.

use awgm_proto::exit;
use serde_json::{Value, json};

use crate::fixtures::{ours, owned, server};
use crate::testrig::{Keenetic, SERVER, settings};

/// Сервер с политикой `recorded`; на роутере стоит `bound`.
async fn stand(name: &str, recorded: Option<&str>, bound: Option<&str>) -> Keenetic {
    let mut record = server();
    let mut egress = json!({"nat": false, "static": []});
    if let Some(p) = recorded {
        record["policy"] = json!(p);
    }
    if let Some(p) = bound {
        egress["policy"] = json!(p);
    }
    let h = Keenetic::new(name, vec![ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.8.0.1")]).await;
    let h = h.with(json!([record]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    h.stand().egress = egress;
    h.stand().rci.insert("show/ip/policy", json!({"Policy0": {"description": "Дети"}, "Policy1": {}}));
    h
}

async fn choose(h: &Keenetic, policy: Option<&str>) -> (u16, Value) {
    let mut body = settings(&h.file()["servers"][0]);
    if let Some(p) = policy {
        body["policy"] = json!(p);
    }
    h.rig.call("PUT", SERVER, &body.to_string()).await
}

fn policy(told: Value) -> Vec<String> {
    vec![format!("POST /ndms/write [{}]", json!({"ip": {"hotspot": {"policy": told}}}))]
}

// B24а: привязка, замена и снятие одной командой; роутер уже такой — команды нет; не прислана — снята. Мутации:
// команда при совпадении; снятие не посылается; запись не обновлена: красный.
#[tokio::test]
async fn policy_b24a_binds_and_unbinds() {
    let bind = |id: &str| policy(json!({"interface": "Wireguard2", "policy": id}));
    let cases = [
        (None, None, Some("Policy0"), bind("Policy0")),
        (Some("Policy0"), Some("Policy0"), Some("Policy1"), bind("Policy1")),
        (Some("Policy0"), Some("Policy0"), None, policy(json!({"interface": "Wireguard2", "no": true}))),
        (None, Some("Policy0"), Some("Policy0"), vec![]),
        // Политику удалили в роутере вместе с привязкой.
        (Some("Policy9"), None, None, vec![]),
    ];
    for (recorded, bound, wanted, want) in cases {
        let h = stand("policy", recorded, bound).await;
        let m = h.started().await;
        assert_eq!(choose(&h, wanted).await, (204, Value::Null), "{recorded:?} → {wanted:?}");
        assert_eq!(h.writes(), want, "{recorded:?} → {wanted:?}");
        assert_eq!(h.file()["servers"][0].get("policy"), wanted.map(|p| json!(p)).as_ref());
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B24а: незнакомая политика и непрочитанный список — отказ без команд; прежняя, не менявшаяся, другой правке не
// мешает, даже если её больше нет. Мутации: `known` снят или спрашивается всегда; отказ чтения или внутри ответа — «политики нет»:
// красный.
#[tokio::test]
async fn policy_b24a_the_name_is_checked_first() {
    let h = stand("unknown", Some("Policy9"), None).await;
    let m = h.started().await;
    let (status, answer) = choose(&h, Some("Policy7")).await;
    assert!(status == 400 && answer["message"].as_str().unwrap().contains("Policy7"), "{answer}");
    h.stand().rci.insert("show/ip/policy", awgm_devkit::unread());
    assert_eq!(choose(&h, Some("Policy0")).await.0, 503);
    h.stand().rci.remove("show/ip/policy");
    assert_eq!(choose(&h, Some("Policy0")).await.0, 404);
    assert_eq!(h.writes(), [""; 0]);
    let mut body = settings(&h.file()["servers"][0]);
    body["policy"] = json!("Policy9");
    (body["mtu"], body["nat"]) = (json!(1400), json!("none"));
    assert_eq!(h.rig.call("PUT", SERVER, &body.to_string()).await.0, 204);
    assert_eq!(m.stop().await, exit::OK);
}
