use awgm_proto::exit;
use awgm_proto::log::take_lines;
use serde_json::{Value, json};

use super::*;
use crate::fixtures::iface;
use crate::testrig::Keenetic;

async fn hook(h: &Keenetic) -> u8 {
    let env = h.rig.env.clone();
    run(move |k| env.get(k).cloned()).await
}

/// Два сервера с привязками.
async fn two(name: &str) -> Keenetic {
    let h = Keenetic::two(name).await;
    h.stand().egress = json!({"nat": true, "static": ["PPPoE0", "LTE0"], "policy": "Policy0"});
    h
}

fn route(net: &str, on: &str, comment: &str) -> Value {
    json!({"network": net, "mask": "255.255.255.0", "interface": on, "comment": comment})
}

fn unbound(on: &str) -> String {
    let exits = ["PPPoE0", "LTE0"].map(|to| format!(r#"{{"ip":{{"static":[{{"interface":"{on}","no":true,"to-interface":"{to}"}}]}}}}"#));
    format!(
        r#"POST /ndms/write [{},{},{{"ip":{{"nat":[{{"interface":"{on}","no":true}}]}}}},{{"ip":{{"hotspot":{{"policy":{{"interface":"{on}","no":true}}}}}}}}]"#,
        exits[0], exits[1]
    )
}

fn errors() -> Vec<String> {
    take_lines().into_iter().filter(|l| l.starts_with("E ")).collect()
}

// L5, B41: по каждому серверу — маршруты клиентов по метке и привязки, что назвал роутер; интерфейсы, запись и
// чужое не трогаются; повторный запуск — ни одной записи. Мутации: снимается интерфейс; только первый сервер;
// маршрут без метки или чужого интерфейса снят; второй запуск пишет; файл меняется: красный.
#[tokio::test]
async fn uninstall_l5_takes_what_the_metka_does_not_find() {
    let h = two("hook").await;
    h.stand().routes().extend([
        route("192.168.77.0", "Wireguard2", "awgm-peer:PEER-PUB"),
        route("192.168.78.0", "Wireguard2", "вручную"),
        route("192.168.79.0", "Wireguard9", "awgm-peer:PEER-PUB"),
    ]);
    let file = h.file();
    take_lines();
    assert_eq!(hook(&h).await, exit::OK);
    let unroute = r#"POST /ndms/write [{"ip":{"route":{"interface":"Wireguard2","mask":"255.255.255.0","network":"192.168.77.0","no":true}}}]"#;
    assert_eq!(h.writes(), [unroute.to_owned(), unbound("Wireguard2"), unbound("Wireguard3")]);
    assert_eq!(errors(), Vec::<String>::new());
    assert_eq!(h.file(), file);
    assert_eq!(hook(&h).await, exit::OK);
    assert_eq!(h.writes().len(), 3);
}

// L5: интерфейса нет или метка не наша — о нём ни одной команды, чужой `ip static` на месте. Мутации: команды по
// номеру из записи; отсутствующий интерфейс — отказ: красный.
#[tokio::test]
async fn uninstall_l5_leaves_a_foreign_interface() {
    let h = two("foreign").await;
    h.stand().ifaces = vec![iface("Wireguard2", "Wireguard", "Дом", "10.8.0.1", "255.255.255.0")];
    assert_eq!(hook(&h).await, exit::OK);
    assert_eq!(h.writes(), Vec::<String>::new());
}

// L5: роутер молчит или отказал — код 1 и строка `E`; остальные серверы обработаны. Мутации: первый отказ
// обрывает; код 0; устаревший список принят за «нет на роутере»; без строки: красный.
#[tokio::test]
async fn uninstall_l5_a_refusal_does_not_stop_the_others() {
    let h = two("refused").await;
    h.stand().refuse = vec![(r#"[{"ip":{"static":[{"interface":"Wireguard2""#, 503)];
    take_lines();
    assert_eq!(hook(&h).await, FAILED);
    assert_eq!(h.writes(), [unbound("Wireguard2"), unbound("Wireguard3")]);
    let lines = errors();
    assert!(lines.len() == 1 && lines[0].contains("s-0a1b2c3d") && lines[0].contains("unbind"), "{lines:?}");

    let h = two("stale").await;
    let known = h.stand().ifaces.clone();
    // Ядро знает список без наших меток, а роутер не отвечает.
    h.stand().stale = Some(known.into_iter().map(|mut i| { i.description = String::new(); i }).collect());
    assert_eq!(hook(&h).await, FAILED);
    assert_eq!(h.writes(), Vec::<String>::new());
    assert_eq!(errors().len(), 2);

    let h = two("mute").await;
    h.answer_instead("GET", "/ndms/interfaces", 503, json!({"code": "unavailable", "message": "молчит"}));
    assert_eq!(hook(&h).await, FAILED);
    assert_eq!(h.writes(), Vec::<String>::new());
    assert_eq!(errors().len(), 1);
}

// L5: серверов нет — роутер не спрашивается; негодный файл — отказ 78. Мутация: читается список: красный.
#[tokio::test]
async fn uninstall_l5_nothing_to_take() {
    let h = Keenetic::new("none", Vec::new()).await;
    assert_eq!(hook(&h).await, exit::OK);
    assert_eq!(h.rig.requests(), Vec::<String>::new());
    std::fs::write(h.rig.data(), "чужое").unwrap();
    assert_eq!(hook(&h).await, exit::CONFIG);
}
