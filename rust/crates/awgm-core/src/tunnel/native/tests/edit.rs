//! Правка записи: различия, allow-ips, DNS.

use super::*;

pub(super) fn allow_no_b(a: &str, m: &str) -> Value {
    peer_b(json!({"key": KEY, "allow-ips": [{"address": a, "mask": m, "no": true}]}))
}

fn is_allow_no(c: &Value) -> bool {
    c["interface"][N]["wireguard"]["peer"][0]["allow-ips"].as_array().is_some_and(|a| a.iter().any(|e| e["no"] == true))
}

/// Снятия `allow-ips` в батче правки и что они — после полного пира.
fn allow_removals(x: &Fx) -> Vec<Value> {
    let posts = x.posts();
    let b = posts.last().and_then(Value::as_array).cloned().unwrap_or_else(|| panic!("{posts:?}"));
    let full = b.iter().position(|c| c.to_string().contains("keepalive-interval")).expect("полного пира нет");
    let gone: Vec<(usize, Value)> =
        b.iter().cloned().enumerate().filter(|(_, c)| is_allow_no(c)).collect();
    assert!(gone.iter().all(|(i, _)| *i > full), "{b:?}");
    gone.into_iter().map(|(_, c)| c).collect()
}

// Приёмка задачи 17 (стенд: правки /24 → /25 → [/24, v6] → /24 оставили в NDMS все
// три): поле `allow-ips` инкрементальное — снятое правкой уходит своей командой.
// Мутация: без снятий → красный.
#[tokio::test]
async fn tunnels_edit_removes_allow_ips_not_in_new_set() {
    let x = linked(tun_with(|c| c.peer.allowed_ips = vec!["10.250.250.0/24".into()]), LABEL, "running").await;
    let steps: [(&[&str], Vec<Value>); 3] = [
        (&["10.250.250.0/25"], vec![allow_no_b("10.250.250.0", "255.255.255.0")]),
        (&["10.250.250.0/24", "fd00:250::/64"], vec![allow_no_b("10.250.250.0", "255.255.255.128")]),
        (&["10.250.250.0/24"], vec![allow_no_b("fd00:250::", "64")]),
    ];
    for (set, want) in steps {
        let set: Vec<String> = set.iter().map(|s| (*s).to_owned()).collect();
        let old = x.edit(move |p| p.allowed_ips = set).await;
        assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
        assert_eq!(allow_removals(&x), want);
    }
    // Смена ключа: старый пир снимается целиком — снимать его сети нечего.
    let old = x.edit(|p| {
        p.public_key = NEW_KEY.into();
        p.allowed_ips = vec!["10.1.0.0/16".into()];
    })
    .await;
    assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
    let b = x.posts().last().and_then(Value::as_array).cloned().unwrap();
    assert!(!b.iter().any(is_allow_no), "{b:?}");
}

// Ревью приёмки: полный пир отвергнут — сети пира не сняты (работающий пир не теряет
// прежние). Фейк отвечает на батч поэлементно: снятие после отказа не применяется.
// Мутация: снятия до полного пира → красный.
#[tokio::test]
async fn tunnels_edit_full_peer_rejected_keeps_old_allow_ips() {
    let x = linked(tun_with(|c| c.peer.allowed_ips = vec!["10.250.250.0/24".into()]), LABEL, "running").await;
    x.f.rule("keepalive-interval", Reply::Status("bad allow-ips"));
    let old = x.edit(|p| p.allowed_ips = vec!["10.250.250.0/25".into()]).await;
    assert!(apply_edit(&x.w, &x.id, &old).await.result.is_err());
    let posts = x.posts();
    let b = posts.last().and_then(Value::as_array).cloned().unwrap();
    let full = b.iter().position(|c| c.to_string().contains("keepalive-interval")).unwrap();
    assert!(b[..full].iter().all(|c| !is_allow_no(c)), "{b:?}");
}

#[tokio::test]
async fn tunnels_b13_key_change_with_dns_failure_refused() {
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    let old = x
        .edit(|p| {
            p.public_key = NEW_KEY.into();
            p.endpoint = "vpn.example.com:51820".into();
        })
        .await;
    let r = apply_edit(&x.w, &x.id, &old).await;
    assert!(matches!(r.result, Err(Reason::Dns(_))), "{:?}", r.result);
    assert!(x.posts().is_empty(), "{:?}", x.posts());
}

// Мутация: правка без `confirm` → POST создал бы запись (rci B8), красный.
#[tokio::test]
async fn tunnels_i4_edit_of_absent_record_sends_nothing() {
    let x = fx().await;
    x.seed(tun_with(|_| {}), true).await;
    let old = x.edit(|p| p.public_key = NEW_KEY.into()).await;
    let r = apply_edit(&x.w, &x.id, &old).await;
    assert_eq!(r.result, Err(Reason::RemovedExternally));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
    // Старт — запись пропала: `link` снят.
    let r = x.start(None).await;
    assert_eq!(r.result, Err(Reason::RemovedExternally));
    assert!(x.posts().is_empty() && x.t().link().is_none());
}

#[tokio::test]
async fn tunnels_native_edit_without_diff_sends_nothing() {
    let x = linked(tun_with(|_| {}), LABEL, "running").await;
    let old = x.edit(|_| {}).await;
    let r = apply_edit(&x.w, &x.id, &old).await;
    assert_eq!(r.result.map(drop), Ok(()));
    assert_eq!(r.sent, Sent::default());
    assert!(x.f.requests().is_empty(), "{:?}", x.f.requests());
    // DNS выключенной записи встанет стартом — пустого батча нет.
    let x = linked(tun_with(|_| {}), LABEL, "disabled").await;
    let old = x.t();
    let e = TunnelEdit {
        interface: Some(record::InterfaceEdit {
            private_key: None,
            addresses: old.interface().addresses.clone(),
            mtu: 1420,
            dns: vec![ip("9.9.9.9")],
            awg: Default::default(),
        }),
        ..TunnelEdit::default()
    };
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
    assert!(x.posts().is_empty(), "{:?}", x.posts());
}

#[tokio::test]
async fn tunnels_native_edit_keepalive_off_uses_no_form() {
    let x = linked(tun_with(|c| c.peer.persistent_keepalive = Some("20-30".into())), LABEL, "disabled").await;
    // Диапазон → нижняя граница (паритет 2.x).
    let old0 = x.edit(|p| p.persistent_keepalive = Some("25-30".into())).await;
    assert_eq!(apply_edit(&x.w, &x.id, &old0).await.result.map(drop), Ok(()));
    let p = &x.posts()[0];
    assert!(p.to_string().contains(r#""keepalive-interval":{"interval":25}"#), "{p}");
    x.f.clear();
    let old1 = x.edit(|p| p.persistent_keepalive = None).await;
    assert_eq!(apply_edit(&x.w, &x.id, &old1).await.result.map(drop), Ok(()));
    let p = &x.posts()[0];
    assert!(p.to_string().contains(r#""keepalive-interval":{"no":true}"#), "{p}");
}

#[tokio::test]
async fn tunnels_native_edit_psk_remove_and_dns_diff() {
    let c = tun_with(|c| {
        c.peer.preshared_key = Some(PSK.into());
        c.interface.dns = vec![ip("1.1.1.1"), ip("8.8.8.8")];
    });
    let x = linked(c, LABEL, "running").await;
    x.owned(|d, id| record::set_dns(d, id, vec![ip("1.1.1.1"), ip("8.8.8.8")])).await;
    let old = x.t();
    let e = TunnelEdit {
        interface: Some(record::InterfaceEdit {
            private_key: None,
            addresses: old.interface().addresses.clone(),
            mtu: 1420,
            dns: vec![ip("8.8.8.8"), ip("9.9.9.9")],
            awg: Default::default(),
        }),
        ..TunnelEdit::default()
    };
    x.owned(move |d, id| record::edit(d, id, e, None)).await;
    let old2 = x.edit(|p| p.preshared_key = Some(String::new())).await;
    assert!(old2.peer().preshared_key.is_some());
    assert_eq!(apply_edit(&x.w, &x.id, &old).await.result.map(drop), Ok(()));
    let b = x.posts()[0].as_array().unwrap().clone();
    assert!(b.contains(&ns_b("1.1.1.1", true)) && b.contains(&ns_b("9.9.9.9", false)), "{b:?}");
    assert!(!b.contains(&ns_b("8.8.8.8", false)), "{b:?}");
    let p = Value::Array(b).to_string();
    assert!(p.contains(r#""preshared-key":{"no":true}"#), "{p}");
    assert_eq!(x.t().dns_set(), [ip("8.8.8.8"), ip("9.9.9.9")]);
}
