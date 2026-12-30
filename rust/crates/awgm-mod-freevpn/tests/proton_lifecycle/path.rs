//! Через что идёт туннель ProtonVPN: `wan` при создании (B81).

use super::*;

/// Туннель WARP, через который пойдёт ProtonVPN.
pub(super) fn parent_tunnel(id: &str, name: &str, backend: &str, owned: bool) -> Value {
    let (_, key) = keypair_from_secret_bytes([201u8; 32]);
    let mut t = proton_tunnel_json(id, name, &key, WARP_PEER_PUBLIC_KEY, "162.159.192.1:2408", owned, 0);
    t["backend"] = json!(backend);
    t["interface"]["addresses"] = json!(["172.16.0.2/32"]);
    t["link"] = json!({"ndms": "Wireguard3", "kernel": "nwg3"});
    t
}

/// Тело создания туннеля ProtonVPN на первом сервере списка.
pub(super) fn create_request(wan: Value) -> Value {
    json!({
        "provider": "proton",
        "action": "create",
        "mode": "native",
        "endpoint": "203.0.113.10:51820",
        "wan": wan
    })
}

/// Модуль с учётной записью и туннелями `tunnels` в ядре.
pub(super) async fn started_with(h: &H, tunnels: Value) -> Running {
    seed_proton(h, sample_free_proton(116, 1_700_600_000, 1_700_500_000, 1_700_000_000));
    h.fake.rule("GET", "/tunnels", 200, tunnels);
    h.fake.rule("POST", "/tunnels", 201, json!({"id": "t-p2wwww"}));
    h.started().await
}

// B81: путь уходит в ядро его же формой; без `wan` путь выбирает ядро.
// Мутация: `wan: &WanRef::Auto` в `proton_create` → красный.
#[tokio::test]
async fn proton_create_goes_through_the_named_tunnel() {
    for (wan, sent) in [(json!({"tunnel": "t-parent"}), json!({"tunnel": "t-parent"})), (json!("auto"), json!("auto"))] {
        let h = H::with_clock("fv-p-wan", 1_700_000_000).await;
        let m = started_with(&h, json!([parent_tunnel("t-parent", "WARP HEL", "nativewg", true)])).await;
        let mut posts = h.hits("POST", "/tunnels");
        let (s, v) = h.post("/api/m/freevpn/apply", &create_request(wan)).await;
        assert_eq!(s, 200, "{v}");
        assert_eq!(recv_timeout(&mut posts, "POST /tunnels").await.body["wan"], sent);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B81: негодный родитель назван до команд ядру. Мутации: убрать проверку вида или создателя → красный.
#[tokio::test]
async fn proton_create_refuses_a_wrong_parent_before_the_core() {
    let h = H::with_clock("fv-p-wan-bad", 1_700_000_000).await;
    let tunnels = json!([
        parent_tunnel("t-kernel", "WARP FRA", "kernel", true),
        parent_tunnel("t-others", "Чужой", "nativewg", false),
    ]);
    let m = started_with(&h, tunnels).await;
    let mut posts = h.hits("POST", "/tunnels");
    for (id, status, code, named) in [
        ("t-kernel", 400, "freevpn.invalid_input", "WARP FRA"),
        ("t-others", 403, "freevpn.not_owned", "Чужой"),
        ("t-absent", 404, "freevpn.tunnel_gone", "t-absent"),
    ] {
        let (s, v) = h.post("/api/m/freevpn/apply", &create_request(json!({"tunnel": id}))).await;
        assert_eq!((s, v["code"].as_str()), (status, Some(code)), "{v}");
        assert!(v["message"].as_str().unwrap().contains(named), "{v}");
    }
    assert!(posts.try_recv().is_err(), "до ядра дошла команда");
    assert_eq!(m.stop().await, exit::OK);
}

// B81: отказ ядра доходит своим текстом.
#[tokio::test]
async fn proton_create_tells_the_core_refusal() {
    let h = H::with_clock("fv-p-wan-core", 1_700_000_000).await;
    let m = started_with(&h, json!([parent_tunnel("t-parent", "WARP HEL", "nativewg", true)])).await;
    let text = "родительского туннеля t-parent нет";
    h.fake.rule("POST", "/tunnels", 400, json!({"code": "invalid_body", "message": text}));
    let (s, v) = h.post("/api/m/freevpn/apply", &create_request(json!({"tunnel": "t-parent"}))).await;
    assert_eq!((s, &v["code"], &v["message"]), (400, &json!("freevpn.router_refused"), &json!(text)), "{v}");
    assert_eq!(m.stop().await, exit::OK);
}

// B70: выключатель автоподмены — в самом запросе создания, одной записью с туннелем.
// Мутация: в `proton_create` не писать `autoswap_off`, писать всегда → красный.
#[tokio::test]
async fn proton_create_takes_the_autoswap_switch() {
    for (sent, off) in [(json!(false), vec!["t-p2wwww"]), (json!(true), vec![]), (Value::Null, vec![])] {
        let h = H::with_clock("fv-p-create-auto", 1_700_000_000).await;
        let m = started_with(&h, json!([])).await;
        let mut body = create_request(json!("auto"));
        if !sent.is_null() {
            body["autoswap"] = sent;
        }
        let (s, v) = h.post("/api/m/freevpn/apply", &body).await;
        assert_eq!(s, 200, "{v}");
        let disk: ModuleData = h.disk();
        assert_eq!(disk.owned, ["t-p2wwww"]);
        assert_eq!(disk.autoswap_off.iter().collect::<Vec<_>>(), off);
        assert_eq!(m.stop().await, exit::OK);
    }
}

// B81: смена сервера путь не трогает и принять его не может, как и выключатель автоподмены; у WARP этих полей
// нет. Мутация: убрать отказ в `apply_post` для любого из полей → красный.
#[tokio::test]
async fn proton_swap_keeps_the_path() {
    let h = H::with_clock("fv-p-wan-swap", 1_700_000_000).await;
    let acct = sample_free_proton(116, 1_700_600_000, 1_700_500_000, 1_700_000_000);
    let mut own = own_proton_tunnel("t-p2wwww", "Proton", &acct.public_key);
    own["wan"] = json!({"tunnel": "t-parent"});
    let m = started_with(&h, json!([own, parent_tunnel("t-parent", "WARP HEL", "nativewg", true)])).await;
    h.fake.rule("PUT", "/tunnels/", 204, Value::Null);
    let mut puts = h.hits("PUT", "/tunnels/t-p2wwww");
    let swap = json!({
        "provider": "proton",
        "action": "swap",
        "targetId": "t-p2wwww",
        "endpoint": "203.0.113.20:51820"
    });
    let (s, v) = h.post("/api/m/freevpn/apply", &swap).await;
    assert_eq!(s, 200, "{v}");
    let body = recv_timeout(&mut puts, "PUT /tunnels").await.body;
    assert_eq!(body["peer"]["endpoint"], "203.0.113.20:51820");
    assert!(body.get("wan").is_none(), "{body}");

    let warp = json!({"action": "create", "endpoint": "162.159.192.1:2408"});
    for (mut refused, field, value) in [
        (swap.clone(), "wan", json!({"tunnel": "t-parent"})),
        (warp.clone(), "wan", json!("auto")),
        (swap, "autoswap", json!(false)),
        (warp, "autoswap", json!(false)),
    ] {
        refused[field] = value;
        let (s, v) = h.post("/api/m/freevpn/apply", &refused).await;
        assert_eq!((s, v["code"].as_str()), (400, Some("freevpn.invalid_input")), "{v}");
    }
    assert_eq!(m.stop().await, exit::OK);
}
