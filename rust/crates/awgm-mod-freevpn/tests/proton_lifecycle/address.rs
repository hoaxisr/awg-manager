//! Занятый адрес `10.2.0.2` (B85).

use super::*;
use super::path::{create_request, parent_tunnel, started_with};

// B85: чем занят адрес, сказано до команд ядру: туннелем ядра, подключением роутера, неизвестно чем.
// Мутации: не звать `check_address_free`; не спрашивать список роутера → красный.
#[tokio::test]
async fn proton_create_names_who_holds_the_address() {
    let mut taken = parent_tunnel("t-takeen", "Старый Proton", "kernel", false);
    taken["interface"]["addresses"] = json!(["10.2.0.2/32"]);
    let wireguard = |description: &str| {
        json!([{"id": "Wireguard2", "type": "Wireguard", "description": description, "kernel": "nwg2",
            "state": "down", "conf": "disabled", "linkUp": false, "address": "10.2.0.2"}])
    };
    for (case, tunnels, ifaces, named) in [
        ("core", json!([taken]), json!([]), json!(["Старый Proton"])),
        ("router", json!([]), wireguard("Мой Proton"), json!(["Мой Proton (Wireguard2)"])),
        ("bare", json!([]), wireguard(""), json!(["Wireguard2"])),
        ("unknown", json!([]), json!([]), Value::Null),
    ] {
        let h = H::with_clock(&format!("fv-p-addr-{case}"), 1_700_000_000).await;
        h.iface_ipv4.lock().unwrap().push("10.2.0.2".to_owned());
        h.fake.rule("GET", "/ndms/interfaces", 200, ifaces);
        let m = started_with(&h, tunnels).await;
        let mut posts = h.hits("POST", "/tunnels");
        let (s, v) = h.post("/api/m/freevpn/apply", &create_request(json!("auto"))).await;
        assert_eq!((s, v["code"].as_str()), (409, Some("freevpn.address_in_use")), "{case}: {v}");
        assert_eq!(v["details"]["tunnels"], named, "{case}: {v}");
        let name = named[0].as_str().unwrap_or("подключением роутера");
        assert!(v["message"].as_str().unwrap().contains(name), "{case}: {v}");
        assert!(posts.try_recv().is_err(), "{case}: до ядра дошла команда");
        assert_eq!(m.stop().await, exit::OK);
    }
}
