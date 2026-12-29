//! Тесты долгих загрузок nginx по путям заявок.

use super::*;

/// Прошивка с nginx под публикациями.
fn nginx(x: &mut P, broken: &[&str]) -> Arc<crate::sys::exec::Recorder> {
    let (n, rec) = crate::sys::nginx::tests::firmware(&x.d.join("root"), broken);
    Arc::get_mut(&mut x.p.0).expect("публикации ещё никому не отданы").nginx = n;
    rec
}

/// Путь `prefix` с долгими закачками.
fn long_path(prefix: &str) -> Route {
    Route { long_uploads: true, ..paths(&[prefix]).remove(0) }
}

/// Команды с прошлого вызова: `m` — монтирование, `u` — снятие; прочие — nginx.
fn mounts(rec: &crate::sys::exec::Recorder, seen: &mut usize) -> String {
    let lines = rec.lines();
    let new = lines[*seen..].iter().filter_map(|l| l.strip_prefix("mount ").map(|_| 'm').or_else(|| l.strip_prefix("umount ").map(|_| 'u')));
    let new = new.collect();
    *seen = lines.len();
    new
}

// B26. Мутации: считать по `applied`; не фильтровать модули без права; не звать после отзыва; не звать из
// `shut`; `purge(None)` без `sync(false)` → красный.
#[tokio::test]
async fn publications_long_uploads_follow_claims() {
    let mut x = px().await;
    let rec = nginx(&mut x, &[]);
    let mut seen = 0;
    x.seed(Published { claims: [(l("g"), [(m("gone"), vec![long_path("/")])].into())].into(), ..Published::default() }).await;
    x.cloud(&["/a"]).await;
    assert_eq!(mounts(&rec, &mut seen), "");
    // Имя ещё не действует — правка уже стоит.
    x.f.ndns(None);
    assert_eq!(x.put("hello", "cloud", vec![long_path("/u")]).await, Ok(not(NO_KEENDNS)));
    assert_eq!(mounts(&rec, &mut seen), "m");
    x.f.ndns(Some(("h", "keenetic.pro")));
    assert_eq!(x.put("other", "x", vec![long_path("/")]).await, Ok(APPLIED));
    x.delete("other", "x").await.unwrap();
    assert_eq!(mounts(&rec, &mut seen), "");
    x.cloud(&["/a"]).await;
    assert_eq!(mounts(&rec, &mut seen), "u");
    assert_eq!(x.put("hello", "cloud", vec![long_path("/u")]).await, Ok(APPLIED));
    x.delete("hello", "cloud").await.unwrap();
    assert_eq!(mounts(&rec, &mut seen), "mu");
    assert_eq!(x.put("hello", "cloud", vec![long_path("/u")]).await, Ok(APPLIED));
    x.p.shut(&m("hello")).await.unwrap();
    assert_eq!(mounts(&rec, &mut seen), "mu");
    assert_eq!(x.put("hello", "cloud", vec![long_path("/u")]).await, Ok(APPLIED));
    x.f.rule("proxy", Reply::Status("boom"));
    assert!(x.p.purge(None).await.is_err());
    assert_eq!((mounts(&rec, &mut seen), x.owners("cloud").len()), ("mu".to_owned(), 1));
}

// B26. Мутации: отказ меняет состояние; причина и у путей без долгих закачек; `W` на каждом сведении; причина не
// снимается после удачи; события нет; оно — всем владельцам имени → красный.
#[tokio::test]
async fn publications_long_uploads_error_is_reason() {
    let mut x = px().await;
    let rec = nginx(&mut x, &["-t"]);
    assert_eq!(x.put("other", "cloud", paths(&["/b"])).await, Ok(APPLIED));
    x.events();
    let (state, why) = x.put("hello", "cloud", vec![long_path("/u")]).await.unwrap();
    assert!(state == PublicationState::Applied && why.as_ref().is_some_and(|w| w.code == "long_uploads" && w.message.contains("boom")), "{why:?}");
    let changed = [("hello".to_owned(), "cloud".to_owned(), PublicationState::Applied)];
    let (events, told) = x.events();
    assert!(events == changed && told > 0, "{events:?}");
    assert_eq!(x.p.list(Some(&m("hello"))).await[0].1.reason, why);
    assert_eq!(x.p.list(Some(&m("other"))).await[0].1.reason, None);
    assert_eq!(x.p.apply().await.items[0].reason, why);
    assert_eq!(x.state("cloud").await, (state, why));
    assert_eq!(x.events(), (vec![], 0));
    let w = warns();
    assert_eq!(w.iter().filter(|w| w.contains("долгие закачки")).count(), 1, "{w:?}");
    rec.unrule("-t");
    x.p.apply().await;
    assert_eq!((x.state("cloud").await, x.events().0), (APPLIED, changed.to_vec()));
}
