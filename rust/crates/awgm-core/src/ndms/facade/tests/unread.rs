//! Отказ внутри ответа 200 на чтение настроек — «не прочитано».

use awgm_devkit::UNREAD;

use super::*;

// Каждое чтение настроек роутера. Мутации: `rc` отказ не смотрит; любое из чтений — мимо `rc` или без `rows` → красный.
#[tokio::test]
async fn refused_settings_are_unread() {
    let c = chan_wg2().await;
    let n = &c.r.ndms;
    let refuse = |branch: &'static str| {
        c.f.clear_rules();
        c.f.get_rule(branch, Reply::Raw(UNREAD));
        // Остальное прочитано: отказ — от этой ветви.
        c.f.get_rule("/rci/show/rc/", Reply::Raw("{}"));
    };
    refuse("/rci/show/rc/interface/");
    let (confs, via) = (n.wireguard_confs().await.is_err(), n.peer_via("Wireguard2", "A").await.is_err());
    assert!(confs && via && n.peer_keys("Wireguard2").await.is_err() && n.acl_lists().await.is_err());
    refuse("/rci/show/rc/ip/http");
    assert!(n.proxy_records().await.is_err() && n.http_config().await.is_err());
    refuse("/rci/show/rc/ip/policy");
    assert!(n.policies().await.is_err());
    refuse("/rci/show/rc/access-list");
    assert!(n.acl_lines().await.is_err() && n.acl_lists().await.is_err());
    refuse("/rci/show/rc/ip/hotspot");
    assert!(n.policy_bindings().await.is_err());
    for branch in ["/rci/show/rc/ip/nat", "/rci/show/rc/ip/static", "/rci/show/rc/ip/hotspot"] {
        refuse(branch);
        assert!(n.egress(&granted(), &hello(), "Wireguard2").await.is_err(), "{branch}");
    }
    refuse("/rci/show/rc/access-list");
    assert!(n.egress(&granted(), &hello(), "Wireguard2").await.is_ok());
}
