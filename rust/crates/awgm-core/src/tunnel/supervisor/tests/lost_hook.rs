//! Подъём родителя, которого ребёнок не увидел по хуку: потерян хук, не готово устройство, не принял маршрут.

use super::*;
use super::parent::{PARENT, family, waiting};

// `up` родителя принят, а хука `conf running` не было: в конце своего окна задача родителя сверяется со свежим
// списком и говорит детям. Мутация: в конце окна детям ничего → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_child_rises_without_parent_hook() {
    let be = Backend::Kernel;
    let mut x = waiting(be).await;
    x.reset();
    x.iface(&names(be, PARENT).0, &format!("tun [awgm:{B}]"), "running");
    tokio::time::sleep(OWN_WINDOW * 2).await;
    x.sync().await;
    x.sync().await;
    assert_eq!((x.reason(), x.routed(be)), (None, 1));
}

// Хук пришёл, но в устройство родителя ещё не пройти: у kernel его пока нет или маршрут в него ядро не берёт.
// Ребёнка поднимает конец окна родителя. Мутация: подтверждённому хуком окну детям не говорить → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_child_rises_when_parent_device_is_ready() {
    const REPLACE: &str = "route replace 192.0.2.9/32 dev";
    for late in ["устройство", "маршрут"] {
        let be = Backend::Kernel;
        let mut x = waiting(be).await;
        x.reset();
        let (ndms, kernel) = names(be, PARENT);
        if late == "маршрут" {
            x.rec.rule(REPLACE, Run::FailWith("RTNETLINK answers: Network is down"));
            x.conf(be, PARENT, true).await;
            assert!(matches!(x.reason(), Some(Reason::Kernel(_))), "{late}: {:?}", x.reason());
            x.rec.unrule(REPLACE);
        } else {
            std::fs::remove_dir_all(x.w.sysfs.join(&kernel)).unwrap();
            x.iface(&ndms, &format!("tun [awgm:{B}]"), "running");
            x.hook(layer(&ndms, &kernel, "conf", "running")).await;
            x.sync().await;
            assert_eq!((x.reason(), x.routed(be)), (Some(Reason::ParentDown), 0), "{late}");
            x.dev(&kernel, "amneziawg");
        }
        x.reset();
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.sync().await;
        x.sync().await;
        assert_eq!((x.reason(), x.routed(be)), (None, 1), "{late}");
    }
}

// Запись родителя снесли, а хук потерян: первый же список, кем бы ни запрошен, показывает, что её нет, — разбор тот же,
// что по хуку. Мутации: список не смотреть / сказать одному родителю → ребёнок работает мимо него, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_r131_lost_destroy_hook_is_found_by_list() {
    let be = Backend::NativeWg;
    let mut x = family(be).await;
    x.both_up(be).await;
    x.f.drop_iface(&names(be, PARENT).0);
    let lists = || x.f.requests().iter().filter(|r| r.path == "/rci/show/interface/").count();
    x.w.ndms.ifaces().confirm_all().await.unwrap();
    until(|| x.rec_of(B).unwrap().link().is_none()).await;
    x.sync().await;
    x.sync().await;
    assert_eq!((x.ups(), x.reason(), x.rec_of(A).unwrap().enabled()), (vec![false], Some(Reason::ParentGone), true));
    // Дальше записи нет ни у кого, и новые списки ничего не добавляют.
    let was = lists();
    x.w.ndms.ifaces().confirm_all().await.unwrap();
    x.sync().await;
    x.sync().await;
    assert_eq!((lists(), x.ups()), (was + 1, vec![false]));
}

// Приоритеты WAN хуки не несут: о смене основного скажет ближайший список, кем бы ни запрошен, — пир «Авто» уходит на
// него. Тот же список второй раз — роутеру ничего. Мутация: модель WAN по списку не обновлять → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b54_new_main_wan_is_found_by_list() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.settled_peer("192.0.2.1:51820");
    x.f.rule("\"name\":\"ISP2\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"eth4"}}}"#));
    x.f.set_iface("ISP2", json!({"state": "up", "security-level": "public", "global": true, "priority": 90000, "summary": {"layer": {"ipv4": "running"}}}));
    x.f.set_iface("PPPoE0", json!({"priority": 10}));
    std::fs::create_dir_all(x.w.sysfs.join("eth4")).unwrap();
    x.go();
    x.sync().await;
    for (priority, at) in [(90000, "ISP2"), (1, "PPPoE0")] {
        x.f.set_iface("ISP2", json!({"priority": priority}));
        for posts in [1, 0] {
            x.reset();
            x.w.ndms.ifaces().confirm_all().await.unwrap();
            // Вперёд проходит сам супервизор: список он видит не по хуку.
            tokio::time::sleep(Duration::from_secs(1)).await;
            x.sync().await;
            let posts = if at == "ISP2" { 0 } else { posts };
            assert_eq!((x.posts().len(), x.w.ndms.peer_via("Wireguard2", KEY).await.unwrap().as_deref()), (posts, Some(at)), "{priority}");
        }
    }
}
