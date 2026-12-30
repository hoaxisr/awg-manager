//! Подъём родителя, которого ребёнок не увидел по хуку: потерян хук, не готово устройство, не принял маршрут.

use super::*;
use super::parent::{PARENT, waiting};

// `up` родителя принят, а хука `conf running` не было: в конце своего окна задача родителя сверяется со свежим
// списком и говорит детям. Мутация: в конце окна детям ничего → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b18_child_rises_without_parent_hook() {
    for be in [Backend::Kernel, Backend::NativeWg] {
        let mut x = waiting(be).await;
        x.reset();
        x.iface(&names(be, PARENT).0, &format!("tun [awgm:{B}]"), "running");
        tokio::time::sleep(OWN_WINDOW * 2).await;
        x.sync().await;
        x.sync().await;
        assert_eq!((x.reason(), x.routed(be)), (None, 1), "{be:?}");
    }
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
