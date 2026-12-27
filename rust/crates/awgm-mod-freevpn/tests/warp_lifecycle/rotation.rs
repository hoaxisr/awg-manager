//! Смена ключа, реле, токен и импорт.

use super::*;

// B3, B4, B5:
// - при ротации новый ключ пишется в отдельное поле `pendingKey` ДО PATCH, основной слот
//   остаётся рабочим до HTTP 2xx;
// - успешный PATCH с пустым телом (204 / 200 "") переносит ключ в основной слот и очищает `pendingKey`;
// - при определённом отказе PATCH (403/400/TLS) `pendingKey` убирается, рабочий слот не затронут;
// - при неопределённом отказе PATCH (503/сеть) рабочий слот остаётся нетронутым (можно создавать
//   туннели), `pendingKey` сохраняется на диске и повторно отправляется при следующем перевыпуске,
//   а определённый отказ на этот повтор его убирает;
// - B5: при неудачном переносе лицензии (1014) новый аккаунт сохраняется, а прежняя регистрация
//   у Cloudflare не снимается.
#[tokio::test]
async fn warp_b3_b4_b5_rotation_and_paid_license_carry() {
    let mut old = sample_acct("old-1", "tok-old", [8u8; 32]);
    old.warp_plus = true;
    old.account_type = "unlimited".to_owned();
    old.license = "PAID-LIC-123".to_owned();
    old.address_v4 = "172.16.0.9".to_owned();
    let old_pub = old.public_key.clone();

    // 1. Успешный PATCH с пустым телом (204 "") и проверкой записи нового ключа в pendingKey ДО PATCH
    //    при нетронутом основном слоте.
    let (expected_new_priv, expected_new_pub) = warp::keypair_from_secret_bytes([90u8; 32]);
    let s1 = TmpDir::new("fv-rot-empty-s");
    let (p1, st1) = open_store(
        &s1,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let p1_check = p1.clone();
    let old_pub_in = old_pub.clone();
    let expected_pub_in = expected_new_pub.clone();
    let f_empty = FakeFetch::new("fv-rot-empty-f", move |call| {
        assert_eq!(call.method, "PATCH");
        assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg/old-1"));
        let body: Value = serde_json::from_str(&call.body).unwrap();
        assert_eq!(body["key"], expected_pub_in);
        let disk = read_disk_data(&p1_check);
        assert_eq!(
            disk.account.as_ref().map(|a| a.public_key.as_str()),
            Some(old_pub_in.as_str()),
            "основной рабочий слот не должен перезаписываться до HTTP 2xx"
        );
        let pk = disk
            .pending_key
            .expect("новый ключ обязан быть записан в pendingKey до PATCH");
        assert_eq!(pk.account_id, "old-1");
        assert_eq!(pk.public_key, expected_pub_in);
        assert!(
            !format!("{pk:?}").contains(&expected_new_priv),
            "Debug PendingKey не должен раскрывать приватный ключ"
        );
        FakeReply::ok(204, "")
    });
    let rot_out = warp_http::register_account(
        f_empty.client(),
        &st1,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [90u8; 32],
            now_unix: 1500,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(rot_out.id, "old-1");
    assert_eq!(rot_out.public_key, expected_new_pub);
    assert_eq!(rot_out.address_v4, "172.16.0.9");
    assert!(rot_out.warp_plus);
    let after1 = read_disk_data(&p1);
    assert!(after1.pending_key.is_none());
    assert_eq!(after1.account.unwrap().license, "PAID-LIC-123");

    // 2. Определённый отказ PATCH (403 на обоих хостах) -> pendingKey убран, рабочий слот не затронут.
    let s2 = TmpDir::new("fv-rot-def-s");
    let (p2, st2) = open_store(
        &s2,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let f_def = FakeFetch::new("fv-rot-def-f", |call| {
        assert_eq!(call.method, "PATCH");
        FakeReply::ok(403, "forbidden")
    });
    let err_def = warp_http::register_account(
        f_def.client(),
        &st2,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [91u8; 32],
            now_unix: 1600,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err_def.code(), "freevpn.upstream_error");
    assert_eq!(f_def.calls().len(), 2);
    let after2 = read_disk_data(&p2);
    assert_eq!(
        after2.account.unwrap().public_key,
        old_pub,
        "при определённом отказе PATCH рабочий ключ обязан остаться прежним"
    );
    assert!(
        after2.pending_key.is_none(),
        "при определённом отказе PATCH поле pendingKey должно очищаться"
    );

    // 3. Неопределённый отказ PATCH (503 на обоих хостах) -> рабочий слот остаётся нетронутым,
    //    новый ключ лежит в pendingKey, а следующий перевыпуск отправляет тот же ключ.
    let (_, ambig_pub) = warp::keypair_from_secret_bytes([92u8; 32]);
    let s3 = TmpDir::new("fv-rot-amb-s");
    let (p3, st3) = open_store(
        &s3,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let f_amb = FakeFetch::new("fv-rot-amb-f", |call| {
        assert_eq!(call.method, "PATCH");
        FakeReply::ok(503, "gateway timeout")
    });
    let err_amb = warp_http::register_account(
        f_amb.client(),
        &st3,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [92u8; 32],
            now_unix: 1700,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err_amb.code(), "freevpn.upstream_error");
    let mid3 = read_disk_data(&p3);
    assert_eq!(
        mid3.account.as_ref().unwrap().public_key,
        old_pub,
        "при неопределённом отказе PATCH основной слот обязан сохранить рабочий ключ"
    );
    assert_eq!(
        mid3.pending_key.as_ref().map(|pk| pk.public_key.as_str()),
        Some(ambig_pub.as_str()),
        "при неопределённом отказе PATCH новый ключ обязан остаться в pendingKey"
    );

    // Повторный перевыпуск с ДРУГИМ secret обязан отправить тот же ключ из pendingKey.
    let ambig_pub_in = ambig_pub.clone();
    let f_amb_retry = FakeFetch::new("fv-rot-amb-retry-f", move |call| {
        assert_eq!(call.method, "PATCH");
        let body: Value = serde_json::from_str(&call.body).unwrap();
        assert_eq!(
            body["key"], ambig_pub_in,
            "повторный перевыпуск после неопределённого PATCH обязан слать прежний pendingKey"
        );
        FakeReply::ok(204, "")
    });
    let retry_out = warp_http::register_account(
        f_amb_retry.client(),
        &st3,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [99u8; 32],
            now_unix: 1710,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(retry_out.public_key, ambig_pub);
    let after3 = read_disk_data(&p3);
    assert_eq!(after3.account.unwrap().public_key, ambig_pub);
    assert!(after3.pending_key.is_none());

    // 3b. Определённый транспортный отказ PATCH (TLS exit 14 на обоих хостах) ->
    //     pendingKey очищается, рабочий слот остаётся прежним.
    let s3b = TmpDir::new("fv-rot-tls-s");
    let (p3b, st3b) = open_store(
        &s3b,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let f_tls = FakeFetch::new("fv-rot-tls-f", |call| {
        assert_eq!(call.method, "PATCH");
        exit(14, "certificate verify failed")
    });
    let err_tls = warp_http::register_account(
        f_tls.client(),
        &st3b,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [93u8; 32],
            now_unix: 1750,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err_tls.code(), "freevpn.upstream_error");
    assert_eq!(f_tls.calls().len(), 2);
    let after3b = read_disk_data(&p3b);
    assert_eq!(
        after3b.account.unwrap().public_key,
        old_pub,
        "при ошибке TLS PATCH рабочий ключ обязан остаться прежним"
    );
    assert!(
        after3b.pending_key.is_none(),
        "при ошибке TLS PATCH pendingKey обязан очиститься"
    );

    // 3c. Неопределённый транспортный отказ PATCH (Network exit 10 на обоих хостах) ->
    //     рабочий слот не испорчен (создание туннеля с reuseAccount=true берёт рабочий ключ),
    //     pendingKey остаётся на диске до ответа на повтор.
    let (_, net_pub) = warp::keypair_from_secret_bytes([94u8; 32]);
    let s3c = TmpDir::new("fv-rot-net-s");
    let (p3c, st3c) = open_store(
        &s3c,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let f_net = FakeFetch::new("fv-rot-net-f", |call| {
        assert_eq!(call.method, "PATCH");
        exit(10, "connection reset by peer")
    });
    let err_net = warp_http::register_account(
        f_net.client(),
        &st3c,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [94u8; 32],
            now_unix: 1760,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err_net.code(), "freevpn.upstream_error");
    assert_eq!(f_net.calls().len(), 2);
    let mid3c = read_disk_data(&p3c);
    assert_eq!(
        mid3c.account.as_ref().unwrap().public_key,
        old_pub,
        "при сетевом обрыве PATCH основной слот обязан сохранить рабочий ключ"
    );
    assert_eq!(
        mid3c.pending_key.as_ref().map(|pk| pk.public_key.as_str()),
        Some(net_pub.as_str()),
        "при сетевом обрыве PATCH новый ключ обязан остаться в pendingKey"
    );
    // Офлайн-создание туннеля после сетевого обрыва PATCH обязано взять рабочий ключ old_pub.
    let reuse_plan = warp::prepare_create_reuse_account(
        &mid3c,
        &[],
        &[],
        &ApplyRequest {
            action: "create".to_owned(),
            endpoint: "162.159.192.1:2408".to_owned(),
            colo: String::new(),
            mode: TargetMode::Kernel,
            target_id: String::new(),
            name: "WARP".to_owned(),
            address_v4: String::new(),
            protocol: "awg".to_owned(),
            awg: None,
            reuse_account: true,
        },
    )
    .unwrap();
    assert_eq!(reuse_plan.tunnel_account().public_key, old_pub);

    // Повтор шлёт прежний net_pub; определённый отказ (403, 429, TLS) убирает pendingKey,
    // и следующий перевыпуск идёт с новым ключом, а не упирается в отвергнутый.
    for (n, reply, code) in [
        (0u8, FakeReply::ok(403, "rejected"), "freevpn.upstream_error"),
        (1, FakeReply::ok(429, "rate limited"), "freevpn.rate_limited"),
        (2, exit(14, "tls handshake failed"), "freevpn.upstream_error"),
    ] {
        let dir = TmpDir::new(&format!("fv-rot-rep-{n}-s"));
        let (path, store) = open_store(&dir, Some(&mid3c));
        let sent = |f: &FakeFetch| -> Vec<String> {
            f.calls()
                .iter()
                .map(|c| {
                    assert_eq!(c.method, "PATCH");
                    let body: Value = serde_json::from_str(&c.body).unwrap();
                    body["key"].as_str().unwrap().to_owned()
                })
                .collect()
        };
        let params = |req, secret| RegisterParams {
            tunnels: &[],
            req,
            secret,
            now_unix: 1770,
            route: None,
        };
        let force = RegisterRequest {
            force: true,
            relay_url: String::new(),
        };

        let refused = FakeFetch::new(&format!("fv-rot-rep-{n}-no"), move |_| reply.clone());
        let err =
            warp_http::register_account(refused.client(), &store, params(&force, [95 + n; 32]))
                .await
                .err()
                .unwrap();
        assert_eq!(err.code(), code);
        assert_eq!(sent(&refused), [net_pub.clone(), net_pub.clone()]);
        let disk = read_disk_data(&path);
        assert_eq!(disk.account.unwrap().public_key, old_pub);
        assert!(disk.pending_key.is_none(), "отказ на повторе обязан убрать pendingKey");

        let (_, next_pub) = warp::keypair_from_secret_bytes([105 + n; 32]);
        let accepted = FakeFetch::new(&format!("fv-rot-rep-{n}-ok"), |_| FakeReply::ok(204, ""));
        warp_http::register_account(accepted.client(), &store, params(&force, [105 + n; 32]))
            .await
            .unwrap();
        assert_eq!(sent(&accepted), [next_pub.as_str()]);
        let disk = read_disk_data(&path);
        assert_eq!(disk.account.unwrap().public_key, next_pub);
        assert!(disk.pending_key.is_none());
    }

    // 3d. После неопределённого PATCH (503) повтор получает 404 -> pendingKey снимается
    //     и выполняется новая регистрация POST /reg.
    let (_, d3_pub) = warp::keypair_from_secret_bytes([99u8; 32]);
    let s3d = TmpDir::new("fv-rot-amb-404-s");
    let (p3d, st3d) = open_store(
        &s3d,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let f_3d_amb = FakeFetch::new("fv-rot-amb-404-a", |_| FakeReply::ok(503, "down"));
    assert!(
        warp_http::register_account(
            f_3d_amb.client(),
            &st3d,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest {
                    force: true,
                    relay_url: String::new(),
                },
                secret: [99u8; 32],
                now_unix: 1790,
                route: None,
            },
        )
        .await
        .is_err()
    );
    assert_eq!(
        read_disk_data(&p3d)
            .pending_key
            .as_ref()
            .map(|pk| pk.public_key.as_str()),
        Some(d3_pub.as_str())
    );
    let f_3d_404 = FakeFetch::new("fv-rot-amb-404-b", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-1") => {
                let body: Value = serde_json::from_str(&call.body).unwrap();
                assert_eq!(body["key"], d3_pub);
                FakeReply::ok(404, "gone")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("fresh-after-404", "tok-f404", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/fresh-after-404/account") => {
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/fresh-after-404/account") => {
                FakeReply::ok(
                    200,
                    json!({"account_type":"unlimited","warp_plus":true,"quota":100}).to_string(),
                )
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let out_3d = warp_http::register_account(
        f_3d_404.client(),
        &st3d,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [100u8; 32],
            now_unix: 1795,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out_3d.id, "fresh-after-404");
    let after3d = read_disk_data(&p3d);
    assert!(after3d.pending_key.is_none());
    assert_eq!(after3d.account.unwrap().id, "fresh-after-404");

    // 4. B5: PATCH 404 -> POST /reg -> PUT /account 403 (1014 device limit):
    // новый аккаунт сохраняется, DELETE не вызывается ни для нового, ни для старого.
    let s4 = TmpDir::new("fv-b5-keep-s");
    let (p4, st4) = open_store(
        &s4,
        Some(&ModuleData {
            account: Some(old.clone()),
            ..ModuleData::default()
        }),
    );
    let fail_carry = FakeFetch::new("fv-b5-keep-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-1") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("new-1", "tok-new-1", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/new-1/account") => FakeReply::ok(
                403,
                json!({"errors":[{"code":1014,"message":"Too many devices"}]}).to_string(),
            ),
            other => panic!("неожиданный вызов (DELETE быть не должно): {other:?}"),
        }
    });
    let kept = warp_http::register_account(
        fail_carry.client(),
        &st4,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [9u8; 32],
            now_unix: 2000,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(kept.id, "new-1");
    assert_eq!(kept.address_v4, "172.16.0.9");
    assert!(!kept.warp_plus);
    let disk4 = read_disk_data(&p4);
    assert_eq!(disk4.pending_retire, []);
    assert_eq!(disk4.account.unwrap().id, "new-1");
    assert!(disk4.pending_register.is_none());
    assert!(disk4.pending_key.is_none());
    assert!(
        fail_carry.calls().iter().all(|c| c.method != "DELETE"),
        "при неудачном переносе лицензии новый аккаунт не откатывается"
    );

    // 5. Успешный перенос лицензии и сохранение custom_ipv4.
    let s5 = TmpDir::new("fv-b5-ok-s");
    let (p5, st5) = open_store(
        &s5,
        Some(&ModuleData {
            account: Some(old),
            ..ModuleData::default()
        }),
    );
    let ok_carry = FakeFetch::new("fv-b5-ok-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-1") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("new-2", "tok-new-2", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/new-2/account") => {
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/new-2/account") => FakeReply::ok(
                200,
                json!({"account_type":"unlimited","warp_plus":true,"quota":1000}).to_string(),
            ),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let out_ok = warp_http::register_account(
        ok_carry.client(),
        &st5,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [10u8; 32],
            now_unix: 2000,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out_ok.id, "new-2");
    assert_eq!(out_ok.address_v4, "172.16.0.9");
    assert!(out_ok.warp_plus);
    assert!(!out_ok.license_unverified);
    assert_eq!(read_disk_data(&p5).pending_retire, [], "old уже вернул 404");
}

// B6, B7: relay validation скрывает URL, режет запрещённые литеральные IP и localhost,
// не шлёт старый токен на relay; при перевыпуске с relay + платной лицензией новый аккаунт
// сохраняется (B5), лицензия на relay не идёт, прежний аккаунт не снимается.
#[tokio::test]
async fn warp_b6_b7_relay_guard_and_no_token_leak() {
    for bad in [
        "http://relay.example",
        "https://localhost/v0a4005",
        "https://sub.localhost/v0a4005",
        "https://127.0.0.1/v0a4005",
        "https://[::1]/v0a4005",
        "https://0.0.0.0/v0a4005",
        "https://[::]/v0a4005",
        "https://10.0.0.1/v0a4005",
        "https://192.168.1.1/v0a4005",
        "https://[fc00::1]/v0a4005",
        "https://100.64.0.1/v0a4005",
        "https://169.254.169.254/v0a4005",
        "https://[fe80::1]/v0a4005",
        "https://[fe80::1%eth0]/v0a4005",
        "https://[fe80::1%]/v0a4005",
        "https://224.0.0.1/v0a4005",
        "https://[ff02::1]/v0a4005",
        "https://255.255.255.255/v0a4005",
        "https://[::ffff:127.0.0.1]/v0a4005",
        "https://[not-ip]/v0a4005",
        "https://relay.example:0/v0a4005",
        "https://relay.example\\secret",
        "https://user:secretpass@relay.example",
        "https://relay.example?secret=1",
        "https://relay.example#secret",
    ] {
        let err = warp::normalize_relay_base_url(bad).unwrap_err();
        assert_eq!(err.code(), "freevpn.invalid_input", "{bad}");
        assert!(!err.to_string().contains("secret"), "{bad}: {err}");
    }
    assert_eq!(
        warp::normalize_relay_base_url("https://RELAY.EXAMPLE").unwrap(),
        "https://relay.example/v0a4005"
    );

    let mut existing = sample_acct("orig-1", "SECRET-OFFICIAL-TOK", [11u8; 32]);
    existing.warp_plus = true;
    existing.account_type = "unlimited".to_owned();
    existing.license = "PAID-DO-NOT-LEAK".to_owned();
    let dir = TmpDir::new("fv-b7-s");
    let (_p, store) = open_store(
        &dir,
        Some(&ModuleData {
            account: Some(existing),
            ..ModuleData::default()
        }),
    );
    let fetch = FakeFetch::new("fv-b7-f", |call| {
        assert_eq!(call.url, "https://relay.example/v0a4005/reg");
        assert!(!call.headers.contains_key("authorization"));
        FakeReply::ok(
            200,
            reg_ok_json("relay-dev", "tok-relay", true, "free", ""),
        )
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
            secret: [12u8; 32],
            now_unix: 2000,
            route: None,
        },
    )
    .await
    .unwrap();
    let data = read_store(&store);
    let saved = data.account.as_ref().unwrap();
    assert_eq!(
        saved.token_origin,
        TokenOrigin::CustomRelay("https://relay.example/v0a4005".to_owned())
    );
    assert_eq!(out.token_origin, PublicTokenOrigin::Relay);
    assert_eq!(
        data.pending_retire,
        [],
        "прежняя регистрация с лицензией не снимается при переходе на relay (B5)"
    );
    assert_eq!(fetch.calls().len(), 1, "лицензия не отправляется на relay");
}

// B8, B9, B10: импорт JSON/TOML/.conf; импортированный аккаунт с токеном
// поддерживает привязку лицензии и снятие регистрации у Cloudflare (как в 2.x).
#[tokio::test]
async fn warp_b8_b9_b10_item7_import_with_token_allows_license_and_delete() {
    let (priv_k, pub_k) = warp::keypair_from_secret_bytes([13u8; 32]);
    let toml_raw = format!(
        "device_id = 'imp-dev-1'\naccess_token = 'imp-tok-1'\nprivate_key = '{priv_k}'\nlicense_key = 'LIC-IMP'\n"
    );
    let mut data = ModuleData::default();
    let outcome = warp::import_account(&mut data, &[], &toml_raw, 500).unwrap();
    assert!(outcome.has_token);
    assert!(outcome.imported);
    assert_eq!(outcome.public_key, pub_k);
    assert_eq!(outcome.token_origin, PublicTokenOrigin::Official);

    // Привязка лицензии на импортированном аккаунте с токеном идёт в Cloudflare API.
    let dir = TmpDir::new("fv-imp-s");
    let (_p, store) = open_store(&dir, Some(&data));
    let lic_fetch = FakeFetch::new("fv-imp-lic-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/imp-dev-1/account") => {
                assert_eq!(
                    call.headers.get("authorization").map(String::as_str),
                    Some("Bearer imp-tok-1")
                );
                FakeReply::ok(200, "{}")
            }
            ("GET", u) if u == format!("{API_BASE_PRIMARY}/reg/imp-dev-1/account") => {
                FakeReply::ok(
                    200,
                    json!({"account_type":"unlimited","warp_plus":true,"quota":500}).to_string(),
                )
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let pub_card = warp_http::set_license(lic_fetch.client(), &store, "NEW-PAID-KEY", None)
        .await
        .unwrap();
    assert!(pub_card.warp_plus);
    assert!(!pub_card.license_unverified);

    // Удаление импортированного аккаунта с токеном ставит его в очередь на DELETE /reg/{id}.
    let mut after = read_store(&store);
    warp::delete_account(&mut after, &[]).unwrap();
    assert!(after.account.is_none());
    let retired = after.pending_retire.pop().expect("аккаунт обязан ждать снятия");
    assert_eq!(retired.id, "imp-dev-1");
    let del_fetch = FakeFetch::new("fv-imp-del-f", |call| {
        assert_eq!(call.method, "DELETE");
        assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg/imp-dev-1"));
        FakeReply::ok(204, "")
    });
    warp_http::retire_account(del_fetch.client(), &retired, None)
        .await
        .unwrap();
    assert_eq!(del_fetch.calls().len(), 1);

    // Импорт `.conf` без токена: лицензия отклоняется с `freevpn.token_required`, удаление локальное.
    let conf_raw = format!(
        "[Interface]\nPrivateKey = {priv_k}\nAddress = 172.16.0.4/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"
    );
    let conf_out = warp::import_account(&mut after, &[], &conf_raw, 600).unwrap();
    assert!(!conf_out.has_token);
    assert_eq!(conf_out.token_origin, PublicTokenOrigin::Unknown);

    let tdir = TmpDir::new("fv-imp-tokless-s");
    let (_tp, tstore) = open_store(&tdir, Some(&after));
    let zero_http = FakeFetch::new("fv-imp-zero-f", |c| {
        panic!("сеть не должна вызываться: {c:?}")
    });
    let err = warp_http::set_license(zero_http.client(), &tstore, "ANY-KEY", None)
        .await
        .unwrap_err();
    assert_eq!(err.code(), "freevpn.token_required");
    warp::delete_account(&mut after, &[]).unwrap();
    assert!(after.account.is_none());
    assert_eq!(after.pending_retire, []);

    // Несоответствующая пара ключей отклоняется 400.
    let (_, other_pub) = warp::keypair_from_secret_bytes([14u8; 32]);
    let bad_pair = json!({"privateKey": priv_k, "publicKey": other_pub}).to_string();
    assert_eq!(
        warp::parse_account_import(&bad_pair, 700).unwrap_err().code(),
        "freevpn.invalid_input"
    );
}
