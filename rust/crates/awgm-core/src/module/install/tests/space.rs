//! Тесты проверки места на носителе.

use super::*;

// B9, Review Focus 4. Мутации: проверка после скачивания → помощник звали; `None` — «места
// нет» → красный.
#[tokio::test]
async fn space_checked_before_download_b9() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        Vec::new()
    })
    .await;
    let need = 16 + disk::SPACE_RESERVE;
    let at = x.d.join("space");
    let have = |n: u64| std::fs::write(&at, n.to_string()).unwrap();
    have(need - 1);
    assert_eq!(x.inst.install("aa").await, Err(Refused::NoSpace { need, have: need - 1 }));
    let (s, v) = x.call("POST", "/api/modules/aa/install", "").await;
    assert_eq!((s, &v["code"], &v["details"]), (409, &json!("no_space"), &json!({"need": need, "have": need - 1})), "{v}");
    assert!(x.inst.view().operation.is_none() && !x.has("mods") && x.reqs().is_empty());
    have(need);
    assert_eq!(x.install("aa").await, None);
    std::fs::remove_file(x.d.join("space")).unwrap();
    assert_eq!(x.install("aa").await, None);
    assert_eq!(x.reqs().len(), 2);
    x.fin().await;
}

// Место кончилось между проверкой и операцией (зависимость его заняла): `no_space` с числами,
// прежнее цело. Мутация: место смотреть только до начала → `bb` скачан, красный.
#[tokio::test]
async fn space_rechecked_for_each_module() {
    let mut x = ix(|d| {
        for n in ["aa", "bb"] {
            tree(d, n, |_| {});
        }
        Vec::new()
    })
    .await;
    let need = 16 + disk::SPACE_RESERVE;
    std::fs::write(x.d.join("space"), need.to_string()).unwrap();
    x.fetch(&format!("printf 5 > \"$D/space\"\n{GOT}"));
    x.inst.install("bb").await.unwrap();
    let e = x.done("bb").await.unwrap();
    assert_eq!((e.code, e.details), (Code::NoSpace, Some(json!({"need": need, "have": 5}))));
    assert_eq!((x.fetched(), x.has("mods/bb")), (vec!["aa".to_owned()], false));
    x.fresh("aa");
    x.fin().await;
}
