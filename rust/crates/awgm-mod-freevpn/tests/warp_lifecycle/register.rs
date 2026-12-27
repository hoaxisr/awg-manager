//! Регистрация, запасной адрес и откат.

use super::*;

// B1, B2, B4: двухшаговая регистрация v0a4005 (POST /reg + PATCH warp_enabled),
// запись черновика pendingRegister на диск сразу после POST /reg (до PATCH), срок запроса 15 с,
// бесплатная лицензия не сохраняется; некорректный ответ откатывает регистрацию через DELETE.
#[tokio::test]
async fn warp_b1_b2_b4_register_flow_and_malformed_rollback() {
    assert_eq!(
        WARP_API_TIMEOUT_SEC, 15,
        "срок HTTP-запроса к WARP API обязан быть 15 с"
    );
    let store_dir = TmpDir::new("fv-b1-store");
    let (data_path, store) = open_store(&store_dir, None);
    let data_path_check = data_path.clone();

    let fetch = FakeFetch::new("fv-b1-fetch", move |call| {
        assert_eq!(call.timeout_sec, Some(WARP_API_TIMEOUT_SEC));
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => FakeReply::ok(
                200,
                reg_ok_json("dev-1", "tok-1", false, "free", "FREE-AUTO-KEY"),
            ),
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/dev-1") => {
                assert_eq!(
                    call.headers.get("authorization").map(String::as_str),
                    Some("Bearer tok-1")
                );
                // К моменту PATCH черновик регистрации (id + token) обязан лежать в pendingRegister,
                // а основной слот account ещё пуст до завершения регистрации.
                let on_disk = read_disk_data(&data_path_check);
                assert!(
                    on_disk.account.is_none(),
                    "основной слот не должен заполняться до подтверждения PATCH"
                );
                let draft = on_disk
                    .pending_register
                    .expect("черновик регистрации должен быть записан в pendingRegister до PATCH");
                assert_eq!(draft.id, "dev-1");
                assert_eq!(draft.token, "tok-1");
                FakeReply::ok(
                    200,
                    reg_ok_json("dev-1", "tok-1", true, "free", "FREE-AUTO-KEY"),
                )
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });

    let outcome = warp_http::register_account(
        fetch.client(),
        &store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [1u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(outcome.id, "dev-1");
    let after_ok = read_store(&store);
    assert!(after_ok.pending_register.is_none());
    let saved = after_ok.account.unwrap();
    assert_eq!(saved.token_origin, TokenOrigin::Official);
    assert!(!saved.warp_plus);
    assert!(
        saved.license.is_empty(),
        "бесплатная лицензия не должна сохраняться"
    );

    // Некорректный ключ пира в ответе — откат через DELETE /reg/{id}, файл не содержит аккаунта.
    let bad_dir = TmpDir::new("fv-b2-store");
    let (_bad_path, bad_store) = open_store(&bad_dir, None);
    let bad_fetch = FakeFetch::new("fv-b2-fetch", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => FakeReply::ok(
                200,
                json!({
                    "id": "dev-bad",
                    "token": "tok-bad",
                    "warp_enabled": true,
                    "config": {
                        "peers": [{"public_key": "not-valid-base64"}],
                        "interface": {"addresses": {"v4": "172.16.0.2"}}
                    }
                })
                .to_string(),
            ),
            ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/dev-bad") => {
                FakeReply::ok(204, "")
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });

    let err = warp_http::register_account(
        bad_fetch.client(),
        &bad_store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [2u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.code(), "freevpn.upstream_error");
    assert!(read_store(&bad_store).account.is_none());
    assert_eq!(bad_fetch.calls().len(), 2);
    assert_eq!(bad_fetch.calls()[1].method, "DELETE");
}

// B6: переход на запасной хост API_BASE_ALT при сетевом отказе, TLS, 403, 429 и 5xx;
// при 400 перехода нет; создание отдельного аккаунта для туннеля также переходит на alt
// и сразу записывает pendingCreate на диск.
#[tokio::test]
async fn warp_item5_new_registration_and_create_fallback_to_alt_host() {
    for (label, primary_reply) in [
        ("network", exit(10, "connection reset by peer")),
        ("tls", exit(14, "certificate verify failed")),
        ("403", FakeReply::ok(403, "blocked")),
        ("429", FakeReply::ok(429, "rate")),
        ("503", FakeReply::ok(503, "unavailable")),
    ] {
        let sdir = TmpDir::new(&format!("fv-alt-{label}-s"));
        let (_p, store) = open_store(&sdir, None);
        let fetch = FakeFetch::new(&format!("fv-alt-{label}-f"), move |call| {
            if call.url == format!("{API_BASE_PRIMARY}/reg") {
                primary_reply.clone()
            } else if call.url == format!("{API_BASE_ALT}/reg") {
                FakeReply::ok(200, reg_ok_json("alt-dev", "alt-tok", true, "free", ""))
            } else {
                panic!("неожиданный URL ({label}): {}", call.url);
            }
        });

        let out = warp_http::register_account(
            fetch.client(),
            &store,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest::default(),
                secret: [3u8; 32],
                now_unix: 1000,
                route: None,
            },
        )
        .await
        .unwrap_or_else(|e| panic!("случай {label} обязан перейти на alt: {e}"));
        assert_eq!(out.id, "alt-dev");
        assert_eq!(
            read_store(&store).account.unwrap().token_origin,
            TokenOrigin::Official,
            "случай {label}: ответ запасного хоста обязан сохранять Official"
        );
        assert_eq!(fetch.calls().len(), 2, "случай {label}");
        assert_eq!(fetch.calls()[1].url, format!("{API_BASE_ALT}/reg"));
    }

    // То же при создании отдельного аккаунта для нового туннеля (`apply create`, reuseAccount=false).
    let cdir = TmpDir::new("fv-alt-create-s");
    let init = ModuleData {
        account: Some(sample_acct("main-1", "tok-main", [4u8; 32])),
        ..ModuleData::default()
    };
    let (cpath, cstore) = open_store(&cdir, Some(&init));
    let cfetch = FakeFetch::new("fv-alt-create-f", |call| {
        if call.url == format!("{API_BASE_PRIMARY}/reg") {
            exit(10, "dial tcp: timeout")
        } else if call.url == format!("{API_BASE_ALT}/reg") {
            FakeReply::ok(
                200,
                reg_ok_json("tun-alt", "tok-tun-alt", true, "free", ""),
            )
        } else {
            panic!("неожиданный URL: {}", call.url);
        }
    });
    let req = ApplyRequest { colo: "HEL".to_owned(), ..create_request() };
    let plan = warp_http::prepare_create_new_account(
        cfetch.client(),
        &cstore,
        new_params(&req, [5u8; 32], 1000),
    )
    .await
    .unwrap();
    assert_eq!(plan.tunnel_account().id, "tun-alt");
    assert_eq!(plan.name(), "WARP HEL");
    assert_eq!(cfetch.calls().len(), 2);
    let on_disk = read_disk_data(&cpath);
    assert_eq!(
        on_disk.pending_create.as_ref().map(|p| p.account.id.as_str()),
        Some("tun-alt"),
        "pendingCreate обязан быть записан на диск сразу после POST /reg"
    );

    // Ошибка 400 не уходит на запасной хост.
    let nr_dir = TmpDir::new("fv-nr-s");
    let (_nr_p, nr_store) = open_store(&nr_dir, None);
    let no_retry = FakeFetch::new("fv-nr-f", |call| {
        assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg"));
        FakeReply::ok(400, "bad request")
    });
    let err = warp_http::register_account(
        no_retry.client(),
        &nr_store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [6u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.code(), "freevpn.upstream_error");
    assert_eq!(no_retry.calls().len(), 1);
}

// B6 + откат: сбой PATCH warp_enabled на основном хосте откатывает DELETE на основном
// и успешно переходит на запасной хост.
#[tokio::test]
async fn warp_item5_patch_failure_rolls_back_then_falls_back_to_alt() {
    let dir = TmpDir::new("fv-pf-s");
    let (_p, store) = open_store(&dir, None);
    let fetch = FakeFetch::new("fv-pf-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("prim-half", "tok-half", false, "free", ""))
            }
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/prim-half") => {
                FakeReply::ok(503, "upstream down")
            }
            ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/prim-half") => {
                FakeReply::ok(204, "")
            }
            ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
                FakeReply::ok(200, reg_ok_json("alt-ok", "tok-alt-ok", true, "free", ""))
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });

    let out = warp_http::register_account(
        fetch.client(),
        &store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [7u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out.id, "alt-ok");
    let calls = fetch.calls();
    assert_eq!(calls.len(), 4);
    assert_eq!(
        (calls[0].method.as_str(), calls[0].url.as_str()),
        ("POST", format!("{API_BASE_PRIMARY}/reg").as_str())
    );
    assert_eq!(
        (calls[1].method.as_str(), calls[1].url.as_str()),
        ("PATCH", format!("{API_BASE_PRIMARY}/reg/prim-half").as_str())
    );
    assert_eq!(
        (calls[2].method.as_str(), calls[2].url.as_str()),
        ("DELETE", format!("{API_BASE_PRIMARY}/reg/prim-half").as_str())
    );
    assert_eq!(
        (calls[3].method.as_str(), calls[3].url.as_str()),
        ("POST", format!("{API_BASE_ALT}/reg").as_str())
    );
    let body0: Value = serde_json::from_str(&calls[0].body).unwrap();
    let body3: Value = serde_json::from_str(&calls[3].body).unwrap();
    assert_ne!(
        body0["key"], body3["key"],
        "запасной хост обязан получать отдельную ключевую пару"
    );
}

// B2, B62: черновик, чей `DELETE` на основном хосте подтверждён, после успеха на запасном хосте
// не попадает в `pendingRetire` — ни при регистрации, ни при создании туннеля.
#[tokio::test]
async fn warp_retired_draft_is_not_queued_again() {
    let responder = |call: &RecordedCall| match (call.method.as_str(), call.url.as_str()) {
        ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
            FakeReply::ok(200, reg_ok_json("half", "tok-half", false, "free", ""))
        }
        ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/half") => FakeReply::ok(503, "down"),
        ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/half") => FakeReply::ok(204, ""),
        ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
            FakeReply::ok(200, reg_ok_json("alt-ok", "tok-alt", true, "free", ""))
        }
        other => panic!("неожиданный вызов: {other:?}"),
    };

    let d1 = TmpDir::new("fv-dr-reg-s");
    let (p1, st1) = open_store(&d1, None);
    let f1 = FakeFetch::new("fv-dr-reg-f", responder);
    warp_http::register_account(
        f1.client(),
        &st1,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [71u8; 32],
            now_unix: 1000,
            route: None,
        },
    )
    .await
    .unwrap();
    let disk1 = read_disk_data(&p1);
    assert_eq!(disk1.account.unwrap().id, "alt-ok");
    assert_eq!(disk1.pending_retire, []);

    let d2 = TmpDir::new("fv-dr-create-s");
    let init = ModuleData {
        account: Some(sample_acct("prim", "tok-prim", [72u8; 32])),
        ..ModuleData::default()
    };
    let (p2, st2) = open_store(&d2, Some(&init));
    let f2 = FakeFetch::new("fv-dr-create-f", responder);
    let req = create_request();
    warp_http::prepare_create_new_account(
        f2.client(),
        &st2,
        new_params(&req, [73u8; 32], 1000),
    )
    .await
    .unwrap();
    let disk2 = read_disk_data(&p2);
    assert_eq!(disk2.pending_create.unwrap().account.id, "alt-ok");
    assert_eq!(disk2.pending_retire, []);
}

// Ответ `POST /reg` без пригодных id и token — отказ: дальше ничего не спрашивают и не записывают.
#[tokio::test]
async fn warp_register_without_identity_is_refused_and_nothing_saved() {
    for (name, id, token, why) in [
        ("fv-ident-noid", "", "tok", "в ответе нет id/token"),
        ("fv-ident-notok", "dev-1", "", "в ответе нет id/token"),
        ("fv-ident-badid", "a/b", "tok", "некорректный id регистрации"),
        ("fv-ident-badtok", "dev-1", "a\u{1}", "некорректный token регистрации"),
    ] {
        let dir = TmpDir::new(name);
        let (_path, store) = open_store(&dir, None);
        let fetch = FakeFetch::new(&format!("{name}-f"), move |_| {
            FakeReply::ok(200, reg_ok_json(id, token, false, "free", ""))
        });
        let err = warp_http::register_account(
            fetch.client(),
            &store,
            register_params(&RegisterRequest::default(), [3u8; 32], 1000),
        )
        .await
        .expect_err(name);
        assert!(err.to_string().contains(why), "{name}: {err}");
        assert!(fetch.calls().iter().all(|c| c.method == "POST"), "{name}: {:?}", fetch.calls());
        let saved = read_store(&store);
        assert!(saved.account.is_none() && saved.pending_register.is_none(), "{name}");
    }
}
