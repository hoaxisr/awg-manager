//! Что попадает в очередь снятия.

use super::*;

// B10: `.conf` с ключом текущей регистрации не стирает её токен и лицензию; с другим ключом —
// заменяет аккаунт, а файл со своим токеном берётся целиком.
#[test]
fn warp_b10_conf_import_keeps_registration_of_same_key() {
    let mut live = sample_acct("live-1", "tok-live", [93u8; 32]);
    live.license = "LIC-PAID".into();
    live.license_unverified = true;
    live.account_type = "unlimited".into();
    live.warp_plus = true;
    live.token_origin = TokenOrigin::CustomRelay("https://relay.example/v0".into());
    let conf = |key: &str| {
        format!(
            "[Interface]\nPrivateKey = {key}\nAddress = 172.16.0.7/32\n[Peer]\nPublicKey = {WARP_PEER_PUBLIC_KEY}\n"
        )
    };
    let before = ModuleData {
        account: Some(live.clone()),
        ..ModuleData::default()
    };

    let mut data = before.clone();
    warp::import_account(&mut data, &[], &conf(&live.private_key), 900).unwrap();
    let got = data.account.as_ref().unwrap();
    let mut want = live.clone();
    want.address_v4 = "172.16.0.7".into();
    want.address_v6 = got.address_v6.clone();
    want.client_id = got.client_id.clone();
    want.imported = true;
    want.created_at_unix = 900;
    assert!(*got == want, "{got:?}");
    assert!(data.pending_retire.is_empty());

    let mut data = before.clone();
    let (other, _) = warp::keypair_from_secret_bytes([94u8; 32]);
    warp::import_account(&mut data, &[], &conf(&other), 900).unwrap();
    let got = data.account.as_ref().unwrap();
    assert!(!got.has_token && got.token.is_empty() && got.license.is_empty(), "{got:?}");
    assert_eq!(data.pending_retire[0].id, "live-1");

    let mut data = before;
    let json = json!({"id": "file-1", "token": "tok-file", "privateKey": live.private_key});
    warp::import_account(&mut data, &[], &json.to_string(), 900).unwrap();
    let got = data.account.as_ref().unwrap();
    assert_eq!((got.id.as_str(), got.token.as_str()), ("file-1", "tok-file"));
    assert_eq!(got.token_origin, TokenOrigin::Official);
}

// B62: reconcile_owned и remove_deleted_tunnel переносят в `pending_retire` выделенные аккаунты
// удалённых туннелей, но НЕ аккаунт основного слота (reuseAccount=true).
#[test]
fn data_item2_retire_deleted_tunnel_accounts_keeps_primary() {
    let primary = sample_acct("primary-1", "tok-p", [20u8; 32]);
    let ded1 = sample_acct("ded-1", "tok-d1", [21u8; 32]);
    let ded2 = sample_acct("ded-2", "tok-d2", [22u8; 32]);
    let mut data = ModuleData {
        account: Some(primary.clone()),
        owned: vec!["t-aaaaaa".into(), "t-aaaaab".into(), "t-aaaaac".into()],
        tunnel_accounts: vec![
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaaa".into(),
                account: ded1,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaab".into(),
                account: primary,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-aaaaac".into(),
                account: ded2,
            },
        ],
        ..ModuleData::default()
    };

    data.remove_deleted_tunnel("t-aaaaaa");
    assert_eq!(data.owned, ["t-aaaaab", "t-aaaaac"]);
    assert_eq!(data.tunnel_accounts.len(), 2);

    data.remove_deleted_tunnel("t-aaaaab");
    assert_eq!(data.owned, ["t-aaaaac"]);

    let alive = std::collections::BTreeSet::new();
    assert!(data.reconcile_owned(&alive));
    assert!(data.owned.is_empty());
    assert!(data.tunnel_accounts.is_empty());
    // Выведенные из эксплуатации аккаунты сохранены в pending_retire до подтверждённого DELETE,
    // а основной слот туда не попадает.
    let pending_ids: Vec<&str> = data.pending_retire.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(pending_ids, vec!["ded-1", "ded-2"]);
    let ded1 = data.pending_retire[0].clone();
    assert!(data.remove_pending_retire(&ded1));
    assert_eq!(data.pending_retire.len(), 1);
    assert_eq!(data.pending_retire[0].id, "ded-2");

    // Схема PendingCreate не содержит лишнего поля tunnelMode.
    let pc = PendingCreate {
        account: sample_acct("pc-1", "tok-pc1", [28u8; 32]),
        temp_created: true,
    };
    let pc_json = serde_json::to_value(&pc).unwrap();
    assert!(pc_json.get("tunnelMode").is_none());
}

// Отдельный долговечный черновик `pendingRegister` для `force` не затирает рабочий аккаунт и его
// лицензию до успеха; неудачный `DELETE` в `register_account` и `prepare_create_new_account`
// оставляет токен на диске; остановка во время переноса лицензии сохраняет рабочий слот и черновик.
#[tokio::test]
async fn warp_force_draft_registration_preserves_old_account_and_failed_delete_keeps_token() {
    let mut old_paid = sample_acct("old-paid", "tok-old-paid", [29u8; 32]);
    old_paid.warp_plus = true;
    old_paid.account_type = "unlimited".to_owned();
    old_paid.license = "PAID-DO-NOT-LOSE".to_owned();
    let old_pub = old_paid.public_key.clone();

    // 1. force=true (PATCH 404 -> POST /reg warp_enabled=false -> PATCH 503 -> DELETE 503):
    //    рабочий аккаунт с токеном и лицензией не затёрт, а черновик остаётся в pendingRegister.
    let d1 = TmpDir::new("fv-draft-fail-s");
    let (p1, st1) = open_store(
        &d1,
        Some(&ModuleData {
            account: Some(old_paid.clone()),
            ..ModuleData::default()
        }),
    );
    let p1_check = p1.clone();
    let f1 = FakeFetch::new("fv-draft-fail-f", move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-paid") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("draft-1", "tok-draft-1", false, "free", ""))
            }
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/draft-1") => {
                let disk = read_disk_data(&p1_check);
                let live = disk
                    .account
                    .expect("рабочий аккаунт не должен затираться во время force-регистрации");
                assert_eq!(live.id, "old-paid");
                assert_eq!(live.public_key, old_pub);
                assert_eq!(live.token, "tok-old-paid");
                assert_eq!(live.license, "PAID-DO-NOT-LOSE");
                let draft = disk
                    .pending_register
                    .expect("черновик обязан лежать в pendingRegister до PATCH");
                assert_eq!(draft.id, "draft-1");
                assert_eq!(draft.token, "tok-draft-1");
                FakeReply::ok(503, "patch down")
            }
            ("DELETE", u) if u.ends_with("/reg/draft-1") => FakeReply::ok(503, "delete down"),
            ("POST", u) if u == format!("{API_BASE_ALT}/reg") => FakeReply::ok(503, "alt down"),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let err1 = warp_http::register_account(
        f1.client(),
        &st1,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [30u8; 32],
            now_unix: 2200,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err1.code(), "freevpn.upstream_error");
    let after1 = read_disk_data(&p1);
    let kept_old = after1.account.unwrap();
    assert_eq!(kept_old.id, "old-paid");
    assert_eq!(kept_old.token, "tok-old-paid");
    assert_eq!(kept_old.license, "PAID-DO-NOT-LOSE");
    let kept_draft = after1
        .pending_register
        .expect("при неудачном DELETE черновик pendingRegister обязан остаться на диске");
    assert_eq!(kept_draft.id, "draft-1");
    assert_eq!(kept_draft.token, "tok-draft-1");

    // 2. prepare_create_new_account: POST /reg (warp_enabled=false) -> PATCH 503 -> DELETE 503:
    //    pendingCreate НЕ стирается до подтверждённого DELETE.
    let d2 = TmpDir::new("fv-pcreate-faildel-s");
    let (p2, st2) = open_store(
        &d2,
        Some(&ModuleData {
            account: Some(old_paid.clone()),
            ..ModuleData::default()
        }),
    );
    let f2 = FakeFetch::new("fv-pcreate-faildel-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => FakeReply::ok(
                200,
                reg_ok_json("half-create", "tok-half-create", false, "free", ""),
            ),
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/half-create") => {
                FakeReply::ok(503, "patch fail")
            }
            ("DELETE", u) if u.ends_with("/reg/half-create") => FakeReply::ok(503, "del fail"),
            ("POST", u) if u == format!("{API_BASE_ALT}/reg") => FakeReply::ok(503, "alt fail"),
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
    let err2 = warp_http::prepare_create_new_account(
        f2.client(),
        &st2,
        CreateNewParams {
            tunnels: &[],
            used_ipv4: &[],
            req: &req,
            secret: [31u8; 32],
            now_unix: 2210,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err2.code(), "freevpn.upstream_error");
    let after2 = read_disk_data(&p2);
    let kept_pc = after2
        .pending_create
        .expect("при неудачном DELETE pendingCreate обязан остаться на диске с токеном");
    assert_eq!(kept_pc.account.id, "half-create");
    assert_eq!(kept_pc.account.token, "tok-half-create");

    // 3. Остановка модуля (stop_tx=true -> Cancelled) во время переноса лицензии PUT /account:
    //    POST /reg завершается штатно, в обработчике PUT /account проверяем диск и подаём stop_tx
    //    при заблокированном ответе PUT -> рабочий слот и лицензия не потеряны, черновик на диске.
    let d3 = TmpDir::new("fv-draft-cancel-lic-s");
    let (p3, st3) = open_store(
        &d3,
        Some(&ModuleData {
            account: Some(old_paid),
            ..ModuleData::default()
        }),
    );
    let p3_check = p3.clone();
    let (stop_tx, stop_rx) = watch::channel(false);
    let (hold_tx_init, hold_rx) = std::sync::mpsc::channel::<()>();
    let hold_rx = Arc::new(Mutex::new(hold_rx));
    let f3 = FakeFetch::with_stop("fv-draft-cancel-lic-f", Some(stop_rx), move |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/old-paid") => {
                FakeReply::ok(404, "not found")
            }
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("draft-lic", "tok-draft-lic", true, "free", ""))
            }
            ("PUT", u) if u == format!("{API_BASE_PRIMARY}/reg/draft-lic/account") => {
                let disk = read_disk_data(&p3_check);
                assert_eq!(disk.account.as_ref().map(|a| a.id.as_str()), Some("old-paid"));
                assert_eq!(
                    disk.pending_register.as_ref().map(|a| a.id.as_str()),
                    Some("draft-lic")
                );
                let _ = stop_tx.send(true);
                let _ = hold_rx.lock().unwrap().recv();
                FakeReply::ok(200, "{}")
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    // `hold_tx` объявлен после `f3`, чтобы при выходе/панике закрывался раньше `FakeFetch::drop`.
    let _hold_tx = hold_tx_init;
    let err3 = warp_http::register_account(
        f3.client(),
        &st3,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest {
                force: true,
                relay_url: String::new(),
            },
            secret: [32u8; 32],
            now_unix: 2220,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err3.code(), "freevpn.upstream_error");
    assert!(
        f3.calls()
            .iter()
            .any(|c| c.method == "PUT" && c.url.ends_with("/reg/draft-lic/account")),
        "отмена обязана сработать именно на шаге PUT /account"
    );
    let after3 = read_disk_data(&p3);
    let live3 = after3.account.unwrap();
    assert_eq!(live3.id, "old-paid");
    assert_eq!(live3.license, "PAID-DO-NOT-LOSE");
    let draft3 = after3
        .pending_register
        .expect("черновик обязан сохраниться в pendingRegister при остановке на PUT /account");
    assert_eq!(draft3.id, "draft-lic");
    assert_eq!(draft3.token, "tok-draft-lic");
}

// Регрессия B1: разные ключевые пары на запасном хосте Cloudflare и различение реальных
// регистраций строго по ID в `pending_retire` (с сохранением защиты импортированного `.conf`).
#[tokio::test]
async fn warp_b1_distinct_keys_on_failover_and_id_based_pending_retire() {
    // 1. Отказ PATCH+DELETE на primary + успех на alt: ключи разные, abn-1 остаётся в pending_retire.
    let d1 = TmpDir::new("fv-b1-alt-ok-s");
    let (p1, st1) = open_store(&d1, None);
    let f1 = FakeFetch::new("fv-b1-alt-ok-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("abn-prim", "tok-abn-p", false, "free", ""))
            }
            ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/abn-prim") => {
                FakeReply::ok(503, "primary patch down")
            }
            ("DELETE", u) if u == format!("{API_BASE_PRIMARY}/reg/abn-prim") => {
                FakeReply::ok(503, "primary delete down")
            }
            ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
                FakeReply::ok(200, reg_ok_json("alt-good", "tok-alt-g", true, "free", ""))
            }
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    let out1 = warp_http::register_account(
        f1.client(),
        &st1,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [41u8; 32],
            now_unix: 2300,
            route: None,
        },
    )
    .await
    .unwrap();
    assert_eq!(out1.id, "alt-good");
    let disk1 = read_disk_data(&p1);
    assert_eq!(disk1.account.unwrap().id, "alt-good");
    assert_eq!(disk1.pending_retire.len(), 1);
    assert_eq!(disk1.pending_retire[0].id, "abn-prim");
    assert_eq!(disk1.pending_retire[0].token, "tok-abn-p");
    assert_ne!(
        disk1.pending_retire[0].public_key, out1.public_key,
        "брошенная и успешная регистрации на разных хостах обязаны иметь разные ключи"
    );

    // 2. Оба хоста упали на PATCH+DELETE: оба токена сохраняются и после сведения оба в pending_retire.
    let d2 = TmpDir::new("fv-b1-both-fail-s");
    let (p2, st2) = open_store(&d2, None);
    let f2 = FakeFetch::new("fv-b1-both-fail-f", |call| {
        match (call.method.as_str(), call.url.as_str()) {
            ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                FakeReply::ok(200, reg_ok_json("abn-a", "tok-a", false, "free", ""))
            }
            ("POST", u) if u == format!("{API_BASE_ALT}/reg") => {
                FakeReply::ok(200, reg_ok_json("abn-b", "tok-b", false, "free", ""))
            }
            ("PATCH", _) => FakeReply::ok(503, "patch fail"),
            ("DELETE", _) => FakeReply::ok(503, "delete fail"),
            other => panic!("неожиданный вызов: {other:?}"),
        }
    });
    assert!(
        warp_http::register_account(
            f2.client(),
            &st2,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest::default(),
                secret: [42u8; 32],
                now_unix: 2310,
                route: None,
            },
        )
        .await
        .is_err()
    );
    let disk2 = read_disk_data(&p2);
    let kept_draft = disk2
        .pending_register
        .expect("один неснятый черновик обязан остаться в pendingRegister");
    assert_eq!(
        disk2.pending_retire.len(),
        1,
        "второй неснятый токен обязан остаться в pendingRetire"
    );
    assert_ne!(
        kept_draft.public_key, disk2.pending_retire[0].public_key,
        "регистрации на разных хостах обязаны иметь разные публичные ключи"
    );
    let mut ids = [
        kept_draft.id.as_str(),
        disk2.pending_retire[0].id.as_str(),
    ];
    ids.sort_unstable();
    assert_eq!(
        ids,
        ["abn-a", "abn-b"],
        "при отказе обоих хостов оба токена обязаны сохраниться на диске"
    );

    // 3. Даже при одинаковом public_key две реальные регистрации с разными id не смешиваются,
    //    а импортированный .conf без токена по-прежнему защищается по public_key.
    let reg_a = sample_acct("reg-a", "tok-ra", [43u8; 32]);
    let reg_b = sample_acct("reg-b", "tok-rb", [43u8; 32]);
    assert_eq!(reg_a.public_key, reg_b.public_key);

    let mut md_both = ModuleData::default();
    assert!(md_both.push_pending_retire(reg_a.clone()));
    assert!(md_both.push_pending_retire(reg_b.clone()));
    assert_eq!(
        md_both.pending_retire.len(),
        2,
        "две регистрации с разными id обязаны обе попадать в pendingRetire даже при совпадении ключа"
    );
    assert!(md_both.remove_pending_retire(&reg_b));
    assert_eq!(md_both.pending_retire.len(), 1);
    assert_eq!(md_both.pending_retire[0].id, "reg-a");

    let mut md = ModuleData {
        account: Some(reg_b.clone()),
        ..ModuleData::default()
    };
    assert!(!md.is_primary_account(&reg_a));
    assert!(md.push_pending_retire(reg_a.clone()));
    assert!(!md.remove_pending_retire(&reg_b));
    assert!(md.has_pending_retire(&reg_a));
    assert_eq!(md.pending_retire.len(), 1);

    let mut conf_acct = sample_acct("imported-deadbeef", "", [43u8; 32]);
    conf_acct.has_token = false;
    conf_acct.imported = true;
    conf_acct.token_origin = TokenOrigin::Unknown;
    let mut md_conf = ModuleData {
        account: Some(conf_acct),
        ..ModuleData::default()
    };
    assert!(
        md_conf.is_primary_account(&reg_a),
        "импортированный .conf без токена обязан защищаться от снятия по совпадению public_key"
    );
    assert!(!md_conf.push_pending_retire(reg_a));
}

// Регрессия B3: ошибка записи `Storage` во втором `persist_target_account` при `!warp_enabled`
// и неудачном `DELETE` не стирает уже записанный на диск черновик (`pendingRegister`/`pendingCreate`).
#[tokio::test]
async fn warp_b3_storage_error_with_failed_delete_keeps_pending_token() {
    struct PartDirGuard(PathBuf);
    impl Drop for PartDirGuard {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir(&self.0);
        }
    }

    // 1. register_account (`pendingRegister`).
    {
        let dir = TmpDir::new("fv-b3-reg-s");
        let (path, store) = open_store(&dir, None);
        let part_dir = PathBuf::from(format!("{}.part", path.display()));
        let _part_guard = PartDirGuard(part_dir.clone());
        let part_on_patch = part_dir.clone();
        let part_on_del = part_dir;
        let fetch = FakeFetch::new("fv-b3-reg-f", move |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => {
                    FakeReply::ok(200, reg_ok_json("b3-reg", "tok-b3-reg", false, "free", ""))
                }
                ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/b3-reg") => {
                    // Блокируем следующую атомарную запись созданием каталога `.part`.
                    std::fs::create_dir(&part_on_patch).unwrap();
                    FakeReply::ok(200, reg_ok_json("b3-reg", "tok-b3-reg", true, "free", ""))
                }
                ("DELETE", u) if u.ends_with("/reg/b3-reg") => {
                    // Снимаем сбой диска до cleanup_failed_new_registration, но DELETE падает с 503.
                    let _ = std::fs::remove_dir(&part_on_del);
                    FakeReply::ok(503, "delete down")
                }
                other => panic!("неожиданный вызов: {other:?}"),
            }
        });
        let err = warp_http::register_account(
            fetch.client(),
            &store,
            RegisterParams {
                tunnels: &[],
                req: &RegisterRequest::default(),
                secret: [44u8; 32],
                now_unix: 2400,
                route: None,
            },
        )
        .await
        .err()
        .unwrap();
        assert_eq!(err.code(), "freevpn.storage_error");
        let after = read_disk_data(&path);
        let kept = after
            .pending_register
            .expect("при Storage-ошибке и неудавшемся DELETE pendingRegister нельзя стирать");
        assert_eq!(kept.id, "b3-reg");
        assert_eq!(kept.token, "tok-b3-reg");
        assert!(
            fetch
                .calls()
                .iter()
                .any(|c| c.method == "DELETE" && c.url == format!("{API_BASE_ALT}/reg/b3-reg")),
            "cleanup обязан попробовать DELETE и на запасном хосте"
        );
    }

    // 2. prepare_create_new_account (`pendingCreate`).
    {
        let dir = TmpDir::new("fv-b3-create-s");
        let init = ModuleData {
            account: Some(sample_acct("prim-b3", "tok-pb3", [45u8; 32])),
            ..ModuleData::default()
        };
        let (path, store) = open_store(&dir, Some(&init));
        let part_dir = PathBuf::from(format!("{}.part", path.display()));
        let _part_guard = PartDirGuard(part_dir.clone());
        let part_on_patch = part_dir.clone();
        let part_on_del = part_dir;
        let fetch = FakeFetch::new("fv-b3-create-f", move |call| {
            match (call.method.as_str(), call.url.as_str()) {
                ("POST", u) if u == format!("{API_BASE_PRIMARY}/reg") => FakeReply::ok(
                    200,
                    reg_ok_json("b3-create", "tok-b3-create", false, "free", ""),
                ),
                ("PATCH", u) if u == format!("{API_BASE_PRIMARY}/reg/b3-create") => {
                    std::fs::create_dir(&part_on_patch).unwrap();
                    FakeReply::ok(
                        200,
                        reg_ok_json("b3-create", "tok-b3-create", true, "free", ""),
                    )
                }
                ("DELETE", u) if u.ends_with("/reg/b3-create") => {
                    let _ = std::fs::remove_dir(&part_on_del);
                    FakeReply::ok(503, "delete down")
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
        let err = warp_http::prepare_create_new_account(
            fetch.client(),
            &store,
            CreateNewParams {
                tunnels: &[],
                used_ipv4: &[],
                req: &req,
                secret: [46u8; 32],
                now_unix: 2410,
                route: None,
            },
        )
        .await
        .err()
        .unwrap();
        assert_eq!(err.code(), "freevpn.storage_error");
        let after = read_disk_data(&path);
        let kept = after
            .pending_create
            .expect("при Storage-ошибке и неудавшемся DELETE pendingCreate нельзя стирать");
        assert_eq!(kept.account.id, "b3-create");
        assert_eq!(kept.account.token, "tok-b3-create");
    }
}

// B2: черновик не записался на диск и `DELETE` не прошёл — токен живой регистрации не забыт:
// он пишется вместо черновика, как только диск снова доступен.
#[tokio::test]
async fn warp_unwritten_draft_with_failed_delete_is_saved() {
    let dir = TmpDir::new("fv-nodraft-s");
    let (path, store) = open_store(&dir, None);
    let part = PathBuf::from(format!("{}.part", path.display()));
    let fetch = FakeFetch::new("fv-nodraft-f", move |call| match call.method.as_str() {
        "POST" => {
            // Каталог на месте временного файла: запись черновика откажет.
            std::fs::create_dir(&part).unwrap();
            FakeReply::ok(200, reg_ok_json("lost", "tok-lost", false, "free", ""))
        }
        "DELETE" => {
            let _ = std::fs::remove_dir(&part);
            FakeReply::ok(503, "delete down")
        }
        other => panic!("неожиданный вызов: {other}"),
    });
    let err = warp_http::register_account(
        fetch.client(),
        &store,
        RegisterParams {
            tunnels: &[],
            req: &RegisterRequest::default(),
            secret: [47u8; 32],
            now_unix: 2420,
            route: None,
        },
    )
    .await
    .err()
    .unwrap();
    assert_eq!(err.code(), "freevpn.storage_error");
    let kept = read_disk_data(&path)
        .pending_register
        .expect("неснятая регистрация обязана остаться на диске");
    assert_eq!((kept.id.as_str(), kept.token.as_str()), ("lost", "tok-lost"));
}

// Регрессия B4: `reconcile_owned` не ставит на снятие аккаунт, занятый другим живым туннелем,
// и не дублирует аккаунт двух исчезнувших туннелей.
#[test]
fn warp_b4_stale_tunnels_keep_live_shared_account_and_dedup() {
    let primary = sample_acct("prim-b4", "tok-pb4", [47u8; 32]);
    let shared_live = sample_acct("shared-live", "tok-sl", [48u8; 32]);
    let dup_dead = sample_acct("dup-dead", "tok-dd", [49u8; 32]);

    let mut data = ModuleData {
        account: Some(primary),
        owned: vec![
            "t-live22".into(),
            "t-dead22".into(),
            "t-dupa22".into(),
            "t-dupb22".into(),
        ],
        tunnel_accounts: vec![
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-live22".into(),
                account: shared_live.clone(),
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-dead22".into(),
                account: shared_live,
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-dupa22".into(),
                account: dup_dead.clone(),
            },
            TunnelAccount {
                tunnel_mode: TargetMode::Kernel,
                tunnel_id: "t-dupb22".into(),
                account: dup_dead,
            },
        ],
        ..ModuleData::default()
    };
    assert!(data.reconcile_owned(&["t-live22".to_owned()].into()));
    let retired_ids: Vec<&str> = data.pending_retire.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(retired_ids, ["dup-dead"]);
    assert_eq!(data.owned, ["t-live22"]);
}

// B15, B18, B42: удаление аккаунта проверяет занятость ключей обоих слотов (включая чужие
// туннели по `publicKey`) и переносит и основной слот, и `scan_account` в `pending_retire`.
#[test]
fn warp_delete_accounts_retires_primary_and_scan_slot() {
    let primary = sample_acct("prim-del", "tok-p", [23u8; 32]);
    let scan_slot = sample_acct("scan-del", "tok-s", [24u8; 32]);
    let mut data = ModuleData {
        account: Some(primary),
        scan_account: Some(scan_slot.clone()),
        ..ModuleData::default()
    };

    // Если ключ scan_account занят чужим туннелем (B18) — отказ 409 key_in_use и данные не тронуты.
    let busy_tunnels = vec![TunnelRef {
        mode: TargetMode::Kernel,
        id: "t-scan1".to_owned(),
        name: "Manual WARP".to_owned(),
        iface: "opkgtun1".to_owned(),
        endpoint: "162.159.192.1:2408".to_owned(),
        colo: String::new(),
        address_v4: "172.16.0.3".to_owned(),
        local_public_key: scan_slot.public_key.clone(),
        peer_public_key: WARP_PEER_PUBLIC_KEY.to_owned(),
        is_warp: true,
        is_proton: false,
        owned: false,
        running: true,
        state: TunnelState::Running,
        reason: None,
        stale: false,
        default_route: false,
        protected: true,
        protect_reason: "foreign".to_owned(),
    }];
    let err = warp::delete_account(&mut data, &busy_tunnels).unwrap_err();
    assert_eq!(err.code(), "freevpn.key_in_use");
    assert!(data.account.is_some());
    assert!(data.scan_account.is_some());
    assert!(data.pending_retire.is_empty());

    // Когда оба ключа свободны — оба аккаунта очищаются и уходят в долговечный `pending_retire`.
    warp::delete_account(&mut data, &[]).unwrap();
    let ids: Vec<&str> = data.pending_retire.iter().map(|a| a.id.as_str()).collect();
    assert_eq!(ids, vec!["prim-del", "scan-del"]);
    assert!(data.account.is_none());
    assert!(data.scan_account.is_none());
}
