//! Родитель туннеля и проверки под мутатором.

use super::*;

#[test]
fn tunnels_q12_wan_cycle_and_unknown_parent_rejected() {
    let mut d = with(&["t-aaaaaa"]);
    create(&mut d, id("t-bbbbbb"), child("b", "t-aaaaaa"), None, 2).unwrap();
    create(&mut d, id("t-cccccc"), child("c", "t-bbbbbb"), None, 3).unwrap();
    let before = d.clone();
    let a = id("t-aaaaaa");
    assert_eq!(edit(&mut d, &a, via("t-cccccc"), None), Err(RecordError::Cycle(a.clone())));
    assert_eq!(edit(&mut d, &a, via("t-aaaaaa"), None), Err(RecordError::Cycle(a.clone())));
    assert_eq!(edit(&mut d, &a, via("t-zzzzzz"), None), Err(RecordError::UnknownParent(id("t-zzzzzz"))));
    assert_eq!(
        create(&mut d, id("t-dddddd"), child("d", "t-zzzzzz"), None, 4),
        Err(RecordError::UnknownParent(id("t-zzzzzz")))
    );
    assert_eq!(
        create(&mut d, id("t-dddddd"), child("d", "t-dddddd"), None, 4),
        Err(RecordError::Cycle(id("t-dddddd")))
    );
    assert_eq!(d, before);
    // Перевесить внука на корень — не цикл.
    edit(&mut d, &id("t-cccccc"), via("t-aaaaaa"), None).unwrap();
}

// Р26: родитель nativewg — только nativewg; у kernel — любой. Цикл и дети — как у kernel. Мутации: без
// проверки вида родителя / проверка и у kernel / прежний запрет → красный.
#[test]
fn tunnels_r26_nativewg_parent_is_nativewg() {
    let native = |c: TunnelCreate| TunnelCreate { backend: Backend::NativeWg, ..c };
    let (kernel, par, kid) = (id("t-aaaaaa"), id("t-bbbbbb"), id("t-cccccc"));
    let mut d = with(&["t-aaaaaa"]);
    create(&mut d, par.clone(), native(new("p")), None, 2).unwrap();
    create(&mut d, kid.clone(), native(child("n", "t-bbbbbb")), None, 2).unwrap();
    let before = d.clone();
    let refused = |r| matches!(r, Err(RecordError::Invalid(m)) if m.contains("только через туннель nativewg"));
    assert!(refused(create(&mut d, id("t-dddddd"), native(child("n", "t-aaaaaa")), None, 2)));
    assert!(refused(edit(&mut d, &kid, via("t-aaaaaa"), None)));
    assert_eq!(edit(&mut d, &par, via("t-cccccc"), None), Err(RecordError::Cycle(par.clone())));
    assert_eq!(remove(&mut d, &par), Err(RecordError::HasChildren { name: "p".into(), children: vec!["n".into()] }));
    assert_eq!(d, before);
    edit(&mut d, &kernel, via("t-cccccc"), None).unwrap();
    edit(&mut d, &kid, TunnelEdit { wan: Some(WanRef::Auto), ..TunnelEdit::default() }, None).unwrap();
    edit(&mut d, &kid, via("t-bbbbbb"), None).unwrap();
}

// Адрес сервера IPv6 у nativewg через туннель не сохраняется — ни созданием, ни правкой сервера, ни правкой пути;
// причина говорит, что делать. IPv4 и имя — можно; через WAN и у kernel — можно и IPv6. Мутация: любое из условий снять /
// проверять только создание → красный.
#[test]
fn tunnels_b18_v6_server_of_native_child_refused() {
    const V6: &str = "[2001:db8::1]:51820";
    let native = |c: TunnelCreate| TunnelCreate { backend: Backend::NativeWg, ..c };
    let at = |ep: &str, mut c: TunnelCreate| {
        c.peer.endpoint = ep.into();
        c
    };
    let (kid, free) = (id("t-cccccc"), id("t-dddddd"));
    let mut d = with(&["t-aaaaaa"]);
    create(&mut d, id("t-bbbbbb"), native(new("p")), None, 2).unwrap();
    let refused = |r| matches!(r, Err(RecordError::Invalid(m)) if m.contains("IPv4") && m.contains("через туннель"));
    assert!(refused(create(&mut d, kid.clone(), native(at(V6, child("n", "t-bbbbbb"))), None, 2)));
    for ep in ["192.0.2.1:51820", "vpn.example:51820"] {
        create(&mut d, kid.clone(), native(at(ep, child("n", "t-bbbbbb"))), None, 2).unwrap();
        let p = d.tunnels.get(&kid).unwrap().peer().clone();
        let peer = PeerEdit {
            endpoint: V6.into(),
            public_key: p.public_key,
            preshared_key: None,
            allowed_ips: p.allowed_ips,
            persistent_keepalive: p.persistent_keepalive,
        };
        assert!(refused(edit(&mut d, &kid, TunnelEdit { peer: Some(peer), ..TunnelEdit::default() }, None)));
        remove(&mut d, &kid).unwrap();
    }
    create(&mut d, free.clone(), native(at(V6, new("n"))), None, 2).unwrap();
    assert!(refused(edit(&mut d, &free, via("t-bbbbbb"), None)));
    create(&mut d, kid, at(V6, child("k", "t-aaaaaa")), None, 2).unwrap();
}

const OLD: &str = "t-aaaaaa";
const NEXT: &str = "t-bbbbbb";
const KID: &str = "t-cccccc";

/// Включённый `KID` идёт через `OLD`, а правка, уводящая его к `NEXT`, ждёт.
fn waiting(be: Backend) -> CoreData {
    let mut d = with(&[]);
    let c = |name: &str| TunnelCreate { backend: be, ..new(name) };
    create(&mut d, id(OLD), c("old"), None, 1).unwrap();
    create(&mut d, id(NEXT), c("next"), None, 1).unwrap();
    create(&mut d, id(KID), TunnelCreate { enabled: true, backend: be, ..child("kid", OLD) }, None, 1).unwrap();
    for (n, i) in [(3, OLD), (4, NEXT), (5, KID)] {
        let (ndms, kernel) = match be {
            Backend::Kernel => (format!("OpkgTun{n}"), format!("opkgtun{n}")),
            Backend::NativeWg => (format!("Wireguard{n}"), format!("nwg{n}")),
        };
        set_link(&mut d, &id(i), Some(Link::from_system(be, ndms, kernel))).unwrap();
    }
    if be == Backend::Kernel {
        through(&mut d, "opkgtun3", OLD);
    }
    edit(&mut d, &id(KID), via(NEXT), None).unwrap();
    d
}

fn through(d: &mut CoreData, dev: &str, parent: &str) {
    set_endpoint_route(d, &id(KID), Some(EndpointRoute { dev: dev.into(), wan: None, parent: Some(id(parent)), ..route() })).unwrap();
}

/// Правка `KID` применена.
fn settle(d: &mut CoreData) {
    if d.tunnels.get(&id(KID)).unwrap().backend() == Backend::Kernel {
        through(d, "opkgtun4", NEXT);
    }
    let now = d.tunnels.get(&id(KID)).unwrap().config();
    set_working(d, &id(KID), Some(now)).unwrap();
}

fn via(p: &str) -> TunnelEdit {
    TunnelEdit { wan: Some(WanRef::Tunnel(id(p))), ..TunnelEdit::default() }
}

// Правка уводит ребёнка к новому родителю и ждёт его, а роутер ведёт туннель через прежнего: его не удалить,
// пока правка не применена или ребёнка не выключили. Мутация: смотреть только запись / у nativewg не смотреть
// `working` / у kernel — маршрут / держать и выключенным → красный.
#[test]
fn tunnels_b25_old_parent_kept_while_edit_waits() {
    for be in [Backend::Kernel, Backend::NativeWg] {
        let mut d = waiting(be);
        for (p, name) in [(OLD, "old"), (NEXT, "next")] {
            let held = RecordError::HasChildren { name: name.into(), children: vec!["kid".into()] };
            let text = held.to_string();
            assert_eq!(remove(&mut d, &id(p)), Err(held), "{be:?}");
            assert!(text.contains("уже ждёт нового родителя") && text.contains("выключите"), "{text}");
        }
        // Прежнего пересоздали под другим именем, а его прежнее занял посторонний: родитель — тот же.
        let mut moved = d.clone();
        let l = |n: u8| Some(Link::from_system(be, format!("OpkgTun{n}"), format!("opkgtun{n}")));
        set_link(&mut moved, &id(OLD), l(8)).unwrap();
        create(&mut moved, id("t-eeeeee"), TunnelCreate { backend: be, ..new("stranger") }, None, 1).unwrap();
        set_link(&mut moved, &id("t-eeeeee"), l(3)).unwrap();
        assert!(remove(&mut moved, &id(OLD)).is_err(), "{be:?}");
        remove(&mut moved, &id("t-eeeeee")).unwrap();
        let mut off = d.clone();
        set_enabled(&mut off, &id(KID), false).unwrap();
        remove(&mut off, &id(OLD)).unwrap();
        settle(&mut d);
        remove(&mut d, &id(OLD)).unwrap();
    }
}

// Пока правка ждёт нового родителя, прежнего не увести через этого же ребёнка — ни прямо, ни через внука: на
// роутере вышла бы петля. Применена — можно. Мутация: цепочка только по записям / только на один шаг → красный.
#[test]
fn tunnels_q12_cycle_through_waiting_edit_rejected() {
    for be in [Backend::Kernel, Backend::NativeWg] {
        let mut d = waiting(be);
        let grand = "t-dddddd";
        create(&mut d, id(grand), TunnelCreate { backend: be, ..child("grand", KID) }, None, 1).unwrap();
        let before = d.clone();
        for p in [KID, grand] {
            assert_eq!(edit(&mut d, &id(OLD), via(p), None), Err(RecordError::Cycle(id(OLD))), "{be:?} {p}");
        }
        assert_eq!(d, before);
        settle(&mut d);
        edit(&mut d, &id(OLD), via(grand), None).unwrap();
    }
}

// Файл правили руками, и родители замкнуты: правка под них — отказ, а не бесконечный обход. Мутация: обход без
// предела → переполнение стека, красный.
#[test]
fn tunnels_q12_parents_already_looped_rejected() {
    let mut d = with(&["t-aaaaaa", "t-bbbbbb", "t-cccccc"]);
    for (i, p) in [("t-aaaaaa", "t-bbbbbb"), ("t-bbbbbb", "t-aaaaaa")] {
        d.tunnels.0.get_mut(&id(i)).unwrap().wan = WanRef::Tunnel(id(p));
    }
    assert_eq!(edit(&mut d, &id("t-cccccc"), via("t-aaaaaa"), None), Err(RecordError::Cycle(id("t-cccccc"))));
}

// Мутация: без проверки default_route у nativewg → красный.
#[test]
fn tunnels_r4_nativewg_default_route_rejected() {
    let mut d = with(&[]);
    let c = TunnelCreate { backend: Backend::NativeWg, default_route: true, ..new("n") };
    assert!(matches!(create(&mut d, id("t-bbbbbb"), c, None, 2), Err(RecordError::Invalid(_))));
    let c = TunnelCreate { backend: Backend::NativeWg, ..new("n") };
    create(&mut d, id("t-bbbbbb"), c, None, 2).unwrap();
    let e = TunnelEdit { default_route: Some(true), ..TunnelEdit::default() };
    assert!(matches!(edit(&mut d, &id("t-bbbbbb"), e, None), Err(RecordError::Invalid(_))));
    assert!(!d.tunnels.get(&id("t-bbbbbb")).unwrap().default_route());
    // kernel — можно, и правка флага применяется.
    create(&mut d, id("t-cccccc"), new("k"), None, 2).unwrap();
    let e = TunnelEdit { default_route: Some(true), ..TunnelEdit::default() };
    edit(&mut d, &id("t-cccccc"), e, None).unwrap();
    assert!(d.tunnels.get(&id("t-cccccc")).unwrap().default_route());
}

#[test]
fn tunnels_f1023_enabled_proof_only_when_enabled() {
    let i = id("t-aaaaaa");
    let mut d = with(&["t-aaaaaa"]);
    assert!(enabled_proof(&d, &i).is_none());
    set_enabled(&mut d, &i, true).unwrap();
    assert!(enabled_proof(&d, &i).is_some());
    set_enabled(&mut d, &i, false).unwrap();
    assert!(enabled_proof(&d, &i).is_none());
    assert!(enabled_proof(&d, &id("t-zzzzzz")).is_none());
}

fn module(s: &str) -> ModuleName {
    s.parse().unwrap()
}

// Задача 8а, F12: владение проверяется в `edit` — по записи, которую правка меняет (под
// мутатором хранилища), а не по снимку до него. Мутация: снять проверку в `edit` →
// чужая и пользовательская записи правятся, красный.
#[test]
fn record_edit_ownership_checked_under_mutator() {
    let (mine, theirs, user) = (id("t-aaaaaa"), id("t-bbbbbb"), id("t-cccccc"));
    let mut d = CoreData::default();
    create(&mut d, mine.clone(), new("mine"), Some(module("hello")), 1).unwrap();
    create(&mut d, theirs.clone(), new("theirs"), Some(module("other")), 1).unwrap();
    create(&mut d, user.clone(), new("user"), None, 1).unwrap();
    let before = d.clone();
    let hello = module("hello");
    for i in [&theirs, &user] {
        assert_eq!(edit(&mut d, i, full_edit(), Some(&hello)), Err(RecordError::NotOwned(i.clone())), "{i}");
    }
    assert_eq!(d, before);
    // Нет записи — `NotFound`, а не `NotOwned`.
    let z = id("t-zzzzzz");
    assert_eq!(edit(&mut d, &z, full_edit(), Some(&hello)), Err(RecordError::NotFound(z)));
    // Своя — правится; правка (модулем и пользователем) создателя не трогает.
    edit(&mut d, &mine, full_edit(), Some(&hello)).unwrap();
    assert_eq!(d.tunnels.get(&mine).unwrap().name(), "renamed");
    edit(&mut d, &theirs, TunnelEdit { name: Some("u".into()), ..TunnelEdit::default() }, None).unwrap();
    assert_eq!(d.tunnels.get(&mine).unwrap().created_by(), Some(&hello));
    assert_eq!(d.tunnels.get(&theirs).unwrap().created_by(), Some(&module("other")));
    assert_eq!(d.tunnels.get(&user).unwrap().created_by(), None);
    // В `core.json` — ключ `createdBy` только у модульных записей.
    let v: serde_json::Value = serde_json::from_slice(&json(&d)).unwrap();
    assert_eq!(v["tunnels"]["t-aaaaaa"]["createdBy"], "hello");
    assert!(v["tunnels"]["t-cccccc"].get("createdBy").is_none(), "{v}");
}

// Решение ревью 8а: модуль ведёт туннель только через свой туннель (создание и правка
// `wan`); пользователь — через любой. Мутация: снять `check_parent_owner` → красный.
#[test]
fn record_module_parent_must_be_own() {
    let (mine, theirs, user) = (id("t-aaaaaa"), id("t-bbbbbb"), id("t-cccccc"));
    let hello = module("hello");
    let mut d = CoreData::default();
    create(&mut d, mine.clone(), new("mine"), Some(hello.clone()), 1).unwrap();
    create(&mut d, theirs.clone(), new("theirs"), Some(module("other")), 1).unwrap();
    create(&mut d, user.clone(), new("user"), None, 1).unwrap();
    let before = d.clone();
    let via = |p: &TunnelId| TunnelEdit { wan: Some(WanRef::Tunnel(p.clone())), ..TunnelEdit::default() };
    for p in [&theirs, &user] {
        let c = TunnelCreate { wan: WanRef::Tunnel(p.clone()), ..new("c") };
        assert_eq!(create(&mut d, id("t-dddddd"), c, Some(hello.clone()), 1), Err(RecordError::NotOwned(p.clone())), "{p}");
        assert_eq!(edit(&mut d, &mine, via(p), Some(&hello)), Err(RecordError::NotOwned(p.clone())), "{p}");
    }
    assert_eq!(d, before);
    // Свой родитель — можно; пользователь — через любой, в том числе модульный.
    let c = TunnelCreate { wan: WanRef::Tunnel(mine.clone()), ..new("c") };
    create(&mut d, id("t-dddddd"), c, Some(hello.clone()), 1).unwrap();
    edit(&mut d, &id("t-dddddd"), via(&mine), Some(&hello)).unwrap();
    edit(&mut d, &user, via(&theirs), None).unwrap();
    let c = TunnelCreate { wan: WanRef::Tunnel(theirs.clone()), ..new("u") };
    create(&mut d, id("t-eeeeee"), c, None, 1).unwrap();
    // Прежний родитель-чужой (поставил пользователь) правке модуля других полей не мешает.
    edit(&mut d, &mine, via(&user), None).unwrap();
    edit(&mut d, &mine, TunnelEdit { name: Some("n".into()), ..TunnelEdit::default() }, Some(&hello)).unwrap();
}
