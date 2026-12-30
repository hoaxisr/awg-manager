//! Подсказки окна клиента.

use awgm_proto::exit;
use serde_json::{Value, json};

use crate::fixtures::{iface, server};
use crate::testrig::{Keenetic, SERVER};

// B17, B42: свободный адрес, выбранные у сервера сегменты, DNS из запроса — `/32`; без него — как у `.conf`: сервера,
// иначе роутер. Кривой DNS — 400, роутер молчит — отказ. Мутации: все сегменты вместо выбранных; `dns` не прочитан или
// не раскодирован; DNS сервера или роутера потерян; отказ списка — пустой список: красный.
#[tokio::test]
async fn peer_options_b42_for_the_window() {
    let bridge = |id: &str, address: &str| iface(id, "Bridge", "", address, "255.255.255.0");
    let mut full = server();
    // /30: единственный адрес клиента занят.
    (full["id"], full["prefix"], full["dns"]) = (json!("s-00000002"), json!(30), json!(["192.168.1.7"]));
    let h = Keenetic::new("window", vec![bridge("Bridge0", "192.168.1.1"), bridge("Bridge1", "192.168.2.1")]).await;
    let h = h.with(json!([server(), full]), json!({}));
    let m = h.started().await;
    let get = async |path: &str, query: &str| h.rig.call("GET", &format!("{path}/peer-options{query}"), "").await;
    let hosts = |answer: &Value| -> Vec<String> {
        let all = answer["allButHome"].as_array().unwrap().iter().map(|n| n.as_str().unwrap().to_owned());
        all.filter(|n| n.ends_with("/32")).collect()
    };

    let (status, answer) = get(SERVER, "?dns=192.168.1.53%2C8.8.8.8,2001%3Adb8%3A%3a1").await;
    assert_eq!((status, &answer["address"]), (200, &json!("10.8.0.3")), "{answer}");
    assert_eq!(answer["homeOnly"], json!(["10.8.0.0/24", "192.168.1.0/24", "198.18.0.0/15"]));
    assert_eq!(hosts(&answer), ["192.168.1.53/32"]);
    assert_eq!(answer["allButHome"].as_array().unwrap().last(), Some(&json!("::/0")));

    assert_eq!(hosts(&get(SERVER, "").await.1), ["192.168.1.1/32"]);
    let (_, answer) = get("/api/m/awgserver/servers/s-00000002", "?dns=").await;
    assert_eq!((answer.get("address"), hosts(&answer)), (None, vec!["192.168.1.7/32".to_owned()]));

    for wrong in ["?dns=dns.google", "?dns=1.1.1.1%0APostUp"] {
        assert_eq!(get(SERVER, wrong).await.0, 400, "{wrong}");
    }
    assert_eq!(get("/api/m/awgserver/servers/s-00000009", "").await.0, 404);
    h.stand().refuse = vec![("GET /ndms/interfaces", 503)];
    assert_eq!(get(SERVER, "").await.0, 503);
    assert_eq!(h.writes(), [""; 0]);
    assert_eq!(m.stop().await, exit::OK);
}
