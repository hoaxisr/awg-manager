use super::*;
use awgm_proto::events::HookName;

// B40: хук интерфейса меняет список подключений — странице говорят перечитать его.
#[tokio::test]
async fn iface_changed_invalidates_connections() {
    let h = H::new("fv-wan-events").await;
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    for hook in [HookName::IfCreated, HookName::IfLayerChanged, HookName::IfIpChanged, HookName::IfDestroyed] {
        h.fake.emit(CoreEvent::IfaceChanged { id: "PPPoE0".into(), hook });
        loop {
            let ev = recv_timeout(&mut events, "инвалидация по хуку интерфейса").await;
            if ev.body["resource"] == RESOURCE_STATE && ev.body["reason"] == "iface_changed" {
                break;
            }
        }
    }
    assert_eq!(m.stop().await, exit::OK);
}

// B40: VLAN без адреса, названный в `scanInterface`, остаётся в списке неработающим.
#[tokio::test]
async fn chosen_vlan_without_address_stays_listed_as_down() {
    let h = H::new("fv-wan-vlan").await;
    h.install_fake_warpscout("#!/bin/sh\ncat >/dev/null\n");
    h.fake.rule(
        "GET",
        "/ndms/interfaces",
        200,
        json!([{"id": "GigabitEthernet0/Vlan9", "type": "Vlan", "description": "ISP VLAN", "state": "up",
                "linkUp": true, "conf": "running", "address": "", "kernel": "eth3.9"}]),
    );
    let account = Some(sample_acct("vlan-prim", "tok-vlan", [66u8; 32]));
    let initial = ModuleData { schema: DATA_SCHEMA_VERSION, account, ..ModuleData::default() };
    std::fs::write(h.data(), serde_json::to_vec_pretty(&initial).unwrap()).unwrap();
    let m = h.started().await;

    let (_, tgt) = h.get("/api/m/freevpn/targets").await;
    assert_eq!(tgt["routes"], json!([]), "невыбранный безадресный VLAN — не подключение");

    let (s, _) = h.post("/api/m/freevpn/config", &json!({"scanInterface": "eth3.9"})).await;
    assert_eq!(s, 200);
    let (_, tgt) = h.get("/api/m/freevpn/targets").await;
    let route = &tgt["routes"][0];
    assert_eq!((&route["name"], &route["label"], &route["up"]), (&json!("eth3.9"), &json!("ISP VLAN"), &json!(false)), "{tgt}");
    let (s, e) = h.post("/api/m/freevpn/scan/start", &json!({"endpoints": ["162.159.192.5:2408"]})).await;
    assert_eq!(s, 409, "{e}");
    assert!(e["message"].as_str().unwrap_or_default().contains("не работает"), "{e}");

    assert_eq!(m.stop().await, exit::OK);
}
