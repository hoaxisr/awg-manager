//! `POST /account/license` с `tunnelId` (B91).

use super::*;

const PUT_AND_GET: &str = r#"#!/bin/sh
read -r line
case "$line" in
  *'"method":"POST"'*) printf '{"status":503,"headers":{}}\n' ;;
  *) printf '{"status":200,"headers":{}}\n{"account_type":"unlimited","warp_plus":true}\n' ;;
esac
"#;

/// Туннель `id` с ключом `account`, созданный модулем.
fn alive(id: &str, account: &WarpAccount) -> Value {
    let mut t = support::tunnel_json(id, id, "162.159.192.1:2408", Some("freevpn"));
    t["publicKey"] = json!(account.public_key);
    t
}

#[tokio::test]
async fn license_by_tunnel_id_reaches_its_slot_and_not_the_state() {
    let mut h = H::new("fv-lic-http").await;
    h.install_fake_fetch(PUT_AND_GET);
    let primary = sample_acct("prim", "tok-prim", [41u8; 32]);
    let own_account = sample_acct("ded", "tok-ded", [42u8; 32]);
    h.seed(&dead_and_dedicated(primary.clone(), own_account.clone()));
    h.fake.rule("GET", "/tunnels", 200, json!([alive("t-dead22", &primary), alive("t-ded222", &own_account)]));
    let _m = h.started().await;

    let (status, card) = h
        .post("/api/m/freevpn/account/license", &json!({"tunnelId": "t-ded222", "license": "KEY-SECRET"}))
        .await;
    assert_eq!((status, card["warpPlus"].as_bool()), (200, Some(true)), "{card}");

    let (_, state) = h.get("/api/m/freevpn/state").await;
    let own = state["tunnelAccounts"]
        .as_array()
        .unwrap()
        .iter()
        .find(|t| t["tunnelId"] == "t-ded222")
        .unwrap();
    assert_eq!(own["account"]["warpPlus"], true, "{state}");
    assert_eq!(state["account"]["warpPlus"], false, "{state}");
    assert!(!format!("{card}{state}").contains("KEY-SECRET"));
}

// Занят ключ того слота, куда пишут, а не рабочего: туннеля подключения в ядре уже нет, его запись
// ещё не сведена, и скан идёт запасным аккаунтом с тем же ключом.
#[tokio::test]
async fn license_waits_for_the_scan_of_its_own_key() {
    let mut h = H::new("fv-lic-busy").await;
    h.install_fake_fetch(PUT_AND_GET);
    h.install_fake_warpscout("#!/bin/sh\ncat >/dev/null\nexec sleep 30\n");
    let primary = sample_acct("prim", "tok-prim", [43u8; 32]);
    let spare = sample_acct("spare", "tok-spare", [44u8; 32]);
    let mut data = dead_and_dedicated(primary.clone(), spare.clone());
    data.scan_account = Some(spare.clone());
    h.seed(&data);
    h.fake.rule("GET", "/tunnels", 200, json!([alive("t-dead22", &primary), alive("t-ded222", &spare)]));
    let _m = h.started().await;
    h.fake.rule("GET", "/tunnels", 200, json!([alive("t-dead22", &primary)]));
    let (status, scan) = h
        .post("/api/m/freevpn/scan/start", &json!({"endpoints": ["162.159.192.5:2408"]}))
        .await;
    assert_eq!(status, 200, "{scan}");

    let (status, err) = h
        .post("/api/m/freevpn/account/license", &json!({"tunnelId": "t-ded222", "license": "KEY"}))
        .await;

    assert_eq!((status, err["code"].as_str()), (409, Some("freevpn.key_in_use")), "{err}");
}
