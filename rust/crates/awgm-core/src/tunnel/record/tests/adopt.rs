//! Принятый туннель в `core.json` и в резервной копии.

use super::*;

const X: &str = "t-aaaaaa";
const Y: &str = "t-bbbbbb";

fn vpn() -> ModuleName {
    "freevpn".parse().unwrap()
}

/// `X` принят, `Y` — нет.
fn one_adopted() -> CoreData {
    let mut d = with(&[X, Y]);
    adopt(&mut d, &id(X), &vpn()).unwrap();
    d
}

fn holders(d: &CoreData) -> [Option<&ModuleName>; 2] {
    [X, Y].map(|i| d.tunnels.get(&id(i)).unwrap().adopted_by())
}

// Мутация: поле пишется всегда → красный и без принятых, и у `Y`.
#[test]
fn file_without_adoption_has_no_field() {
    let plain = json(&with(&[X, Y]));
    assert!(!String::from_utf8(plain.clone()).unwrap().contains("adopted"));
    let mut d = one_adopted();
    let text = String::from_utf8(json(&d)).unwrap();
    assert_eq!(text.matches(r#""adoptedBy": "freevpn""#).count(), 1);
    assert_eq!(text.matches("adoptedBy").count(), 1);
    assert_eq!(serde_json::from_str::<CoreData>(&text).unwrap(), d);
    forget(&mut d, &id(X), &vpn()).unwrap();
    assert_eq!(json(&d), plain);
}

// Мутации: поля нет в копии; в любой из веток `step` оно не ставится; принятие считается правкой (туннель
// применялся бы заново) → красный.
#[test]
fn backup_keeps_adoption() {
    let was = one_adopted();
    let copy = serde_json::to_string(&was.backup().tunnels).unwrap();
    let w: BTreeMap<TunnelId, TunnelBackup> = serde_json::from_str(&copy).unwrap();
    for (mut d, created) in [(CoreData::default(), 2), (with(&[X, Y]), 0), (was.clone(), 0)] {
        assert_eq!(doom(&mut d, &w), Ok(vec![]));
        let m = merge(&mut d, &w).unwrap();
        assert_eq!((m.created.len(), m.edited.len(), m.toggled.len()), (created, 0, 0));
        assert_eq!(holders(&d), [Some(&vpn()), None]);
    }
}

// Копия снята до принятия (и бетами 3–4, где поля нет). Мутация: остаётся нынешний держатель → красный.
#[test]
fn old_backup_restores_unadopted() {
    let plain = with(&[X, Y]);
    let mut d = one_adopted();
    assert!(merge(&mut d, &plain.backup().tunnels).unwrap().edited.is_empty());
    assert_eq!(d, plain);
}

// Имя стороннего в копию вписали руками: туннель восстановлен, но не принят. Мутация: поле читается как есть → красный.
#[test]
fn copy_gives_nothing_to_third_party() {
    let copy = serde_json::to_string(&one_adopted().backup().tunnels).unwrap().replace(r#""adoptedBy":"freevpn""#, r#""adoptedBy":"x-vpn""#);
    assert!(copy.contains("x-vpn"));
    let w: BTreeMap<TunnelId, TunnelBackup> = serde_json::from_str(&copy).unwrap();
    for mut d in [CoreData::default(), one_adopted()] {
        merge(&mut d, &w).unwrap();
        assert_eq!(holders(&d), [None, None]);
    }
}

// Порт не снимается, а туннель вернётся пользователю. Мутации: отказа нет; отказ и создателю → красный.
#[test]
fn adopter_does_not_set_relay_port() {
    let relay = || TunnelEdit { relay_port: Some(20000), ..TunnelEdit::default() };
    let native = || TunnelCreate { backend: Backend::NativeWg, ..new("tun") };
    let mut d = CoreData::default();
    create(&mut d, id(X), native(), None, 1).unwrap();
    create(&mut d, id(Y), native(), Some(vpn()), 1).unwrap();
    adopt(&mut d, &id(X), &vpn()).unwrap();
    let before = d.clone();
    assert!(matches!(edit(&mut d, &id(X), relay(), Some(&vpn())), Err(RecordError::Invalid(m)) if m.starts_with("relayPort")));
    assert_eq!(d, before);
    edit(&mut d, &id(X), TunnelEdit { name: Some("имя".into()), ..TunnelEdit::default() }, Some(&vpn())).unwrap();
    edit(&mut d, &id(Y), relay(), Some(&vpn())).unwrap();
    assert_eq!([X, Y].map(|i| d.tunnels.get(&id(i)).unwrap().relay_port()), [None, Some(20000)]);
}

// Такую копию ядро не пишет. Мутации: проверки нет; свой текст отказа; отказ и просто принятому или созданному → красный.
#[test]
fn copy_created_and_adopted_is_refused() {
    let mut was = one_adopted();
    create(&mut was, id("t-cccccc"), new("c"), Some(vpn()), 1).unwrap();
    let mut w = was.backup().tunnels;
    for mut d in [CoreData::default(), was.clone()] {
        merge(&mut d, &w).unwrap();
    }
    w.get_mut(&id(X)).unwrap().created_by = Some("phobos".parse().unwrap());
    let e = merge(&mut CoreData::default(), &w).err();
    assert!(matches!(&e, Some(RecordError::Invalid(m)) if m.ends_with(": запись в копии изменена вручную")), "{e:?}");
}
