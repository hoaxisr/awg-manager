//! Ключ WARP+ у подключения со своим аккаунтом (B91).

use super::*;

const OWN: &str = "t-ded222";

/// Рабочий слот, туннель на нём же и туннель [`OWN`] на своей регистрации `ded`.
fn two_accounts() -> ModuleData {
    dead_and_dedicated(
        sample_acct("prim", "tok-prim", [31u8; 32]),
        sample_acct("ded", "tok-ded", [32u8; 32]),
    )
}

fn slot() -> LicenseSlot {
    LicenseSlot::Tunnel(OWN.to_owned())
}

fn paid() -> FakeReply {
    FakeReply::ok(200, json!({"account_type":"unlimited","warp_plus":true}).to_string())
}

#[tokio::test]
async fn tunnel_license_goes_to_its_registration() {
    let dir = TmpDir::new("fv-lic-tun-s");
    let initial = two_accounts();
    let (_p, store) = open_store(&dir, Some(&initial));
    let fetch = FakeFetch::new("fv-lic-tun-f", |call| {
        assert_eq!(call.url, format!("{API_BASE_PRIMARY}/reg/ded/account"));
        assert_eq!(call.headers["authorization"], "Bearer tok-ded");
        match call.method.as_str() {
            "PUT" => FakeReply::ok(200, "{}"),
            "GET" => paid(),
            _ => panic!("неожиданный вызов: {call:?}"),
        }
    });

    let card = warp_http::set_license(fetch.client(), &store, &slot(), "KEY-TUN", None).await.unwrap();

    assert!(card.warp_plus && !card.license_unverified);
    let after = read_store(&store);
    let own = &after.tunnel_accounts[1];
    assert_eq!((own.tunnel_id.as_str(), own.account.license.as_str(), own.account.warp_plus), (OWN, "KEY-TUN", true));
    assert_eq!(after.account, initial.account);
    assert_eq!(after.tunnel_accounts[0], initial.tunnel_accounts[0]);
}

// Ключ на диске уже после `PUT`, и без подтверждения остаётся непроверенным.
#[tokio::test]
async fn tunnel_license_is_two_phase() {
    let dir = TmpDir::new("fv-lic-tun2-s");
    let (path, store) = open_store(&dir, Some(&two_accounts()));
    let fetch = FakeFetch::new("fv-lic-tun2-f", move |call| match call.method.as_str() {
        "PUT" => FakeReply::ok(200, "{}"),
        _ => {
            let own = read_disk_data(&path).tunnel_accounts[1].account.clone();
            assert_eq!((own.license.as_str(), own.license_unverified), ("KEY-UNV", true));
            FakeReply::ok(503, "down")
        }
    });

    let card = warp_http::set_license(fetch.client(), &store, &slot(), "KEY-UNV", None).await.unwrap();

    assert!(card.license_unverified && !card.warp_plus);
    let own = read_store(&store).tunnel_accounts[1].account.clone();
    assert_eq!((own.license.as_str(), own.license_unverified), ("KEY-UNV", true));
}

// Туннель удалён либо получил другую регистрацию, пока шёл `PUT`: писать некуда.
#[tokio::test]
async fn license_of_deleted_tunnel_writes_nothing() {
    for replaced in [false, true] {
        let dir = TmpDir::new(&format!("fv-lic-gone-{replaced}-s"));
        let initial = two_accounts();
        let (_p, store) = open_store(&dir, Some(&initial));
        let mut expected = initial.clone();
        if replaced {
            expected.tunnel_accounts[1].account = sample_acct("other", "tok-other", [33u8; 32]);
        } else {
            expected.tunnel_accounts.pop();
        }
        let (put_tx, mut put_rx) = tokio::sync::mpsc::unbounded_channel();
        let (go_tx, go_rx) = std::sync::mpsc::channel::<()>();
        let fetch = FakeFetch::new(&format!("fv-lic-gone-{replaced}-f"), move |call| {
            if call.method == "PUT" {
                put_tx.send(()).unwrap();
                go_rx.recv().unwrap();
                FakeReply::ok(200, "{}")
            } else {
                paid()
            }
        });

        let (own_slot, next) = (slot(), expected.clone());
        let (res, ()) = tokio::join!(
            warp_http::set_license(fetch.client(), &store, &own_slot, "KEY-LATE", None),
            async {
                put_rx.recv().await.unwrap();
                update_store(&store, move |d| {
                    d.tunnel_accounts = next.tunnel_accounts;
                    Ok(())
                })
                .await
                .unwrap();
                go_tx.send(()).unwrap();
            }
        );

        res.unwrap();
        let after = read_store(&store);
        assert_eq!(after.tunnel_accounts, expected.tunnel_accounts, "replaced={replaced}");
        assert_eq!(after.account, expected.account);
    }
}

#[tokio::test]
async fn tunnel_without_record_needs_token() {
    let dir = TmpDir::new("fv-lic-none-s");
    let (_p, store) = open_store(&dir, Some(&two_accounts()));
    let fetch = FakeFetch::new("fv-lic-none-f", |c| panic!("сеть не нужна: {c:?}"));
    let unknown = LicenseSlot::Tunnel("t-file01".to_owned());

    let err = warp_http::set_license(fetch.client(), &store, &unknown, "KEY", None).await.unwrap_err();

    assert_eq!(err.code(), "freevpn.token_required");
}

// Отказ Cloudflare — прежние коды, запись туннеля цела, ключа в тексте нет, даже если его
// повторил сам Cloudflare.
#[tokio::test]
async fn tunnel_license_refusals_keep_the_record() {
    for (status, cf_code, code) in [
        (403, 1014, "freevpn.license_device_limit"),
        (400, 1046, "freevpn.invalid_license"),
    ] {
        let dir = TmpDir::new(&format!("fv-lic-{cf_code}-s"));
        let initial = two_accounts();
        let (_p, store) = open_store(&dir, Some(&initial));
        let fetch = FakeFetch::new(&format!("fv-lic-{cf_code}-f"), move |_| {
            let body = json!({"errors":[{"code":cf_code,"message":"KEY-SECRET refused"}]});
            FakeReply::ok(status, body.to_string())
        });

        let err = warp_http::set_license(fetch.client(), &store, &slot(), "KEY-SECRET", None)
            .await
            .unwrap_err();

        assert_eq!(err.code(), code);
        assert!(!format!("{err} {err:?}").contains("KEY-SECRET"), "{err:?}");
        assert_eq!(read_store(&store).tunnel_accounts, initial.tunnel_accounts);
    }
}
