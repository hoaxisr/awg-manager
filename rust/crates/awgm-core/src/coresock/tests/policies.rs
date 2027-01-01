//! `/policies`: чтение.

use super::*;
use crate::tunnel::world::test_held;
use awgm_proto::policies::Owner;

pub(super) const LTE: &str = "UsbLte0";
pub(super) const WAN: &str = "PPPoE0";
pub(super) const WG: &str = "Wireguard2";
pub(super) const MAC: &str = "02:00:00:00:00:0a";
pub(super) const T: &str = "t-aaaaaa";

/// Роутер с подключениями `UsbLte0`, `PPPoE0` и `Wireguard2` и политикой `Policy0` «Дети»; модуль `po` с правом `policies`.
pub(super) async fn cx_policies(permits: &[&str]) -> Cx {
    let f = FakeNdms::start(KN1810).await;
    for id in [LTE, WAN, WG] {
        f.set_iface(id, json!({"global": true}));
    }
    set_policy(&f, "Policy0", "Дети", permits);
    let mut all = mods();
    all.push((installed("po", &["policies"], &[], &[]), me()));
    all.push((installed("shoes", &[], &[], &[]), me()));
    cx_on(f, None, all).await
}

pub(super) fn set_policy(f: &FakeNdms, name: &str, description: &str, permits: &[&str]) {
    let list: Vec<Value> = permits.iter().map(|i| json!({"enabled": true, "interface": i})).collect();
    f.policies(|m| m.insert(name.into(), json!({"description": description, "permit": list})));
}

impl Cx {
    pub(super) async fn policy(&self, name: &str) -> awgm_proto::policies::Policy {
        let all = self.core("po").policies().await.unwrap();
        all.policies.into_iter().find(|p| p.name == name).unwrap()
    }
}

/// Выходы строкой: удержанный — в скобках.
pub(super) fn exits(p: &awgm_proto::policies::Policy) -> String {
    p.exits.iter().map(|e| if e.held { format!("({})", e.interface) } else { e.interface.clone() }).collect::<Vec<_>>().join(" ")
}

// Фикстуры — с роутера. Мутации: нестандартная — `standard`; сегмент или устройство не той политики; без права — ответ;
// отказ чтения привязок — политика «без устройств» → красный.
#[tokio::test]
async fn policies_read_from_router_settings() {
    let c = cx_policies(&[]).await;
    c.f.policies(|m| *m = serde_json::from_str(include_str!("../../ndms/testdata/rc_ip_policy.json")).unwrap());
    c.f.get_rule("/rci/show/rc/ip/hotspot", Reply::Raw(include_str!("../../ndms/testdata/rc_ip_hotspot.json")));
    let (s, v) = c.call("GET", "/policies", "po", Value::Null).await;
    assert_eq!(s, 200, "{v}");
    let mut p = v["policies"].as_array().unwrap().clone();
    let revs: std::collections::BTreeSet<String> = p.iter_mut().map(|p| p.as_object_mut().unwrap().remove("rev").unwrap().as_str().unwrap().to_owned()).collect();
    assert_eq!(revs.len(), 3, "политики с разным составом различимы");
    let exit = |i: &str| json!({"interface": i, "held": false});
    assert_eq!(p[0], json!({"name": "HydraRoute", "title": "awgm-probe", "standard": false, "standalone": false, "exits": [exit(WAN), exit("Wireguard0"), exit("Wireguard9")], "devices": [], "segments": []}));
    assert_eq!(p[1]["devices"], json!([MAC, "02:00:00:00:00:0b"]));
    assert_eq!((&p[1]["segments"], &p[1]["standard"]), (&json!(["Wireguard5"]), &json!(true)));
    assert_eq!(p[3]["exits"], json!([exit(WAN), exit("Wireguard9")]));
    let (s, v) = c.call("GET", "/policies", "hello", Value::Null).await;
    assert_eq!((s, err(&v)), (403, "capability_missing"));
    c.f.clear_rules();
    c.f.get_rule("/rci/show/rc/ip/hotspot", Reply::Body("not json"));
    let (s, v) = c.call("GET", "/policies", "po", Value::Null).await;
    assert_eq!((s, err(&v)), (500, "internal"));
}

// Мутации: владелец по описанию, а не по записи туннеля; метка в названии; `firc:` — роутер; не-`global` в списке;
// `up` всегда → красный.
#[tokio::test]
async fn connections_name_their_owner() {
    let c = cx_policies(&[]).await;
    test_held(&c.w, T, WG, &[]).await;
    let up = json!({"state": "up", "summary": {"layer": {"ipv4": "running"}}});
    for (id, d) in [(WG, "старое имя [awgm:t-aaaaaa]"), ("OpkgTun0", "Выход Shoes [awgm:shoes/exit]"), ("OpkgTun1", "firc:de Франкфурт"), ("OpkgTun3", ""), ("OpkgTun4", "не выход")] {
        c.f.set_iface(id, json!({"description": d, "global": id != "OpkgTun4"}));
    }
    c.f.set_iface("OpkgTun0", up);
    let all = c.core("po").policies().await.unwrap().connections;
    let of = |id: &str| all.iter().find(|x| x.interface == id).map(|x| (x.title.as_str(), &x.owner, x.up));
    let module = |name: &str| Owner::Module { name: name.parse().unwrap(), title: crate::http::title_of(&c.app.modules, &name.parse().unwrap()) };
    assert_eq!(of(WG), Some(("Германия", &Owner::Tunnel { id: T.parse().unwrap() }, false)));
    assert_eq!(of("OpkgTun0"), Some(("Выход Shoes", &module("shoes"), true)));
    assert_eq!(of("OpkgTun1"), Some(("Франкфурт", &module("firc"), false)));
    assert_eq!(of("OpkgTun3"), Some(("OpkgTun3", &Owner::Router, false)));
    assert_eq!(of(WAN).unwrap().1, &Owner::Router);
    assert_eq!(of("OpkgTun4"), None);
    let wire = serde_json::to_value(&all).unwrap();
    assert!(wire.as_array().unwrap().iter().any(|x| x["owner"] == json!({"kind": "tunnel", "id": T})), "{wire}");
}

// Падение туннеля и его возврат — не правка; всё, что делает человек, — правка. Мутации: `held` в `rev`; удержанный не
// на своём месте; поля `rev` по одному → красный.
#[tokio::test]
async fn rev_follows_people_not_tunnels() {
    let c = cx_policies(&[LTE, WG, WAN]).await;
    test_held(&c.w, T, WG, &[("Policy0", 1)]).await;
    let whole = c.policy("Policy0").await;
    assert_eq!(exits(&whole), "UsbLte0 Wireguard2 PPPoE0");
    set_policy(&c.f, "Policy0", "Дети", &[LTE, WAN]);
    let fallen = c.policy("Policy0").await;
    assert_eq!((exits(&fallen).as_str(), &fallen.rev), ("UsbLte0 (Wireguard2) PPPoE0", &whole.rev));
    let mut seen = vec![whole.rev];
    let mut edited = async |why: &str| {
        let rev = c.policy("Policy0").await.rev;
        assert!(!seen.contains(&rev), "{why}");
        seen.push(rev);
    };
    set_policy(&c.f, "Policy0", "Дети", &[WAN, LTE]);
    edited("порядок").await;
    set_policy(&c.f, "Policy0", "Гости", &[LTE, WAN]);
    edited("описание").await;
    c.f.policies(|m| m["Policy0"]["standalone"] = json!(true));
    edited("standalone").await;
    c.f.set_device(MAC, "Ноутбук", Some("Policy0"));
    edited("устройство").await;
    c.f.hotspot(|h| h.segments.push(("Bridge1".into(), "Policy0".into())));
    edited("сегмент").await;
}

// Удержанные соседи стоят по возрастанию мест, чужие удержания — нет, место дальше конца — конец. Мутации: без
// сортировки; удержание другой политики; без `min` (паника) → красный.
#[tokio::test]
async fn held_neighbours_stand_in_order() {
    let c = cx_policies(&[WAN]).await;
    test_held(&c.w, T, WG, &[("Policy0", 1), ("Policy1", 0)]).await;
    test_held(&c.w, "t-bbbbbb", LTE, &[("Policy0", 0)]).await;
    test_held(&c.w, "t-cccccc", "Wireguard9", &[("Policy0", 9)]).await;
    assert_eq!(exits(&c.policy("Policy0").await), "(UsbLte0) (Wireguard2) PPPoE0 (Wireguard9)");
}

// Мутация: читать без замка → список прочитан посреди удержания, красный.
#[tokio::test]
async fn read_waits_for_hold() {
    let c = cx_policies(&[WAN]).await;
    let turn = c.w.policy_lock.lock().await;
    let core = c.core("po");
    let mut read = std::pin::pin!(core.policies());
    assert!(tokio::time::timeout(Duration::from_millis(50), &mut read).await.is_err());
    assert_eq!(c.f.gets("/rci/show/rc/ip/"), 0);
    drop(turn);
    within(read).await.unwrap();
}
