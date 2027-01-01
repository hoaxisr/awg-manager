//! Сведение записей с резервной копией (backup B13): `doom` и `merge` на снимках.

use super::*;

const X: &str = "t-aaaaaa";
const Y: &str = "t-bbbbbb";

/// Копия записей `d` с правкой.
fn backup(d: &CoreData, f: impl FnOnce(&mut BTreeMap<TunnelId, TunnelBackup>)) -> BTreeMap<TunnelId, TunnelBackup> {
    let mut w = d.backup().tunnels;
    f(&mut w);
    w
}

fn of<'a>(w: &'a mut BTreeMap<TunnelId, TunnelBackup>, i: &str) -> &'a mut TunnelBackup {
    w.get_mut(&id(i)).unwrap()
}

fn doomed(d: &CoreData, w: &BTreeMap<TunnelId, TunnelBackup>) -> Result<Vec<String>, RecordError> {
    Ok(doom(&mut d.clone(), w)?.into_iter().map(|(id, _)| id.to_string()).collect())
}

fn refused(d: &CoreData, w: &BTreeMap<TunnelId, TunnelBackup>) -> String {
    merge(&mut d.clone(), w).err().expect("принята").to_string()
}

// Мутации: запись заменяется целиком → `link` потерян; `preshared_key: None` → ключ остался; `created_at` из архива
// у существующей → красный.
#[test]
fn merge_edits_in_place() {
    let mut d = with(&[X]);
    set_enabled(&mut d, &id(X), true).unwrap();
    set_link(&mut d, &id(X), Some(link())).unwrap();
    let was = d.tunnels.get(&id(X)).unwrap().clone();
    let w = backup(&d, |w| {
        let t = of(w, X);
        (t.name, t.peer.endpoint, t.peer.preshared_key) = ("новое".into(), "198.51.100.7:51820".into(), None);
        (t.interface.private_key, t.default_route, t.wan) = (KEY_C.into(), true, WanRef::Iface("НетТакого0".into()));
        (t.check.interval_sec, t.check.hold, t.check.max_latency_ms, t.created_at) = (60, true, Some(150), 5);
    });
    assert_eq!(doomed(&d, &w), Ok(vec![]));
    let m = merge(&mut d, &w).unwrap();
    assert_eq!((m.created, m.toggled), (vec![], vec![]));
    assert!(m.edited == [(id(X), was.clone())]);
    let t = d.tunnels.get(&id(X)).unwrap();
    assert!(t.backup() == TunnelBackup { created_at: was.created_at, ..w[&id(X)].clone() });
    assert_eq!((t.link(), t.working_peer(), t.restart_pending()), (Some(&link()), Some(was.peer()), true));

    // Повтор: равная запись не трогается. Мутация: `edit` без сравнения → `edited` не пуст, красный.
    let before = d.clone();
    let m = merge(&mut d, &w).unwrap();
    assert!(m.created.is_empty() && m.edited.is_empty() && m.toggled.is_empty() && d == before);
}

// Мутации: `created_by: None` или время — нынешнее → красный; создатель передан в `create` → туннель модуля через
// туннель пользователя не создаётся, красный.
#[test]
fn merge_creates_as_in_archive() {
    let parent = with(&[Y]);
    let mut w = backup(&parent, |w| {
        let mut t = of(w, Y).clone();
        (t.wan, t.enabled, t.created_by, t.created_at) = (WanRef::Tunnel(id(Y)), true, Some("freevpn".parse().unwrap()), 7);
        w.insert(id(X), t);
    });
    // Ребёнок по порядку id — раньше родителя. Мутация: один проход → красный.
    let mut d = CoreData::default();
    let m = merge(&mut d, &w).unwrap();
    assert_eq!(m.created, [(id(Y), false), (id(X), true)]);
    assert!(m.edited.is_empty() && m.toggled.is_empty() && d.backup().tunnels == w);

    // Родителя в архиве нет.
    w.remove(&id(Y));
    assert_eq!(merge(&mut CoreData::default(), &w).err(), Some(RecordError::UnknownParent(id(Y))));
}

// Мутация: `editable` без любого из условий → красный.
#[test]
fn doom_lists_what_edit_cannot_reach() {
    let mut d = with(&[X, Y]);
    let mut c = new("реле");
    (c.backend, c.relay_port) = (Backend::NativeWg, Some(20000));
    let r = id("t-cccccc");
    create(&mut d, r.clone(), c, Some("freevpn".parse().unwrap()), 1).unwrap();
    for (i, f) in [
        (X, (|t| t.backend = Backend::NativeWg) as fn(&mut TunnelBackup)),
        (X, |t| t.created_by = Some("freevpn".parse().unwrap())),
        ("t-cccccc", |t| t.relay_port = None),
        ("t-cccccc", |t| t.created_by = None),
    ] {
        let w = backup(&d, |w| f(of(w, i)));
        assert_eq!(doomed(&d, &w), Ok(vec![i.to_owned()]));
        let mut done = d.clone();
        doom(&mut done, &w).unwrap();
        let m = merge(&mut done, &w).unwrap();
        assert_eq!((m.created.len(), m.edited.len()), (1, 0));
        assert!(done.backup().tunnels == w && done.tunnels.get(&id(i)).unwrap().link().is_none());
    }
    // Порт реле другой или появился — правка.
    let w = backup(&d, |w| w.get_mut(&r).unwrap().relay_port = Some(20001));
    assert_eq!(doomed(&d, &w), Ok(vec![]));
    assert_eq!(merge(&mut d.clone(), &w).unwrap().edited.len(), 1);
}

// Мутации: один проход → отказ вместо удаления обоих; `d.tunnels` чистится без `remove` → отказа нет, красный.
#[test]
fn doom_children_first_and_refuses_orphans() {
    let mut d = with(&[X]);
    create(&mut d, id(Y), child("ребёнок", X), None, 1).unwrap();
    assert_eq!(doomed(&d, &BTreeMap::new()), Ok(vec![Y.to_owned(), X.to_owned()]));
    let w = backup(&d, |w| drop(w.remove(&id(X))));
    assert_eq!(doomed(&d, &w), Err(RecordError::HasChildren { name: "tun0".into(), children: vec!["ребёнок".into()] }));
}

// Отказ называет туннель и поле, но не значение (B7). Мутации: `named` не зовётся; `check_values` не зовётся;
// `UnknownParent` ребёнка вместо причины у родителя; нет сверки в конце → красный.
#[test]
fn merge_refusals_name_tunnel() {
    let mut d = with(&[X]);
    create(&mut d, id(Y), child("ребёнок", X), None, 1).unwrap();
    let (none, mark) = (CoreData::default(), "S3CRET-MARK");
    let w = backup(&d, |w| of(w, X).interface.private_key = mark.into());
    for d in [&d, &none] {
        assert_eq!(refused(d, &w), "неверное значение: туннель «tun0»: privateKey");
    }
    let w = backup(&d, |w| of(w, X).interface.awg.header_protection_key = mark.into());
    let e = refused(&d, &w);
    assert!(e.starts_with("неверное значение: туннель «tun0»: HeaderProtectionKey") && !e.contains(mark), "{e}");
    // Правленная руками: сеть с битами узла мутатор приведёт к своему виду.
    let w = backup(&d, |w| of(w, X).peer.allowed_ips = vec!["10.0.0.5/8".into()]);
    assert_eq!(refused(&d, &w), "неверное значение: туннель «tun0»: запись в копии изменена вручную");
}

#[test]
fn merge_toggles_after_edit() {
    let mut d = with(&[X, Y]);
    let w = backup(&d, |w| {
        of(w, X).enabled = true;
        (of(w, Y).enabled, of(w, Y).name) = (true, "y".into());
    });
    let m = merge(&mut d, &w).unwrap();
    assert_eq!(m.toggled, [(id(X), true), (id(Y), true)]);
    assert_eq!(m.edited.iter().map(|(i, _)| i.clone()).collect::<Vec<_>>(), [id(Y)]);
    assert!(d.backup().tunnels == w);
}

/// Пара `Y` через `X`; названные — переведены на средства Keenetic.
fn family(native: &[&str]) -> CoreData {
    let mut d = with(&[X]);
    create(&mut d, id(Y), child("ребёнок", X), None, 1).unwrap();
    for i in native {
        let t = converted(&d.tunnels, &id(i), Some(&crate::ndms::firmware::Release::kn1810())).unwrap();
        d.tunnels.0.insert(id(i), t);
    }
    d
}

// Копию сняли до перевода (B52): туннель остаётся средствами Keenetic, прочее — из копии. Обратное — как раньше:
// заводится заново. Мутации: вид — из копии → удалён, красный; `default_route` из копии → отказ, красный; ребёнок
// остаётся, хотя родитель вернулся на модуль ядра → отказ, красный.
#[test]
fn copy_taken_before_convert_keeps_native() {
    let w = backup(&family(&[]), |w| {
        let t = of(w, X);
        (t.name, t.default_route, t.enabled) = ("из копии".into(), true, true);
    });
    for native in [&[X] as &[&str], &[X, Y]] {
        let mut d = family(native);
        assert_eq!(doomed(&d, &w), Ok(vec![]), "{native:?}");
        let m = merge(&mut d, &w).unwrap();
        assert_eq!(m.edited.len(), 1, "{native:?}");
        let t = d.tunnels.get(&id(X)).unwrap();
        assert_eq!((t.name(), t.backend(), t.default_route(), t.enabled()), ("из копии", Backend::NativeWg, false, true));
        assert_eq!(d.tunnels.get(&id(Y)).unwrap().backend(), if native.len() > 1 { Backend::NativeWg } else { Backend::Kernel });
        let before = d.clone();
        assert!(merge(&mut d, &w).unwrap().edited.is_empty() && d == before, "{native:?}");
    }
    // Ребёнок в копии — через туннель, которого сейчас нет: тот заведётся на модуле ядра.
    let w = backup(&family(&[]), |_| {});
    let mut d = with(&[Y]);
    let t = converted(&d.tunnels, &id(Y), Some(&crate::ndms::firmware::Release::kn1810())).unwrap();
    d.tunnels.0.insert(id(Y), t);
    assert_eq!(doomed(&d, &w), Ok(vec![Y.to_owned()]));
    // Копия — средствами Keenetic, сейчас — модуль ядра.
    let w = backup(&family(&[X, Y]), |_| {});
    assert_eq!(doomed(&family(&[]), &w), Ok(vec![Y.to_owned(), X.to_owned()]));
}
