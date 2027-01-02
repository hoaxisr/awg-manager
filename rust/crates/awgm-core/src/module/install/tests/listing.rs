//! Список компонентов сменился при работающем установщике.

use super::*;

/// Список: эти компоненты версии `v`.
fn version(v: &str, mods: &[(&str, &[&str])]) -> Listing {
    let mods: Vec<_> = mods.iter().map(|(n, req)| (*n, disk::ARCH, *req)).collect();
    let mut c = catalog_of(&mods);
    c.modules.iter_mut().for_each(|e| e.version = v.into());
    Listing { catalog: Arc::new(c), ..Listing::default() }
}

// B18: к старту установщика списка нет — негодный ждёт его, а не объявлен снятым с выпуска. Мутации: список взят раз,
// на старте; повод со списком ни к чему не ведёт → висит, красный.
#[tokio::test]
async fn b18_update_waits_for_the_list() {
    let mut x = ux(&[], |d| vec![stale(d, "aa")]).await;
    x.until("aa", ModuleState::Outdated).await;
    assert_eq!(x.row("aa").await.unwrap()["reason"]["code"], "catalog_unread");
    assert!(x.fetched().is_empty());
    x.listing.send_replace(version(crate::VERSION, &[("aa", &[])]));
    x.wan_up();
    assert_eq!(x.done("aa").await, None);
    x.fresh("aa");
    x.fin().await;
}

// Одна операция — один список: принятая идёт по тому, который видели при приёме. Мутации: у установки или набора
// список берётся в начале задачи → `bb` новой версии или не найден, красный.
#[tokio::test]
async fn operation_keeps_its_list() {
    let mods: &[(&str, &[&str])] = &[("aa", &[]), ("bb", &["aa"])];
    for apply in [false, true] {
        let mut x = ux(&[], |d| {
            for n in ["aa", "bb"] {
                tree(d, n, |m| (m.version, m.exclusive) = ("1.5".into(), None));
            }
            Vec::new()
        })
        .await;
        x.listing.send_replace(version("1.5", mods));
        if apply {
            assert_eq!(x.apply(&["bb"], &[]).await.0, 202);
        } else {
            x.inst.install("bb").await.unwrap();
        }
        x.listing.send_replace(version("1.6", &[("aa", &[])]));
        assert_eq!(x.done("bb").await, None, "{apply}");
        assert_eq!((x.link("aa").as_deref(), x.link("bb").as_deref()), (Some("1.5"), Some("1.5")), "{apply}");
        x.fin().await;
    }
}
