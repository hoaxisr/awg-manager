//! Гостевой вход, ключи и совместимость конфигурации.

use super::*;

// B71, B73, B79, п. 9: совместимость вывода Ed25519 SPKI PEM из закрытого ключа WireGuard
// (все 5 векторов RFC 8032 §7.1 без SHA-512 и поля `seed`), разбор `.conf`, строгая проверка
// `Status == 1` в `/vpn/v1/logicals` и скрытие секретов в Debug.
#[test]
fn b53_ed25519_spki_rfc8032_wg_key_compat_conf_and_logicals_status() {
    // 5 официальных векторов RFC 8032 §7.1: `clamp(SHA-512(seed)[..32])` -> Ed25519 pubkey + SPKI PEM.
    let vectors = [
        (
            "307c83864f2833cb427a2ef1c00a013cfdff2768d980c0a3a520f006904de94f",
            "d75a980182b10ab7d54bfed3c964073a0ee172f3daa62325af021a68f707511a",
            Some("-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA11qYAYKxCrfVS/7TyWQHOg7hcvPapiMlrwIaaPcHURo=\n-----END PUBLIC KEY-----\n"),
        ),
        (
            "68bd9ed75882d52815a97585caf4790a7f6c6b3b7f821c5e259a24b02e502e51",
            "3d4017c3e843895a92b70aa74d1b7ebc9c982ccf2ec4968cc0cd55f12af4660c",
            Some("-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEAPUAXw+hDiVqStwqnTRt+vJyYLM8uxJaMwM1V8Sr0Zgw=\n-----END PUBLIC KEY-----\n"),
        ),
        (
            "909a8b755ed902849023a55b15c23d11ba4d7f4ec5c2f51b1325a181991ea95c",
            "fc51cd8e6218a1a38da47ed00230f0580816ed13ba3303ac5deb911548908025",
            Some("-----BEGIN PUBLIC KEY-----\nMCowBQYDK2VwAyEA/FHNjmIYoaONpH7QAjDwWAgW7RO6MwOsXeuRFUiQgCU=\n-----END PUBLIC KEY-----\n"),
        ),
        (
            "609c888d0ef886d34b6edef27fb244aa04b3a49c82260e6ab86e784ff488cc48",
            "278117fc144c72340f67d0f2316e8386ceffbf2b2428c9c51fef7c597f1d426e",
            None,
        ),
        (
            "30ddce4f59e04bec0b5713f19b07a09272d8dbd65da8a5f41a8f52c77241b645",
            "ec172b93ad5e563bf4932c70e1245034c35467ef2efd4d64ebf819683467e2bf",
            None,
        ),
    ];
    for (wg_priv_hex, want_pub_hex, want_pem) in vectors {
        let raw_priv = hex_to_bytes32(wg_priv_hex);
        let got_pub = ed25519_public_key_from_wg_private(&raw_priv);
        assert_eq!(bytes_to_hex(&got_pub), want_pub_hex);
        let wg_priv_b64 = B64_STD.encode(raw_priv);
        let got_pem = proton_cert_public_pem(&wg_priv_b64).expect("SPKI PEM");
        if let Some(expected_pem) = want_pem {
            assert_eq!(got_pem, expected_pem);
        }
        let generated = generate_proton_keys(raw_priv);
        assert_eq!(generated.wg_private_key, wg_priv_b64);
        assert_eq!(
            public_key_of(&generated.wg_private_key).unwrap(),
            generated.wg_public_key
        );
        assert_eq!(generated.cert_public_pem, got_pem);
        let dbg = format!("{generated:?}");
        assert!(!dbg.contains(&generated.wg_private_key));
    }

    // Произвольный секрет: `proton_cert_public_pem(wg_private_key)` совпадает с `generate_proton_keys`.
    let arbitrary = generate_proton_keys([0xA5; 32]);
    assert_eq!(
        proton_cert_public_pem(&arbitrary.wg_private_key).unwrap(),
        arbitrary.cert_public_pem
    );
    assert_eq!(
        public_key_of(&arbitrary.wg_private_key).unwrap(),
        arbitrary.wg_public_key
    );

    // Разбор `.conf` ProtonVPN.
    let (priv_k, _) = keypair_from_secret_bytes([9u8; 32]);
    let peer_k = b64_key(42);
    let conf = format!(
        "[Interface]\nPrivateKey = {priv_k}\nAddress = 10.2.0.2/32\n\n[Peer]\n# NL-FREE#149\nPublicKey = {peer_k}\nEndpoint = 203.0.113.55:51820\n"
    );
    let (got_priv, srv) = parse_proton_conf(&conf).unwrap();
    assert_eq!(got_priv, priv_k);
    assert_eq!(srv.name, "NL-FREE#149");
    assert_eq!(srv.country, "NL");
    assert_eq!(srv.endpoint, "203.0.113.55:51820");
    assert_eq!(srv.public_key, peer_k);

    let bad_v6 = format!(
        "[Interface]\nPrivateKey = {priv_k}\n[Peer]\nPublicKey = {peer_k}\nEndpoint = [2001:db8::1]:51820\n"
    );
    assert!(parse_proton_conf(&bad_v6).is_err());

    // П. 9: в `/vpn/v1/logicals` рабочей считается строго `Status == 1` (отсутствующий `Status`,
    // `Status == 0` и `Status == 2` отвергаются; наблюдаемый адрес без `Status == 1` помечается down).
    let k1 = b64_key(1);
    let k2 = b64_key(2);
    let k3 = b64_key(3);
    let k4 = b64_key(4);
    let body = json!({
        "Code": 1000,
        "LogicalServers": [
            {
                "Name": "NL-FREE#1", "ExitCountry": "nl", "City": "Amsterdam",
                "Load": 50, "Tier": 0, "Status": 1,
                "Servers": [{"EntryIP": "203.0.113.10", "X25519PublicKey": k1, "Status": 1}]
            },
            {
                "Name": "JP-FREE#2", "ExitCountry": "JP", "City": "Tokyo",
                "Load": 15, "Tier": 0, "Status": 1,
                "Servers": [{"EntryIP": "203.0.113.20", "X25519PublicKey": k2, "Status": 1}]
            },
            {
                "Name": "NO-LOGICAL-STATUS", "ExitCountry": "DE", "City": "Berlin",
                "Load": 5, "Tier": 0,
                "Servers": [{"EntryIP": "203.0.113.41", "X25519PublicKey": k3, "Status": 1}]
            },
            {
                "Name": "NO-ENTRY-STATUS", "ExitCountry": "FR", "City": "Paris",
                "Load": 5, "Tier": 0, "Status": 1,
                "Servers": [{"EntryIP": "203.0.113.42", "X25519PublicKey": k3}]
            },
            {
                "Name": "STATUS-2", "ExitCountry": "SE", "City": "Stockholm",
                "Load": 5, "Tier": 0, "Status": 2,
                "Servers": [{"EntryIP": "203.0.113.43", "X25519PublicKey": k3, "Status": 2}]
            },
            {
                "Name": "PAID#9", "ExitCountry": "CH", "City": "Zurich",
                "Load": 5, "Tier": 2, "Status": 1,
                "Servers": [{"EntryIP": "203.0.113.30", "X25519PublicKey": k3, "Status": 1}]
            },
            {
                "Name": "PRIV#1", "ExitCountry": "FR", "City": "",
                "Load": 1, "Tier": 0, "Status": 1,
                "Servers": [{"EntryIP": "10.0.0.1", "X25519PublicKey": k4, "Status": 1}]
            },
            {
                "Name": "DOWN#1", "ExitCountry": "DE", "City": "",
                "Load": 1, "Tier": 0, "Status": 0,
                "Servers": [{"EntryIP": "203.0.113.99", "X25519PublicKey": k4, "Status": 0}]
            }
        ]
    })
    .to_string();
    let watched = BTreeSet::from([
        "203.0.113.99:51820".to_owned(),
        "203.0.113.41:51820".to_owned(),
        "203.0.113.42:51820".to_owned(),
        "203.0.113.10:51820".to_owned(),
    ]);
    let parsed = stream_parse_free_servers(200, &body, &watched).unwrap();
    assert_eq!(parsed.servers.len(), 2);
    assert_eq!(parsed.servers[0].name, "JP-FREE#2");
    assert_eq!(parsed.servers[1].name, "NL-FREE#1");
    assert!(parsed.down_endpoints.contains("203.0.113.99:51820"));
    assert!(parsed.down_endpoints.contains("203.0.113.41:51820"));
    assert!(parsed.down_endpoints.contains("203.0.113.42:51820"));
    assert!(!parsed.down_endpoints.contains("203.0.113.10:51820"));

    // Фильтр WAN/маршрутов `SnapshotDir` (п. 4, F3/F4): LAN-VLAN без IP отсеиваются, WAN-VLAN
    // с IP и явный `warpApiRoute` (NDMS -> kernel) определяются точно.
    let ndms_ifaces: Vec<awgm_proto::ndms::IfaceOut> = serde_json::from_value(json!([
        {
            "id": "GigabitEthernet0/Vlan1",
            "type": "Vlan",
            "description": "Home LAN",
            "kernel": "eth2",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": ""
        },
        {
            "id": "GigabitEthernet0/Vlan2",
            "type": "Vlan",
            "description": "ISP VLAN",
            "kernel": "eth3",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": "198.51.100.2"
        },
        {
            "id": "PPPoE0",
            "type": "PPPoE",
            "description": "PPPoE",
            "kernel": "ppp0",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": "198.51.100.10"
        },
        {
            "id": "Bridge0",
            "type": "Bridge",
            "description": "Home",
            "kernel": "br0",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": "192.168.1.1"
        },
        {
            "id": "WifiMaster0/AccessPoint0",
            "type": "AccessPoint",
            "description": "Wi-Fi",
            "kernel": "ra0",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": ""
        },
        {
            "id": "Wireguard2",
            "type": "Wireguard",
            "description": "WG",
            "kernel": "nwg0",
            "state": "up",
            "conf": "running",
            "linkUp": true,
            "address": "10.0.0.2"
        }
    ]))
    .unwrap();
    let snap_ndms =
        SnapshotDir::from_core_with_ndms(Vec::new(), &ModuleData::default(), &ndms_ifaces, None);
    assert!(snap_ndms.is_wan_iface("PPPoE0"));
    assert!(snap_ndms.is_wan_iface("GigabitEthernet0/Vlan2"));
    assert!(snap_ndms.matches_route_iface("GigabitEthernet0/Vlan2", "eth3"));
    assert!(snap_ndms.matches_route_iface("PPPoE0", "ppp0"));
    assert!(!snap_ndms.is_wan_iface("GigabitEthernet0/Vlan1"));
    assert!(!snap_ndms.is_wan_iface("Bridge0"));
    assert!(!snap_ndms.is_wan_iface("WifiMaster0/AccessPoint0"));
    assert!(!snap_ndms.is_wan_iface("Wireguard2"));
    // Без списка NDMS имена интерфейсов не угадываются (префиксного fallback нет).
    let snap_empty = SnapshotDir::from_core(Vec::new(), &ModuleData::default());
    assert!(!snap_empty.is_wan_iface("PPPoE0"));
    assert!(!snap_empty.is_wan_iface("ISP"));
    assert!(!snap_empty.is_wan_iface("WifiMaster0/WifiStation0"));
    assert!(!snap_empty.is_wan_iface("GigabitEthernet0/Vlan1"));
    assert!(!snap_empty.is_wan_iface("Bridge0"));
    assert!(!snap_empty.is_wan_iface("WifiMaster0/AccessPoint0"));
    assert!(!snap_empty.is_wan_iface("Wireguard2"));
    assert!(!snap_empty.is_wan_iface("OpkgTun5"));
    assert!(!snap_empty.is_wan_iface("GigabitEthernet0/0"));

    // B79: секреты скрыты в Debug.
    let acct = sample_free_proton(7, 2000, 1500, 1000);
    let acct_dbg = format!("{acct:?}");
    for sec in [&acct.secrets.private_key, "uid-seed", "at-seed", "rt-seed"] {
        assert!(!acct_dbg.contains(sec), "утечка секрета в Debug: {acct_dbg}");
    }
    let imp_dbg = format!("{:?}", ProtonImportRequest { confs: vec![conf] });
    assert!(!imp_dbg.contains(&priv_k));
}

// B71, B72, B74, B79, пп. 10, 11, 14: официальный гостевой поток, `Mode:"persistent"` + `Duration`
// + `Renew:true`, лимит `/logicals` = 8 МиБ, валидация `(interface, dns)`, `401` только по HTTP-статусу
// (а не по `Code: 401`/`10013` при HTTP 400) и отсутствие секретов в API.
#[tokio::test]
async fn proton_b53_b54_item14_official_guest_flow_persistent_cert_and_renew_flag() {
    let mut h = H::with_clock("fv-p-guest", 1_700_000_000).await;
    let cert_bodies: Arc<Mutex<Vec<Value>>> = Arc::new(Mutex::new(Vec::new()));
    let cert_bodies_in = cert_bodies.clone();
    let cert_mode = Arc::new(AtomicUsize::new(0)); // 0=ok, 1=401, 2=400+Code:10013
    let cert_mode_in = cert_mode.clone();
    let k1 = b64_key(11);
    let k2 = b64_key(12);

    let fs = FetchServer::install(&mut h, move |req| {
        let url = req["url"].as_str().unwrap_or("");
        assert!(
            url.starts_with("https://vpn-api.proton.me/"),
            "только официальный API Proton: {url}"
        );
        if url.ends_with("/auth/v4/sessions") {
            (
                200,
                json!({"Code": 1000, "UID": "init-uid", "AccessToken": "init-at", "RefreshToken": "init-rt"})
                    .to_string(),
            )
        } else if url.ends_with("/auth/v4/credentialless") {
            assert_eq!(req["headers"]["x-pm-uid"], "init-uid");
            assert_eq!(req["headers"]["authorization"], "Bearer init-at");
            (
                200,
                json!({"Code": 1000, "UID": "guest-uid-1", "AccessToken": "guest-at-1", "RefreshToken": "guest-rt-1"})
                    .to_string(),
            )
        } else if url.ends_with("/vpn/v1/certificate") {
            let mode = cert_mode_in.swap(0, Ordering::SeqCst);
            if mode == 1 {
                return (
                    401,
                    json!({"Code": 401, "Error": "Invalid access token"}).to_string(),
                );
            }
            if mode == 2 {
                // П. 11: HTTP 400 с Code 10013 — НЕ 401: не должен вызывать /auth/v4/refresh и менять ключ.
                return (
                    400,
                    json!({"Code": 10013, "Error": "bad request"}).to_string(),
                );
            }
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            cert_bodies_in.lock().unwrap().push(body);
            (
                200,
                json!({
                    "Code": 1000,
                    "ExpirationTime": 1_700_604_800i64,
                    "RefreshTime": 1_700_518_400i64
                })
                .to_string(),
            )
        } else if url.contains("/vpn/v1/logicals") {
            // Только v1 отдаёт `Status` и `Load` логического сервера; без `Tier=0` ответ впятеро больше.
            assert!(url.ends_with("/vpn/v1/logicals?Tier=0&WithEntriesForProtocols=WireGuardUDP"), "{url}");
            assert_eq!(req["timeoutSec"], 60);
            assert_eq!(req["max"], PROTON_LOGICALS_MAX_BYTES);
            assert_eq!(PROTON_LOGICALS_MAX_BYTES, 8 << 20);
            (
                200,
                sample_logicals_json(&[
                    ("NL-FREE#1", "NL", "Amsterdam", 40, 0, 1, "203.0.113.10", &k1, 1),
                    ("JP-FREE#2", "JP", "Tokyo", 10, 0, 1, "203.0.113.20", &k2, 1),
                ]),
            )
        } else if url.ends_with("/auth/v4/refresh") {
            assert_eq!(req["headers"]["x-pm-uid"], "guest-uid-1");
            assert!(
                req["headers"].get("authorization").is_none(),
                "/auth/v4/refresh не должен слать Authorization"
            );
            let body: Value = serde_json::from_str(req["body"].as_str().unwrap()).unwrap();
            assert_eq!(body["UID"], "guest-uid-1");
            assert_eq!(body["RefreshToken"], "guest-rt-1");
            assert_eq!(body["ResponseType"], "token");
            assert_eq!(body["GrantType"], "refresh_token");
            assert_eq!(body["RedirectURI"], "https://protonmail.ch");
            (
                200,
                json!({"Code": 1000, "AccessToken": "guest-at-2", "RefreshToken": "guest-rt-2"})
                    .to_string(),
            )
        } else {
            panic!("неожиданный запрос Proton: {req}");
        }
    });

    let m = h.started().await;

    // B72: неполная пара (interface без dns) отклоняется 400 до сети.
    let (st_bad, v_bad) = h
        .post("/api/m/freevpn/proton/connect", &json!({"ifname": "opkgtun0"}))
        .await;
    assert_eq!(
        (st_bad, v_bad["code"].as_str()),
        (400, Some("freevpn.invalid_input"))
    );
    assert!(fs.calls().is_empty());

    // B71 + п. 14: подключение через явный маршрут (ifname + dns).
    let (st_conn, v_conn) = h
        .post(
            "/api/m/freevpn/proton/connect",
            &json!({"ifname": "opkgtun0", "dns": ["1.1.1.1"]}),
        )
        .await;
    assert_eq!(st_conn, 200, "connect failed: {v_conn}");
    assert_eq!(v_conn["source"], "free");
    assert_eq!(v_conn["hasSession"], true);
    assert_eq!(v_conn["expired"], false);
    assert_eq!(v_conn["certExpiresUnix"], 1_700_604_800i64);
    assert_eq!(v_conn["certRefreshUnix"], 1_700_518_400i64);
    assert_eq!(v_conn["servers"][0]["name"], "JP-FREE#2");

    // B79: ни один секрет не попадает в ответ connect и GET /state.
    let (_, st_json) = h.get("/api/m/freevpn/state").await;
    let combined = format!("{v_conn} {st_json}");
    for secret in [
        "privateKey",
        "accessToken",
        "refreshToken",
        "guest-uid-1",
        "guest-at-1",
        "guest-rt-1",
    ] {
        assert!(!combined.contains(secret), "утечка секрета {secret}: {combined}");
    }

    // Проверка п. 14 для первого сертификата: persistent + Duration, без Renew и без session.
    {
        let cbs = cert_bodies.lock().unwrap();
        assert_eq!(cbs.len(), 1);
        assert_eq!(cbs[0]["Mode"], "persistent");
        assert_eq!(cbs[0]["Duration"], PROTON_CERT_DURATION);
        assert_eq!(cbs[0]["DeviceName"], "AWG Manager");
        assert!(cbs[0].get("Renew").is_none());
        assert!(cbs[0].get("ClientPublicKeyMode").is_none());
    }

    // П. 11: HTTP 400 + Code 10013 не вызывает `/auth/v4/refresh` и не меняет ключ.
    let calls_before_10013 = fs.calls().len();
    cert_mode.store(2, Ordering::SeqCst);
    let (st_c10013, _) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(st_c10013, 502);
    assert_eq!(
        fs.calls().len(),
        calls_before_10013 + 1,
        "HTTP 400 + Code 10013 не должен вызывать /auth/v4/refresh"
    );

    // Явное продление с HTTP 401 -> однократный /auth/v4/refresh -> повтор с Renew: true.
    cert_mode.store(1, Ordering::SeqCst);
    let (st_ref, v_ref) = h.post("/api/m/freevpn/proton/refresh", &json!({})).await;
    assert_eq!(st_ref, 200, "refresh failed: {v_ref}");
    assert_eq!(v_ref["publicKey"], v_conn["publicKey"]);
    {
        let cbs = cert_bodies.lock().unwrap();
        assert_eq!(cbs.len(), 2);
        assert_eq!(cbs[1]["Mode"], "persistent");
        assert_eq!(cbs[1]["Duration"], PROTON_CERT_DURATION);
        assert_eq!(cbs[1]["Renew"], true);
    }

    let disk: ModuleData = serde_json::from_slice(&std::fs::read(h.data()).unwrap()).unwrap();
    let p = disk.proton.unwrap();
    assert_eq!(p.secrets.access_token, "guest-at-2");
    assert_eq!(p.secrets.refresh_token, "guest-rt-2");
    assert_eq!(m.stop().await, exit::OK);
}
