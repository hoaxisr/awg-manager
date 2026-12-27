//! Лицензия WARP+ и её перенос.

use super::*;

// B11, B12: пустой ключ лицензии — ошибка 400 без сети; двухфазная лицензия
// (запись после PUT до GET, повтор GET на запасном хосте, unverified при сбое) и LicenseWarning.
#[tokio::test]
async fn warp_b11_b12_two_phase_license_recovery_and_warnings() {
    let mut initial_acct = sample_acct("lic-dev", "lic-tok", [15u8; 32]);
    initial_acct.license = "EXISTING-KEY".to_owned();
    initial_acct.warp_plus = true;
    initial_acct.account_type = "unlimited".to_owned();
    let initial = ModuleData {
        account: Some(initial_acct),
        ..ModuleData::default()
    };

    // Пустой ключ лицензии -> 400 freevpn.invalid_input, сеть не дёргается, ключ не стёрт.
    let e_dir = TmpDir::new("fv-lic-empty-s");
    let (_ep, e_store) = open_store(&e_dir, Some(&initial));
    let zero_fetch = FakeFetch::new("fv-lic-empty-f", |c| {
        panic!("сеть не должна вызываться на пустой ключ: {c:?}")
    });
    for empty in ["", "   "] {
        let err = warp_http::set_license(zero_fetch.client(), &e_store, empty, None)
            .await
            .unwrap_err();
        assert_eq!(err.code(), "freevpn.invalid_input");
    }
    assert_eq!(read_store(&e_store).account.unwrap().license, "EXISTING-KEY");

    // Двухфазная привязка: PUT 200 -> запись на диск -> GET primary 503 -> GET alt 200.
    let d1 = TmpDir::new("fv-lic-2p-s");
    let (p1, st1) = open_store(&d1, Some(&initial));
    let p1_check = p1.clone();
    let fetch = FakeFetch::new("fv-lic-2p-f", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/lic-dev/account") => {
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/lic-dev/account") => {
                // Ключ уже должен быть записан на диск после PUT до GET.
                let disk = read_disk_data(&p1_check);
                let a = disk.account.unwrap();
                assert_eq!(a.license, "KEY-OK");
                assert!(a.license_unverified);
                FakeReply::ok(503, "temp")
            }
            ("GET", u) if u == format!("{API_BASE_ALT}/reg/lic-dev/account") => FakeReply::ok(
                200,
                json!({"account_type":"unlimited","warp_plus":true,"quota":999}).to_string(),
            ),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let pub_card = warp_http::set_license(fetch.client(), &st1, "KEY-OK", None)
        .await
        .unwrap();
    assert!(pub_card.warp_plus);
    assert!(!pub_card.license_unverified);
    assert_eq!(read_store(&st1).account.unwrap().license, "KEY-OK");
    let calls = fetch.calls();
    assert_eq!(
        calls
            .iter()
            .filter(|c| {
                c.method == "GET" && c.url == format!("{API_BASE_PRIMARY}/reg/lic-dev/account")
            })
            .count(),
        1,
        "GET на упавшем основном хосте не должен повторяться"
    );
    assert_eq!(
        calls
            .iter()
            .filter(|c| c.method == "GET" && c.url == format!("{API_BASE_ALT}/reg/lic-dev/account"))
            .count(),
        1,
        "GET должен один раз уйти на запасной хост"
    );

    // Сбой GET на всех хостах -> ключ сохранён с license_unverified=true.
    let d2 = TmpDir::new("fv-lic-unv-s");
    let (_p2, st2) = open_store(&d2, Some(&initial));
    let unv_fetch = FakeFetch::new("fv-lic-unv-f", |call| match call.method.as_str() {
        "PUT" => FakeReply::ok(200, "{}"),
        "GET" => FakeReply::ok(503, "still down"),
        _ => panic!("неожиданный вызов"),
    });
    let pub_u = warp_http::set_license(unv_fetch.client(), &st2, "KEY-UNV", None)
        .await
        .unwrap();
    assert!(pub_u.license_unverified);
    assert!(!pub_u.warp_plus);
    assert_eq!(read_store(&st2).account.unwrap().license, "KEY-UNV");

    // Предупреждение LicenseWarning при переносе на туннель с 1046 (invalid key).
    let d3 = TmpDir::new("fv-lic-warn-s");
    let mut warn_data = initial;
    warn_data.account.as_mut().unwrap().license = "BAD-KEY".to_owned();
    let (_p3, st3) = open_store(&d3, Some(&warn_data));
    let warn_fetch = FakeFetch::new("fv-lic-warn-f", |call| match call.method.as_str() {
        "POST" => FakeReply::ok(200, reg_ok_json("tun-w", "tok-w", true, "free", "")),
        "PUT" => FakeReply::ok(
            400,
            json!({"errors":[{"code":1046,"message":"Invalid license"}]}).to_string(),
        ),
        _ => panic!("неожиданный вызов: {call:?}"),
    });
    let req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: String::new(),
        mode: TargetMode::Kernel,
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        reuse_account: false,
    };
    let plan = warp_http::prepare_create_new_account(
        warn_fetch.client(),
        &st3,
        CreateNewParams {
            tunnels: &[],
            used_ipv4: &[],
            req: &req,
            secret: [16u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .unwrap();
    let res = plan
        .finish(TunnelRef {
            mode: TargetMode::Kernel,
            id: "t-aaaaaa".to_owned(),
            name: "WARP".to_owned(),
            iface: String::new(),
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: String::new(),
            address_v4: "172.16.0.2".to_owned(),
            local_public_key: String::new(),
            peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
            is_warp: true,
            is_proton: false,
            owned: true,
            running: false,
            state: TunnelState::Stopped,
            reason: None,
            stale: false,
            default_route: false,
            protected: false,
            protect_reason: String::new(),
        })
        .commit_to_data(&mut warn_data);
    assert_eq!(res.warnings, vec![LicenseWarning::InvalidKey]);
}

// При переносе платной лицензии на новую регистрацию в `register_account` и
// `prepare_create_new_account` ключ лицензии записывается на диск сразу после успешного
// `PUT /account` (с `licenseUnverified=true`), ДО подтверждающего `GET /account`.
#[tokio::test]
async fn warp_bl3_two_phase_license_carry_persists_before_get() {
    let mut old = sample_acct("old-bl3", "tok-old-bl3", [23u8; 32]);
    old.warp_plus = true;
    old.account_type = "unlimited".to_owned();
    old.license = "PAID-CARRY-BL3".to_owned();

    // 1. register_account: PUT 200 -> запись ключа на диск -> GET primary 503 -> GET alt 200.
    let d1 = TmpDir::new("fv-bl3-reg-ok-s");
    let (p1, st1) = open_store(
        &d1,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let p1_check = p1.clone();
    let f1 = FakeFetch::new("fv-bl3-reg-ok-f", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-bl3") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("new-bl3-1", "tok-nb1", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/new-bl3-1/account") => {
                let disk = read_disk_data(&p1_check);
                assert_eq!(
                    disk.account.as_ref().map(|a| a.id.as_str()),
                    Some("old-bl3"),
                    "до успешного PUT /account основной слот обязан хранить прежний аккаунт"
                );
                assert_eq!(
                    disk.pending_register.as_ref().map(|a| a.id.as_str()),
                    Some("new-bl3-1"),
                    "до успешного PUT /account новая регистрация обязана лежать в pendingRegister"
                );
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/new-bl3-1/account") => {
                let disk = read_disk_data(&p1_check);
                let acct = disk
                    .account
                    .expect("новый аккаунт должен быть на диске до GET /account");
                assert_eq!(acct.id, "new-bl3-1");
                assert_eq!(
                    acct.license, "PAID-CARRY-BL3",
                    "ключ лицензии обязан быть записан на диск сразу после PUT, до GET"
                );
                assert!(acct.license_unverified);
                assert!(!acct.warp_plus);
                FakeReply::ok(503, "temp")
            }
            ("GET", u) if u == format!("{API_BASE_ALT}/reg/new-bl3-1/account") => FakeReply::ok(
                200,
                json!({"account_type": "unlimited", "warp_plus": true, "quota": 1000}).to_string(),
            ),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let out1 = warp_http::register_account(
        f1.client(),
        &st1,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [24u8; 32],
            now_unix: 2100,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out1.id, "new-bl3-1");
    assert!(out1.warp_plus);
    assert!(!out1.license_unverified);
    let saved1 = read_disk_data(&p1).account.unwrap();
    assert_eq!(saved1.license, "PAID-CARRY-BL3");
    assert!(saved1.warp_plus);
    assert!(!saved1.license_unverified);

    // 2. register_account: GET падает на всех хостах -> ключ уже на диске с licenseUnverified=true.
    let d2 = TmpDir::new("fv-bl3-reg-unv-s");
    let (p2, st2) = open_store(
        &d2,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let p2_check = p2.clone();
    let f2 = FakeFetch::new("fv-bl3-reg-unv-f", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-bl3") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("new-bl3-2", "tok-nb2", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/new-bl3-2/account") => {
                FakeReply::ok(200, "{}")
            }
            ("GET", _) => {
                let acct = read_disk_data(&p2_check).account.unwrap();
                assert_eq!(acct.license, "PAID-CARRY-BL3");
                assert!(acct.license_unverified);
                FakeReply::ok(503, "down")
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let out2 = warp_http::register_account(
        f2.client(),
        &st2,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [25u8; 32],
            now_unix: 2100,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out2.id, "new-bl3-2");
    assert!(out2.license_unverified);
    assert!(!out2.warp_plus);
    let saved2 = read_disk_data(&p2).account.unwrap();
    assert_eq!(saved2.license, "PAID-CARRY-BL3");
    assert!(saved2.license_unverified);

    // 3. prepare_create_new_account: PUT 200 -> ключ сразу в pendingCreate до GET /account.
    let d3 = TmpDir::new("fv-bl3-create-ok-s");
    let (p3, st3) = open_store(
        &d3,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let p3_check = p3.clone();
    let f3 = FakeFetch::new("fv-bl3-create-ok-f", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("tun-bl3-1", "tok-tb1", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/tun-bl3-1/account") => {
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/tun-bl3-1/account") => {
                let pending = read_disk_data(&p3_check)
                    .pending_create
                    .expect("pendingCreate должен содержать ключ лицензии до GET");
                assert_eq!(pending.account.id, "tun-bl3-1");
                assert_eq!(pending.account.license, "PAID-CARRY-BL3");
                assert!(pending.account.license_unverified);
                FakeReply::ok(
                    200,
                    json!({"account_type": "unlimited", "warp_plus": true, "quota": 500})
                        .to_string(),
                )
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: String::new(),
        mode: TargetMode::Kernel,
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        reuse_account: false,
    };
    let plan3 = warp_http::prepare_create_new_account(
        f3.client(),
        &st3,
        CreateNewParams {
            tunnels: &[],
            used_ipv4: &[],
            req: &req,
            secret: [26u8; 32],
            now_unix: 2100,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(plan3.tunnel_account().license, "PAID-CARRY-BL3");
    assert!(plan3.tunnel_account().warp_plus);
    assert!(!plan3.tunnel_account().license_unverified);
    let pending3 = read_disk_data(&p3).pending_create.unwrap();
    assert_eq!(pending3.account.license, "PAID-CARRY-BL3");
    assert!(pending3.account.warp_plus);
    assert!(!pending3.account.license_unverified);

    // 4. prepare_create_new_account: GET падает -> pendingCreate хранит ключ + LicenseWarning::Unverified.
    let d4 = TmpDir::new("fv-bl3-create-unv-s");
    let mut data4 = ModuleData {
        account: Some(old),
        ..ModuleData::default()
    };
    let (p4, st4) = open_store(&d4, Some(&data4));
    let p4_check = p4.clone();
    let f4 = FakeFetch::new("fv-bl3-create-unv-f", move |call| {
        match call.method.as_str() {
            "POST" => FakeReply::ok(200, reg_ok_json("tun-bl3-2", "tok-tb2", true, "free", "")),
            "PUT" => FakeReply::ok(200, "{}"),
            "GET" => {
                let pending = read_disk_data(&p4_check).pending_create.unwrap();
                assert_eq!(pending.account.license, "PAID-CARRY-BL3");
                assert!(pending.account.license_unverified);
                FakeReply::ok(503, "down")
            }
            _ => panic!("неожиданный вызов: {call:?}"),
        }
    });
    let plan4 = warp_http::prepare_create_new_account(
        f4.client(),
        &st4,
        CreateNewParams {
            tunnels: &[],
            used_ipv4: &[],
            req: &req,
            secret: [27u8; 32],
            now_unix: 2100,
            route: None,
        },
    )
    .await
    .unwrap();
    let pending4 = read_disk_data(&p4).pending_create.unwrap();
    assert_eq!(pending4.account.license, "PAID-CARRY-BL3");
    assert!(pending4.account.license_unverified);
    let res4 = plan4
        .finish(TunnelRef {
            mode: TargetMode::Kernel,
            id: "t-bl3aaa".to_owned(),
            name: "WARP".to_owned(),
            iface: String::new(),
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: String::new(),
            address_v4: "172.16.0.2".to_owned(),
            local_public_key: String::new(),
            peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
            is_warp: true,
            is_proton: false,
            owned: true,
            running: false,
            state: TunnelState::Stopped,
            reason: None,
            stale: false,
            default_route: false,
            protected: false,
            protect_reason: String::new(),
        })
        .commit_to_data(&mut data4);
    assert_eq!(res4.warnings, vec![LicenseWarning::Unverified]);
}

// Регрессия B5: остановка модуля (`Cancelled`) во время переноса лицензии (`PUT /account` или
// `GET /account`) в `prepare_create_new_account` прерывает операцию до создания туннеля в ядре
// и сохраняет `pendingCreate` с токеном на диске.
#[tokio::test]
async fn warp_b5_cancel_during_create_license_carry_aborts_before_plan() {
    let mut paid = sample_acct("paid-b5", "tok-paid-b5", [50u8; 32]);
    paid.warp_plus = true;
    paid.account_type = "unlimited".to_owned();
    paid.license = "PAID-B5-KEY".to_owned();
    let req = ApplyRequest {
        action: "create".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: String::new(),
        mode: TargetMode::Kernel,
        target_id: String::new(),
        name: "WARP".to_owned(),
        address_v4: String::new(),
        protocol: "awg".to_owned(),
        awg: None,
        reuse_account: false,
    };

    // 1. Остановка во время PUT /account.
    {
        let dir = TmpDir::new("fv-b5-put-s");
        let (path, store) = open_store(
            &dir,
            Some(&ModuleData {
                account: Some(paid.clone()),
                ..ModuleData::default()
            }),
        );
        let (stop_tx, stop_rx) = watch::channel(false);
        let (hold_tx_init, hold_rx) = std::sync::mpsc::channel::<()>();
        let hold_rx = Arc::new(Mutex::new(hold_rx));
        let fetch = FakeFetch::with_stop("fv-b5-put-f", Some(stop_rx), move |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    FakeReply::ok(200, reg_ok_json("b5-put", "tok-b5-put", true, "free", ""))
                }
                ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/b5-put/account") => {
                    let _ = stop_tx.send(true);
                    let _ = hold_rx.lock().unwrap().recv();
                    FakeReply::ok(200, "{}")
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });
        let _hold_tx = hold_tx_init;
        let err = warp_http::prepare_create_new_account(
            fetch.client(),
            &store,
            CreateNewParams {
                tunnels: &[],
                used_ipv4: &[],
                req: &req,
                secret: [51u8; 32],
                now_unix: 2500,
                route: None,
            },
        )
        .await
        .expect_err("остановка на PUT /account обязана прервать создание туннеля");
        assert_eq!(err.code(), "freevpn.upstream_error");
        let disk = read_disk_data(&path);
        let kept = disk
            .pending_create
            .expect("pendingCreate обязан остаться на диске при остановке на PUT /account");
        assert_eq!(kept.account.id, "b5-put");
        assert_eq!(kept.account.token, "tok-b5-put");
    }

    // 2. Остановка во время GET /account (после успешного PUT).
    {
        let dir = TmpDir::new("fv-b5-get-s");
        let (path, store) = open_store(
            &dir,
            Some(&ModuleData {
                account: Some(paid),
                ..ModuleData::default()
            }),
        );
        let (stop_tx, stop_rx) = watch::channel(false);
        let (hold_tx_init, hold_rx) = std::sync::mpsc::channel::<()>();
        let hold_rx = Arc::new(Mutex::new(hold_rx));
        let fetch = FakeFetch::with_stop("fv-b5-get-f", Some(stop_rx), move |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    FakeReply::ok(200, reg_ok_json("b5-get", "tok-b5-get", true, "free", ""))
                }
                ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/b5-get/account") => {
                    FakeReply::ok(200, "{}")
                }
                ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/b5-get/account") => {
                    let _ = stop_tx.send(true);
                    let _ = hold_rx.lock().unwrap().recv();
                    FakeReply::ok(200, "{}")
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });
        let _hold_tx = hold_tx_init;
        let err = warp_http::prepare_create_new_account(
            fetch.client(),
            &store,
            CreateNewParams {
                tunnels: &[],
                used_ipv4: &[],
                req: &req,
                secret: [52u8; 32],
                now_unix: 2510,
                route: None,
            },
        )
        .await
        .expect_err("остановка на GET /account обязана прервать создание туннеля");
        assert_eq!(err.code(), "freevpn.upstream_error");
        let disk = read_disk_data(&path);
        let kept = disk
            .pending_create
            .expect("pendingCreate обязан остаться на диске при остановке на GET /account");
        assert_eq!(kept.account.id, "b5-get");
        assert_eq!(kept.account.license, "PAID-B5-KEY");
    }
}

// Регрессия C1 / B5: при `force: true` и наличии устаревшего туннеля с `reuseAccount = true`
// в `tunnel_accounts` сохраняемая по B5 платная регистрация не попадает в `pending_retire`,
// тогда как сторонние устаревшие выделенные туннели и бесплатный прежний
// аккаунт продолжают штатно ставиться на снятие.
#[tokio::test]
async fn warp_c1_b5_stale_tunnel_keeps_paid_account_out_of_pending_retire() {
    // 1. B5 через relayUrl: платный `old-paid` (устаревший `t-dead22`) остаётся без DELETE,
    //    а сторонний устаревший выделенный `ded-stale` (`t-ded222`) попадает в `pending_retire`.
    {
        let mut old_paid = sample_acct("old-paid", "tok-old-paid", [53u8; 32]);
        old_paid.warp_plus = true;
        old_paid.account_type = "unlimited".to_owned();
        old_paid.license = "LIC-KEY-C1".to_owned();
        let ded_stale = sample_acct("ded-stale", "tok-ded-stale", [54u8; 32]);

        let dir = TmpDir::new("fv-c1-b5-relay-s");
        let (path, store) = open_store(
            &dir,
            Some(&ModuleData {
                account: Some(old_paid.clone()),
                owned: vec!["t-dead22".into(), "t-ded222".into()],
                tunnel_accounts: vec![
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-dead22".into(),
                        account: old_paid,
                    },
                    TunnelAccount {
                        tunnel_mode: TargetMode::Kernel,
                        tunnel_id: "t-ded222".into(),
                        account: ded_stale,
                    },
                ],
                ..ModuleData::default()
            }),
        );
        let fetch = FakeFetch::new("fv-c1-b5-relay-f", |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", "https://relay.example/v0a4005/reg") => {
                    FakeReply::ok(200, reg_ok_json("fresh-1", "tok-fresh-1", true, "free", ""))
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });

        let out = warp_http::register_account(
            fetch.client(),
            &store,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest {
                    force: true,
                    relay_url: "https://relay.example".to_owned(),
                },
                secret: [55u8; 32],
                now_unix: 2600,
                route: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(out.id, "fresh-1");
        let disk = read_disk_data(&path);
        assert_eq!(disk.account.unwrap().id, "fresh-1");
        assert!(disk.owned.is_empty());
        assert!(disk.tunnel_accounts.is_empty());
        let pending_ids: Vec<&str> = disk.pending_retire.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(
            pending_ids,
            ["ded-stale"],
            "в pending_retire не должно быть платного old-paid"
        );
    }

    // 2. B5 после PATCH 404 + PUT /account 403 (DeviceLimit) с устаревшим `t-dead22`:
    //    `old-404` не попадает в `pending_retire`.
    {
        let mut old_404 = sample_acct("old-404", "tok-old-404", [56u8; 32]);
        old_404.warp_plus = true;
        old_404.account_type = "unlimited".to_owned();
        old_404.license = "LIC-404".to_owned();

        let dir = TmpDir::new("fv-c1-b5-404-s");
        let (path, store) = open_store(
            &dir,
            Some(&ModuleData {
                account: Some(old_404.clone()),
                owned: vec!["t-dead22".into()],
                tunnel_accounts: vec![TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-dead22".into(),
                    account: old_404,
                }],
                ..ModuleData::default()
            }),
        );
        let fetch = FakeFetch::new("fv-c1-b5-404-f", |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-404") => {
                    FakeReply::ok(404, "not found")
                }
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    FakeReply::ok(200, reg_ok_json("fresh-2", "tok-fresh-2", true, "free", ""))
                }
                ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/fresh-2/account") => {
                    FakeReply::ok(
                        403,
                        json!({"errors":[{"code":1014,"message":"Too many devices"}]}).to_string(),
                    )
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });

        let out = warp_http::register_account(
            fetch.client(),
            &store,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest {
                    force: true,
                    relay_url: String::new(),
                },
                secret: [57u8; 32],
                now_unix: 2610,
                route: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(out.id, "fresh-2");
        let disk = read_disk_data(&path);
        assert_eq!(disk.account.unwrap().id, "fresh-2");
        assert!(disk.owned.is_empty());
        assert!(disk.tunnel_accounts.is_empty());
        assert!(disk.pending_retire.is_empty());
    }

    // 3. Контрольная ветка (бесплатный аккаунт `keep_old == false` + устаревший `t-dead22`):
    //    `t-dead22` очищается, а прежний `old-free` штатно попадает в `pending_retire`.
    {
        let old_free = sample_acct("old-free", "tok-old-free", [58u8; 32]);
        let dir = TmpDir::new("fv-c1-free-s");
        let (path, store) = open_store(
            &dir,
            Some(&ModuleData {
                account: Some(old_free.clone()),
                owned: vec!["t-dead22".into()],
                tunnel_accounts: vec![TunnelAccount {
                    tunnel_mode: TargetMode::Kernel,
                    tunnel_id: "t-dead22".into(),
                    account: old_free,
                }],
                ..ModuleData::default()
            }),
        );
        let fetch = FakeFetch::new("fv-c1-free-f", |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", "https://relay.example/v0a4005/reg") => {
                    FakeReply::ok(200, reg_ok_json("fresh-3", "tok-fresh-3", true, "free", ""))
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });

        let out = warp_http::register_account(
            fetch.client(),
            &store,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest {
                    force: true,
                    relay_url: "https://relay.example".to_owned(),
                },
                secret: [59u8; 32],
                now_unix: 2620,
                route: None,
            },
        )
        .await
        .unwrap();

        assert_eq!(out.id, "fresh-3");
        let disk = read_disk_data(&path);
        assert_eq!(disk.account.unwrap().id, "fresh-3");
        assert!(disk.owned.is_empty());
        assert!(disk.tunnel_accounts.is_empty());
        let pending_ids: Vec<&str> = disk.pending_retire.iter().map(|a| a.id.as_str()).collect();
        assert_eq!(pending_ids, ["old-free"]);
    }
}
