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
