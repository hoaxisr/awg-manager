//! Слот операций, занятый не установщиком (backup B11, §2.11).

use super::*;

// Мутации: `hold` не ставит `operation` → установка принята, красный; проверка занятости убрана из `claim` →
// второй `reserve` успешен, красный.
#[tokio::test]
async fn reserved_slot_refuses_other_operations() {
    let mut x = ix(|d| own(d, "aa", "exit 0")).await;
    let id = x.inst.view().id;
    let slot = x.inst.reserve("restore").unwrap();
    while *x.tap.recv().await.unwrap() != changed("restore") {}
    assert_eq!(x.inst.install("bb").await, Err(Refused::Busy));
    assert_eq!(x.inst.uninstall("aa", Settings::Keep, false).await, Err(Refused::Busy));
    assert_eq!(x.inst.probe(URL).await, Err(Refused::Busy));
    assert!(matches!(x.inst.begin_upload(), Err(Refused::Busy)));
    assert!(matches!(x.inst.reserve("backup"), Err(Refused::Busy)));
    let (status, v) = x.apply(&["bb"], &[]).await;
    assert_eq!((status, &v["code"], &v["message"]), (409, &json!("conflict"), &json!("идёт другая операция")));
    let op = &x.catalog().await["operation"];
    assert_eq!((&op["kind"], &op["name"], &op["cancellable"]), (&json!("restore"), &Value::Null, &json!(false)));
    // Отмена загрузки чужую операцию не трогает и её конца не ждёт.
    within(x.inst.cancel()).await;
    assert!(!slot.stopping());

    drop(slot);
    x.finished().await;
    let v = x.inst.view();
    assert_eq!((v.operation, v.id), (None, id + 1));
    assert_eq!((x.uninstall("aa", Settings::Keep, false).await, x.has("mods/aa")), (None, false));
    x.fin().await;
}

// Мутация: проверка занятости убрана из `claim` → красный.
#[tokio::test]
async fn reserve_refused_while_installing() {
    let mut x = set(|_| Vec::new()).await;
    x.fetch(&traced("aa", "-"));
    x.inst.install("aa").await.unwrap();
    x.line("at").await;
    assert!(matches!(x.inst.reserve("backup"), Err(Refused::Busy)));
    x.gate();
    x.finished().await;
    drop(x.inst.reserve("backup").unwrap());
    x.fin().await;
}

// Мутация: `shutdown` ждёт только задачу установщика → «остановлен» раньше слота, красный.
#[tokio::test]
async fn shutdown_waits_for_reserved() {
    let x = ix(|_| Vec::new()).await;
    let mut slot = x.inst.reserve("restore").unwrap();
    assert!(!slot.stopping());
    let end = tokio::spawn(x.inst.clone().shutdown());
    within(slot.stopped()).await;
    assert!(slot.stopping());
    // `view` держит и задача установщика: она кончилась — остановке осталось ждать только слот.
    within(async {
        while Arc::strong_count(&x.inst.0.view) > 1 {
            tokio::task::yield_now().await;
        }
    })
    .await;
    tokio::task::yield_now().await;
    assert!(!end.is_finished());
    drop(slot);
    within(end).await.unwrap();
    assert!(matches!(x.inst.reserve("restore"), Err(Refused::Closed)));
    x.m.shutdown().await;
}

// Повод обновить модули при занятом слоте ждёт его конца, а не перечитывает диск по кругу. Мутации: `end` теряет
// `due` → висит; повод при занятом слоте сразу взводится снова → `due` не дождаться, висит; конец слота — как просьба
// «Обновить все» → скачан и отставший годный `bb`, красный.
#[tokio::test]
async fn update_waits_for_reserved_slot() {
    let fit = |d: &Path| Found::Ok(put_at(d, "bb", "1.4", "exit 0", |m| (m.version, m.exclusive) = ("1.4".into(), None)));
    let mut x = ux(&[("aa", &[]), ("bb", &[])], |d| vec![stale(d, "aa"), fit(d)]).await;
    let slot = x.inst.reserve("backup").unwrap();
    within(async {
        while !lock(&x.inst.0.view).due {
            tokio::task::yield_now().await;
        }
    })
    .await;
    assert_eq!(x.reqs(), Vec::<Value>::new());
    drop(slot);
    within(x.finished()).await;
    assert_eq!(within(x.done("aa")).await, None);
    x.fresh("aa");
    assert_eq!(x.fetched(), ["aa"]);
    x.fin().await;
}
