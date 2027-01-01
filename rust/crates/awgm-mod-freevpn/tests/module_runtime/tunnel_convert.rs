//! Туннель перевели в другой вид: id прежний, вид и интерфейс другие (B16, B86).

use std::os::unix::fs::MetadataExt;

use super::*;

/// Перевод в ядре: тот же туннель средствами Keenetic, на интерфейсе `kernel`.
fn convert(h: &H, kernel: &str) {
    core_set(h, SWAP_ID, |t| {
        t["backend"] = json!("nativewg");
        t["link"] = json!({"ndms": "Wireguard1", "kernel": kernel});
    });
}

// B16, B68: регистрация осталась туннелю — новый ключ сменяет её, а не ложится второй, лицензия переносится
// с неё же. Мутация: искать запись по виду и id в `set_tunnel_account` либо в `swap_with_new_key` → красный.
#[tokio::test]
async fn converted_tunnel_renews_its_own_key() {
    let mut h = deaf_module("fv-convert-key").await;
    edit_disk(&h, |d| {
        let old = &mut d["tunnelAccounts"][0]["account"];
        (old["license"], old["warpPlus"]) = (json!("LIC-TUN"), json!(true));
    });
    convert(&h, "nwg1");
    let fetch = license_registrar(&mut h);
    install_scout_lines(&h, &three_hits());
    let (m, mut events) = started_down(&h).await;
    assert_swapped(&auto_end(&h, &mut events).await);
    assert_eq!(fates(&h), ids(&[NEW], &[], &[], &[OLD_KEY]));
    assert!(fetch.calls().iter().any(|c| c["body"].as_str().is_some_and(|b| b.contains("LIC-TUN"))));
    assert_eq!(m.stop().await, exit::OK);
}

// B16, B18, B45: по записи туннель остаётся WARP, держит ключ и отдаёт `.conf`. Ключа ядро не назвало, пир не
// штатный — запись здесь единственный след. Мутация: искать по виду и id в снимке, `owners_of_keys` либо
// `export_tunnel_conf` → красный.
#[tokio::test]
async fn converted_tunnel_keeps_its_account() {
    let h = gw_module("fv-convert-account", json!([own_warp_tunnel(OLD)])).await;
    edit_disk(&h, |d| {
        d["owned"] = json!([SWAP_ID]);
        d["tunnelAccounts"] = json!([{"tunnelMode": "kernel", "tunnelId": SWAP_ID, "account": d["account"]}]);
    });
    convert(&h, "nwg1");
    core_set(&h, SWAP_ID, |t| {
        t.as_object_mut().unwrap().remove("publicKey");
        t["peer"]["publicKey"] = json!("другой пир");
    });
    let m = h.started().await;
    let (_, targets) = h.get("/api/m/freevpn/targets").await;
    assert_eq!((&targets["targets"][0]["mode"], &targets["targets"][0]["isWarp"]), (&json!("native"), &json!(true)));
    let (s, v) = h.post("/api/m/freevpn/export", &json!({"endpoint": OLD, "targetId": SWAP_ID})).await;
    assert_eq!(s, 200, "{v}");
    let (s, v) = h.post("/api/m/freevpn/account/delete", &json!({})).await;
    assert_eq!((s, &v["details"]["tunnels"]), (409, &json!(["WARP HEL"])), "{v}");
    assert_eq!(m.stop().await, exit::OK);
}

/// Пути из настроек на диске: сканера, запросов к Cloudflare и к Proton.
fn paths(h: &H) -> [Value; 3] {
    let config = &h.disk::<Value>()["config"];
    [&config["scanInterface"], &config["warpApiRoute"]["ifname"], &config["protonApiRoute"]["ifname"]].map(Value::clone)
}

// B86: имена в настройках идут за туннелем; чужое имя прежнее; не менялось или интерфейса пока нет — файл не
// пишется. Мутации: пропустить любое из трёх полей / забывать имя туннеля без интерфейса / не запоминать новое
// имя → красный.
#[tokio::test]
async fn settings_follow_the_converted_tunnel() {
    let h = gw_module("fv-convert-iface", json!([own_warp_tunnel(OLD)])).await;
    edit_disk(&h, |d| {
        let route = json!({"ifname": "opkgtun3", "dns": ["1.1.1.1"]});
        d["config"]["scanInterface"] = json!("opkgtun3");
        (d["config"]["warpApiRoute"], d["config"]["protonApiRoute"]) = (route.clone(), route);
    });
    let m = h.started().await;
    let mut events = h.hits("POST", "/events");
    let mut told = async || {
        changed(&h, SWAP_ID);
        wait_event_reason(&mut events, "tunnel_changed").await;
    };
    let inode = || std::fs::metadata(h.data()).unwrap().ino();
    let before = inode();
    told().await;
    core_set(&h, SWAP_ID, |t| t["link"] = Value::Null);
    told().await;
    assert_eq!((inode(), paths(&h)), (before, ["opkgtun3"; 3].map(|n| json!(n))));

    convert(&h, "nwg1");
    told().await;
    assert_eq!(paths(&h), ["nwg1"; 3].map(|n| json!(n)));
    assert_eq!(h.disk::<Value>()["config"]["warpApiRoute"]["dns"], json!(["1.1.1.1"]));

    let (s, v) = h.post("/api/m/freevpn/config", &json!({"scanInterface": "eth3"})).await;
    assert_eq!(s, 200, "{v}");
    convert(&h, "nwg2");
    told().await;
    assert_eq!(paths(&h), ["eth3", "nwg2", "nwg2"].map(|n| json!(n)));
    assert_eq!(m.stop().await, exit::OK);
}
