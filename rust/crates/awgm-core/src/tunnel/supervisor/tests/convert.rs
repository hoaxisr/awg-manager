//! Перевод на средства Keenetic (B52) через ручки: что показывает подтверждение и что делается с детьми.

use super::*;
use super::parent::{PARENT, family};
use crate::tunnel::record::PolicyHold;

const OLD: &str = "OpkgTun3";

/// Выключенный kernel `A`, стоящий в двух политиках и временно убранный из третьей.
async fn placed(edit: impl FnOnce(&mut TunnelCreate)) -> Sx {
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "disabled", None, edit).await;
    x.owned(A, |d, id| record::set_enabled(d, id, false)).await;
    let on = |id: &str| json!({"enabled": true, "interface": id});
    x.f.policies(|p| {
        p.insert("Policy0".into(), json!({"description": "Гости", "permit": [on("PPPoE0"), on(OLD)]}));
        p.insert("Policy1".into(), json!({"permit": [on(OLD)]}));
        p.insert("Policy2".into(), json!({"description": "Держит", "permit": [on("PPPoE0")]}));
        p.insert("Policy3".into(), json!({"description": "Мимо", "permit": [on("PPPoE0")]}));
    });
    x.f.bound(|[v4, _, domains, servers]| {
        v4.extend([json!({"network": "192.168.77.0", "mask": "255.255.255.0", "interface": OLD}), json!({"default": true, "interface": OLD})]);
        domains.push(json!({"group": "video", "interface": OLD, "auto": true}));
        servers.extend(["10.9.9.9", "1.1.1.1"].map(|a| json!({"address": a, "domain": "", "interface": OLD})));
        servers.push(json!({"address": "1.1.1.1", "domain": "corp.example", "interface": OLD}));
    });
    x.owned(A, |d, id| record::set_dns(d, id, vec!["1.1.1.1".parse().unwrap()])).await;
    x.go();
    x.sync().await;
    // После старта: выключенному он место вернул бы сразу.
    let hold = PolicyHold { policy: "Policy2".into(), name: "Держит".into(), order: 0 };
    x.owned(A, move |d, id| record::set_holds(d, id, vec![hold])).await;
    x
}

impl Sx {
    async fn plan(&self) -> Value {
        serde_json::to_value(self.t().convert_plan(&id(A)).await.unwrap()).unwrap()
    }
}

// Ответ целиком: по нему пишется подтверждение в панели. Мутации: удержание не учтено; свой DNS или маршрут по
// умолчанию показан чужим; чужой DNS своего домена скрыт; чужой маршрут по умолчанию скрыт; `hiddenFromExits` наоборот; ребёнок не назван → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_plan_lists_consequences() {
    for (exit, keepalive) in [(false, "25-35"), (true, "25")] {
        let mut x = placed(|c| (c.default_route, c.peer.persistent_keepalive) = (exit, Some(keepalive.into()))).await;
        if !exit {
            x.add(B, Backend::Kernel, 4, "disabled", None, |c| (c.name, c.wan) = ("ребёнок".into(), WanRef::Tunnel(id(A)))).await;
        }
        x.reset();
        let mut want = json!({
            "possible": true,
            "interface": {"ndms": OLD, "kernel": "opkgtun3"},
            "policies": ["Гости", "Policy1", "Держит"],
            "hiddenFromExits": !exit,
            "children": [],
            "moved": [
                {"kind": "route", "value": "192.168.77.0/24"},
                {"kind": "dnsRoute", "value": "video"},
                {"kind": "nameServer", "value": "10.9.9.9"},
                {"kind": "nameServer", "value": "1.1.1.1"},
            ],
        });
        if !exit {
            want["children"] = json!([{"id": B, "name": "ребёнок"}]);
            want["keepalive"] = json!({"was": "25-35", "becomes": "25"});
            want["moved"].as_array_mut().unwrap().insert(1, json!({"kind": "route", "value": "default"}));
        }
        assert_eq!(x.plan().await, want);
        assert_eq!(x.posts(), Vec::<Value>::new());
    }
}

// Нельзя — причина без вопросов роутеру; роутер молчит — ошибка, а не пустые списки. Мутации: отказ ручкой; молчание
// — пусто → красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_plan_refusal_and_silent_router() {
    let mut x = family(Backend::Kernel).await;
    x.reset();
    let refusal = "туннель идёт через «tun», а тот работает через модуль ядра: сначала переведите его";
    assert_eq!(x.plan().await, json!({"possible": false, "refusal": refusal, "policies": [], "hiddenFromExits": false, "children": [], "moved": []}));
    assert!(x.f.requests().is_empty(), "{:?}", x.f.requests());
    let mut x = sx().await;
    x.add(A, Backend::Kernel, 3, "disabled", None, |_| {}).await;
    x.f.get_rule("/rci/show/rc/ip/name-server", Reply::Transport);
    x.go();
    x.sync().await;
    assert!(matches!(x.t().convert_plan(&id(A)).await, Err(TunnelError::Failed(Reason::Ndms(_)))));
}

// Родителя перевели: ребёнок на модуле ядра ведёт путь в новое устройство, сам не гаснет. Мутация: `Notice::Fell` не
// послан либо дети его не получают → путь не поставлен заново, красный.
#[tokio::test(start_paused = true)]
async fn tunnels_b52_child_follows_converted_parent() {
    let be = Backend::Kernel;
    let mut x = family(be).await;
    x.both_up(be).await;
    x.f.rule("\"import\"", Reply::Imported { created: "Wireguard7", intersects: "" });
    x.f.rule("\"name\":\"Wireguard7\"", Reply::Raw(r#"{"show":{"interface":{"system-name":"nwg7"}}}"#));
    std::fs::create_dir_all(x.w.sysfs.join("nwg7")).unwrap();
    x.t().convert(&id(B)).await.unwrap();
    x.sync().await;
    x.sync().await;
    assert_eq!(x.rec_of(B).unwrap().link().unwrap().ndms(), "Wireguard7");
    x.hook(layer("Wireguard7", "nwg7", "conf", "running")).await;
    x.sync().await;
    x.sync().await;
    let routed = x.lines().iter().filter(|l| l.contains("route replace 192.0.2.9/32 dev nwg7")).count();
    assert_eq!((routed, x.reason(), x.rec_of(A).unwrap().enabled()), (1, None, true), "{:?}", x.lines());
    assert!(!x.ups().is_empty() && !x.posts().iter().any(|p| p["interface"]["OpkgTun3"]["up"] == false), "{:?}", x.posts());
    assert!(x.f.iface(&names(be, PARENT).0).is_none());
}
