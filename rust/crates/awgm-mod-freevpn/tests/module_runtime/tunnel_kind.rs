//! Вид туннеля: у нового его называет панель, у существующего он свой (B39, B41).

use super::*;

const APPLY: &str = "/api/m/freevpn/apply";

// Мутация: `#[default]` у `Kernel` → красный; терять названный вид → красный.
#[tokio::test]
async fn new_tunnel_is_native_unless_named() {
    for (name, mode, backend, jitter) in [
        ("bare", Value::Null, "nativewg", "25"),
        ("native", json!("native"), "nativewg", "25"),
        ("kernel", json!("kernel"), "kernel", "25-35"),
    ] {
        let h = gw_module(&format!("fv-kind-{name}"), json!([])).await;
        let mut disk = h.disk::<Value>();
        disk["config"]["awg"]["timingJitter"] = json!(true);
        std::fs::write(h.data(), disk.to_string()).unwrap();
        install_scout_lines(&h, &[scout_hit("162.159.193.7:2408", 20, "FRA", "DE")]);
        let m = h.started().await;
        let (mut start, mut apply) = (json!({}), json!({"action": "create", "endpoint": "162.159.192.9:2408"}));
        if !mode.is_null() {
            start["mode"] = mode.clone();
            apply["mode"] = mode;
        }
        let gw = run_get_warp(&h, start).await;
        assert_eq!(gw["stage"], "done", "{gw}");
        let body = created_body(&h);
        assert_eq!((&body["backend"], &body["peer"]["persistentKeepalive"]), (&json!(backend), &json!(jitter)), "{name}");

        // Обычный WireGuard нативному виду не даётся, и без названного вида тоже.
        apply["protocol"] = json!("wg");
        let (s, v) = h.post(APPLY, &apply).await;
        let refused = v["code"] == "freevpn.incompatible_protocol";
        assert_eq!(refused, backend == "nativewg", "{name}: {s} {v}");
        assert_eq!(m.stop().await, exit::OK);
    }
}

// Мутация: вид по умолчанию вместо вида туннеля в `/apply` или `/export` → красный.
#[tokio::test]
async fn existing_tunnel_keeps_its_kind() {
    for (backend, mode, other) in [("kernel", "kernel", "native"), ("nativewg", "native", "kernel")] {
        let mut tun = own_warp_tunnel("162.159.192.1:2408");
        tun["backend"] = json!(backend);
        let h = gw_module(&format!("fv-kind-keep-{mode}"), json!([tun])).await;
        let mut disk = h.disk::<Value>();
        disk["tunnelAccounts"] = json!([{"tunnelMode": mode, "tunnelId": SWAP_ID, "account": disk["account"]}]);
        std::fs::write(h.data(), disk.to_string()).unwrap();
        let m = h.started().await;

        let (s, v) = h.post(APPLY, &swap_to("162.159.192.3:2408", "HEL")).await;
        assert_eq!(s, 200, "{backend}: {v}");
        let puts = put_bodies(&h);
        assert_eq!(puts.last().unwrap()["peer"]["endpoint"], "162.159.192.3:2408");
        assert!(puts.iter().all(|b| b.get("backend").is_none()), "{puts:?}");

        let export = json!({"endpoint": "162.159.192.3:2408", "targetId": SWAP_ID});
        let (s, v) = h.post("/api/m/freevpn/export", &export).await;
        assert_eq!(s, 200, "{backend}: {v}");

        // Названный чужой вид — по-прежнему отказ.
        let mut wrong = swap_to("162.159.192.4:2408", "HEL");
        wrong["mode"] = json!(other);
        let (s, v) = h.post(APPLY, &wrong).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");

        let mut plain = swap_to("162.159.192.4:2408", "HEL");
        plain["protocol"] = json!("wg");
        let (s, v) = h.post(APPLY, &plain).await;
        let refused = v["code"] == "freevpn.incompatible_protocol";
        assert_eq!(refused, backend == "nativewg", "{backend}: {s} {v}");
        assert_eq!(m.stop().await, exit::OK);
    }
}
