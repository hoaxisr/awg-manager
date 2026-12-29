//! Родитель туннеля и проверки под мутатором.

use super::*;

#[test]
fn tunnels_q12_wan_cycle_and_unknown_parent_rejected() {
    let mut d = with(&["t-aaaaaa"]);
    create(&mut d, id("t-bbbbbb"), child("b", "t-aaaaaa"), None, 2).unwrap();
    create(&mut d, id("t-cccccc"), child("c", "t-bbbbbb"), None, 3).unwrap();
    let before = d.clone();
    let via = |p: &str| TunnelEdit { wan: Some(WanRef::Tunnel(id(p))), ..TunnelEdit::default() };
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
    let via = |p: &str| TunnelEdit { wan: Some(WanRef::Tunnel(id(p))), ..TunnelEdit::default() };
    let (kernel, par, kid) = (id("t-aaaaaa"), id("t-bbbbbb"), id("t-cccccc"));
    let mut d = with(&["t-aaaaaa"]);
    create(&mut d, par.clone(), native(new("p")), None, 2).unwrap();
    create(&mut d, kid.clone(), native(child("n", "t-bbbbbb")), None, 2).unwrap();
    let before = d.clone();
    let refused = |r| matches!(r, Err(RecordError::Invalid(m)) if m.contains("только через туннель nativewg"));
    assert!(refused(create(&mut d, id("t-dddddd"), native(child("n", "t-aaaaaa")), None, 2)));
    assert!(refused(edit(&mut d, &kid, via("t-aaaaaa"), None)));
    assert_eq!(edit(&mut d, &par, via("t-cccccc"), None), Err(RecordError::Cycle(par.clone())));
    assert_eq!(remove(&mut d, &par), Err(RecordError::HasChildren { id: par.clone(), children: vec![kid.clone()] }));
    assert_eq!(d, before);
    edit(&mut d, &kernel, via("t-cccccc"), None).unwrap();
    edit(&mut d, &kid, TunnelEdit { wan: Some(WanRef::Auto), ..TunnelEdit::default() }, None).unwrap();
    edit(&mut d, &kid, via("t-bbbbbb"), None).unwrap();
}

// Правка уводит ребёнка к новому родителю и ждёт его, а роутер ведёт туннель через прежнего: его не удалить,
// пока правка не применена или ребёнка не выключили. Мутация: смотреть только запись / у nativewg не смотреть
// `working` / у kernel — маршрут / держать и выключенным → красный.
#[test]
fn tunnels_b25_old_parent_kept_while_edit_waits() {
    let (old, new_, kid) = (id("t-aaaaaa"), id("t-bbbbbb"), id("t-cccccc"));
    for be in [Backend::Kernel, Backend::NativeWg] {
        let of = |c: TunnelCreate| TunnelCreate { backend: be, ..c };
        let mut d = with(&[]);
        create(&mut d, old.clone(), of(new("old")), None, 1).unwrap();
        create(&mut d, new_.clone(), of(new("new")), None, 1).unwrap();
        create(&mut d, kid.clone(), of(TunnelCreate { enabled: true, ..child("kid", "t-aaaaaa") }), None, 1).unwrap();
        let link = |n: u8| match be {
            Backend::Kernel => Link::from_system(be, format!("OpkgTun{n}"), format!("opkgtun{n}")),
            Backend::NativeWg => Link::from_system(be, format!("Wireguard{n}"), format!("nwg{n}")),
        };
        for (n, i) in [(3, &old), (4, &new_), (5, &kid)] {
            set_link(&mut d, i, Some(link(n))).unwrap();
        }
        let through = |dev: &str| Some(EndpointRoute { dev: dev.into(), wan: None, ..route() });
        if be == Backend::Kernel {
            set_endpoint_route(&mut d, &kid, through("opkgtun3")).unwrap();
        }
        edit(&mut d, &kid, TunnelEdit { wan: Some(WanRef::Tunnel(new_.clone())), ..TunnelEdit::default() }, None).unwrap();
        for p in [&old, &new_] {
            let held = Err(RecordError::HasChildren { id: p.clone(), children: vec![kid.clone()] });
            assert_eq!(remove(&mut d, p), held, "{be:?}");
        }
        let mut off = d.clone();
        set_enabled(&mut off, &kid, false).unwrap();
        remove(&mut off, &old).unwrap();
        // Правка применена.
        if be == Backend::Kernel {
            set_endpoint_route(&mut d, &kid, through("opkgtun4")).unwrap();
        }
        let now = d.tunnels.get(&kid).unwrap().config();
        set_working(&mut d, &kid, Some(now)).unwrap();
        remove(&mut d, &old).unwrap();
    }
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
