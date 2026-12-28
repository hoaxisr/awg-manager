//! Подсказка панели о туннелях роутера (router-tunnels B4).

use super::events::drained;
use super::*;

const FOREIGN: &str = "Wireguard5";

/// Сколько подсказок пришло с прошлого раза.
async fn told(x: &Sx, tap: &mut mpsc::UnboundedReceiver<Arc<BusEvent>>) -> usize {
    x.sync().await;
    drained(tap).iter().filter(|e| matches!(e, BusEvent::Invalidated { resource, .. } if resource.as_str() == "router-tunnels")).count()
}

// Мутации: подсказка на любой хук; на хук своей записи; без сравнения с прошлой пачкой (снос) — красный.
#[tokio::test(start_paused = true)]
async fn hint_only_on_hooks_of_foreign_wireguard() {
    let mut x = sx().await;
    x.add(A, Backend::NativeWg, 2, "running", None, |_| {}).await;
    x.go();
    x.sync().await;
    let mut tap = x.w.bus.tap();
    for h in [layer("Wireguard2", "nwg2", "conf", "disabled"), layer("Wireguard2", "nwg2", "conf", "running"), layer("PPPoE0", "ppp0", "link", "running")] {
        x.hook(h).await;
        assert_eq!(told(&x, &mut tap).await, 0);
    }
    x.iface(FOREIGN, "Офис", "disabled");
    let hook = |kind, l: &str, level: &str| Hook { kind, ..layer(FOREIGN, "nwg5", l, level) };
    for h in [hook(HookKind::IfCreated, "", ""), hook(HookKind::IfLayerChanged, "conf", "running"), hook(HookKind::IfLayerChanged, "link", "pending"), hook(HookKind::IfDestroyed, "", "")] {
        let what = format!("{h:?}");
        x.hook(h).await;
        assert_eq!(told(&x, &mut tap).await, 1, "{what}");
    }
    x.hook(layer("PPPoE0", "ppp0", "link", "running")).await;
    assert_eq!(told(&x, &mut tap).await, 0);
}

// Запись своего импорта до `link` — не чужая. Мутация: `foreign` без `imported` → красный.
#[tokio::test(start_paused = true)]
async fn own_import_gives_no_hint() {
    let mut x = sx().await;
    let imported = Reply::Imported { created: "Wireguard2", intersects: "" };
    x.f.rule("\"import\"", Reply::Delay(Duration::from_secs(1), Box::new(imported)));
    x.go();
    x.sync().await;
    let mut tap = x.w.bus.tap();
    let mut c = sample("new");
    c.backend = Backend::NativeWg;
    x.t().create(c).await.unwrap();
    until(|| x.posts().iter().any(|p| p.to_string().contains("\"import\""))).await;
    x.ndm(Hook { kind: HookKind::IfCreated, ..layer("Wireguard2", "nwg2", "", "") }).await;
    assert!(x.w.ndms.ifaces().current().await.unwrap().contains_key("Wireguard2"));
    assert_eq!(told(&x, &mut tap).await, 0);
}

// Мутация: подсказка и по первому списку, без хука.
#[tokio::test(start_paused = true)]
async fn start_gives_no_hint() {
    let mut x = sx().await;
    x.iface(FOREIGN, "Офис", "running");
    x.w.ndms.ifaces().mark_dirty();
    let mut tap = x.w.bus.tap();
    x.go();
    assert_eq!(told(&x, &mut tap).await, 0);
}

// Список к старту не прочитан: открытая панель показывает отказ и ждёт повода. Мутация: поздний список без подсказки.
#[tokio::test(start_paused = true)]
async fn hint_when_list_is_read_late() {
    let mut x = sx_of(false).await;
    x.go();
    x.sync().await;
    let mut tap = x.w.bus.tap();
    x.f.clear_rules();
    x.hook(layer("Bridge0", "br0", "link", "running")).await;
    assert_eq!(told(&x, &mut tap).await, 1);
}
