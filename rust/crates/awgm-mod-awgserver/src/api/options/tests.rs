//! Подсказки формы.

use awgm_proto::ndms::WireguardOut;
use serde_json::{Value, json};

use crate::fixtures::{SHOW_IP_POLICY, SHOW_IP_ROUTE, iface, ours, owned, record_on, server};
use crate::testrig::Keenetic;

const OPTIONS: &str = "/api/m/awgserver/options";

// B13, B44: второму серверу — следующие подсеть и порт; сегменты и политики — как на роутере сейчас.
// Мутации: своя подсеть не занята; маршруты настроек не в счёте; не-мост в сегментах; метка в имени;
// политика без описания без имени; список роутера из кэша; отказ чтения политик роняет форму или
// молчит: красный.
#[tokio::test]
async fn options_b13_for_the_second_server() {
    let ifaces = vec![
        ours("Wireguard2", "Дом", "s-0a1b2c3d", "10.10.0.1"),
        iface("Bridge0", "Bridge", "Home", "192.168.0.1", "255.255.255.0"),
        iface("Bridge1", "Bridge", "", "", ""),
        iface("PPPoE0", "PPPoE", "", "93.184.216.34", "255.255.255.255"),
    ];
    let mut record = server();
    record["address"] = json!("10.10.0.1");
    let h = Keenetic::new("options", ifaces).await.with(json!([record]), json!({"s-0a1b2c3d": owned("Wireguard2", "nwg3")}));
    let json = |s: &str| serde_json::from_str::<Value>(s).unwrap();
    let mut policies = json(SHOW_IP_POLICY);
    policies["Policy7"] = json!({"description": ""});
    let statics = json!([{"network": "10.20.0.0", "mask": "255.255.255.0", "interface": "Wireguard9"}]);
    h.stand().rci.extend([("show/ip/route", json(SHOW_IP_ROUTE)), ("show/ip/policy", policies), ("ip/route", statics)]);
    // Порт записи роутера перешагивается; записи без порта не мешают.
    h.stand().wireguard = vec![record_on("Wireguard9", "VPN", 51821), WireguardOut { port: None, ..record_on("Wireguard4", "", 0) }];
    let m = h.started().await;
    let before = h.rig.requests().len();
    let want = json!({
        "subnet": "10.30.0.0/24", "port": 51822, "segments": [{"id": "Bridge0", "name": "Home", "subnet": "192.168.0.0/24"}],
        "policies": [{"id": "Policy0", "name": "Test"}, {"id": "Policy7", "name": "Policy7"}],
        "endpointHost": "93.184.216.34", "routerDns": "192.168.0.1", "modes": ["2.0", "3.1"]
    });
    assert_eq!(h.rig.call("GET", OPTIONS, "").await, (200, want));
    assert_eq!(h.rig.fake.requests()[before].query, "fresh=true");
    // Политики не прочитались — форма есть, причина названа.
    for (answer, code) in [(Some(awgm_devkit::unread()), "unavailable"), (None, "not_found")] {
        h.stand().rci.remove("show/ip/policy");
        h.stand().rci.extend(answer.map(|a| ("show/ip/policy", a)));
        let (status, answer) = h.rig.call("GET", OPTIONS, "").await;
        assert_eq!(json!([status, answer["policies"], answer["policiesReason"]["code"], answer["port"]]), json!([200, [], code, 51822]));
    }
    // Порты не прочитались — подсказывать нечего.
    h.stand().refuse = vec![("GET /ndms/wireguard", 503)];
    assert_eq!(h.rig.call("GET", OPTIONS, "").await.0, 503);
    h.stand().refuse.clear();
    // Занятое не прочиталось — подсказывать нечего.
    h.stand().rci.remove("ip/route");
    assert_eq!(h.rig.call("GET", OPTIONS, "").await.0, 404);
    assert_eq!(h.writes(), Vec::<String>::new());
    assert_eq!(m.stop().await, awgm_proto::exit::OK);
}
