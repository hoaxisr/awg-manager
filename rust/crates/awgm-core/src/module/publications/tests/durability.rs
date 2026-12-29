//! Тесты отказов записи и чтения, гонок и остановки.

use super::*;

// `core.json` не пишется. Мутации: заявка принята; `owned` не записан, а команда ушла; ошибка отзыва
// проглочена → красный.
#[tokio::test]
async fn publications_unwritable_core_json() {
    let x = px().await;
    // И у root: на месте временного файла — непустой каталог.
    let part = x.d.join("core.json.part");
    let broken = |on: bool| if on { std::fs::create_dir_all(part.join("x")) } else { std::fs::remove_dir_all(&part) }.unwrap();
    x.f.ndns(None);
    assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Ok(not(NO_KEENDNS)));
    x.f.ndns(Some(("h", "keenetic.pro")));
    let was = x.saved();
    broken(true);
    assert!(matches!(x.put("hello", "new", paths(&["/"])).await, Err(Refusal::Internal(e)) if e.contains("core.json")));
    x.p.apply().await;
    let (state, why) = x.state("cloud").await;
    assert!(state == PublicationState::NotApplied && why.as_ref().is_some_and(|w| w.code == "save_failed" && w.message.contains("core.json")), "{why:?}");
    assert_eq!((x.posts(), x.saved()), (vec![], was));
    broken(false);
    x.applied("cloud").await;
    let was = x.saved();
    broken(true);
    assert!(matches!(x.delete("hello", "cloud").await, Err(Refusal::Ndms(GuestError::Internal(e))) if e.contains("core.json")));
    assert_eq!((x.records(), x.saved(), x.p.list(None).await.len()), (json!({}), was, 1));
    broken(false);
    x.delete("hello", "cloud").await.unwrap();
    assert_eq!(x.saved(), Value::Null);
}

// Стенд 26.12: отказ у одного поля, а запись заведена — она наша, и отзыв её снимает. Чтение после отказа не
// вышло — тоже наша. Мутации: убирать имя без чтения; убирать, когда прочитать не вышло → красный.
#[tokio::test]
async fn publications_partly_created_record_is_ours() {
    let x = px().await;
    x.f.rule("proxy", Reply::Partial);
    assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Ok(not((PublicationReason::Router, r#"ndms: "cloud": invalid upstream port: "9009"."#))));
    let mut part = record("cloud");
    part.as_object_mut().unwrap().remove("upstream");
    assert_eq!((x.records(), x.saved()["owned"].clone()), (json!({"cloud": part}), json!(["cloud"])));
    x.f.clear_rules();
    x.delete("hello", "cloud").await.unwrap();
    assert_eq!((x.records(), x.saved()), (json!({}), Value::Null));
    x.f.ndns(None);
    assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Ok(not(NO_KEENDNS)));
    x.f.ndns(Some(("h", "keenetic.pro")));
    let i = &x.p.0;
    let mut st = i.st.lock().await;
    let seen = i.see().await;
    x.f.rule("proxy", Reply::Status("boom"));
    x.f.get_rule(HTTP, FAIL);
    i.settle(&mut st, None, seen).await;
    assert_eq!((st[&l("cloud")].why.clone(), x.saved()["owned"].clone()), (Some((PublicationReason::Router, "ndms: boom").into()), json!(["cloud"])));
}

// Отказ — не потерянный ответ: команда одна, чтение после неё одно, и текст в журнале один. Мутации: читать
// дважды; текст отказа и у службы → красный.
#[tokio::test]
async fn publications_refusal_is_final_and_logged_once() {
    let x = px().await;
    x.f.rule("proxy", Reply::Status("boom"));
    assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Ok(not((PublicationReason::Router, "ndms: boom"))));
    assert_eq!((x.posts().len(), x.f.gets(HTTP)), (1, 2));
    let w = warns();
    assert_eq!((w.len(), w.iter().filter(|w| w.contains("boom")).count(), w.iter().filter(|w| w.contains("публикация cloud")).count()), (2, 1, 1), "{w:?}");
}

// Роутер замолчал посреди сведения. Мутация: команды остальным именам — каждая ждала бы своего срока → красный.
#[tokio::test]
async fn publications_silent_router_stops_commands() {
    let x = px().await;
    x.f.ndns(None);
    for n in ["a", "b", "c"] {
        assert_eq!(x.put("hello", n, paths(&["/"])).await, Ok(not(NO_KEENDNS)));
    }
    x.f.ndns(Some(("h", "keenetic.pro")));
    let i = &x.p.0;
    let mut st = i.st.lock().await;
    let seen = i.see().await;
    x.f.rule("proxy", Reply::Transport);
    x.f.get_rule(HTTP, FAIL);
    assert!(!i.settle(&mut st, None, seen).await);
    assert_eq!((x.posts(), st.values().filter(|n| n.why.is_some()).count()), (vec![publish("a")], 3));
}

// Review Focus 4. Мутация: сверка B3 вне замка → два `Ok`, красный.
#[tokio::test]
async fn publications_race_one_owner() {
    let x = px().await;
    let (a, b) = tokio::join!(x.put("hello", "cloud", paths(&["/a"])), x.put("other", "cloud", paths(&["/a"])));
    let (won, lost) = if a.is_ok() { (a, b) } else { (b, a) };
    assert_eq!(won, Ok(APPLIED));
    assert!(matches!(lost, Err(Refusal::Held(_))), "{lost:?}");
    assert_eq!((x.posts(), x.owners("cloud").len()), (vec![publish("cloud")], 1));
}

// Review Focus 4. Мутация: `claim` без своей задачи → красный.
#[tokio::test]
async fn publications_claim_survives_disconnect() {
    let x = px().await;
    x.f.rule("proxy", Reply::Delay(Duration::from_millis(50), Box::new(Reply::Ok)));
    tokio::select! {
        biased;
        () = x.until_post() => {}
        _ = x.put("hello", "cloud", vec![to("/", target("a").await)]) => panic!("ответ раньше обрыва"),
    }
    drop(x.p.0.st.lock().await);
    assert_eq!((x.state("cloud").await, x.get(CLOUD, "/").await), (APPLIED, "a".to_owned()));
}

// Чтение не вышло. Мутации: новая заявка отброшена; действующее имя пропало у входа; `list` при ошибке меняет
// состояние → красный.
#[tokio::test]
async fn publications_read_error_is_not_removal() {
    let mut x = px().await;
    assert_eq!(x.put("hello", "cloud", vec![to("/a", target("a").await)]).await, Ok(APPLIED));
    for path in [HTTP, "/rci/show/ndns"] {
        x.f.clear();
        x.f.get_rule(path, FAIL);
        x.events();
        let o = x.p.apply().await;
        assert!(o.error.is_some_and(|e| e.code == "router" && e.message.contains("500")) && o.keendns.is_none() && o.foreign.is_empty());
        assert_eq!(x.state("cloud").await, APPLIED);
        assert_eq!((x.get(CLOUD, "/a").await, x.events()), ("a".to_owned(), (vec![], 0)));
        // Второй владелец действующего имени.
        assert_eq!(x.put("other", "cloud", vec![to("/b", target("b").await)]).await, Ok(APPLIED));
        assert_eq!(x.get(CLOUD, "/b").await, "b");
        let (state, why) = x.put("hello", "new", paths(&["/"])).await.unwrap();
        assert!(state == PublicationState::NotApplied && why.is_some_and(|w| w.code == "router" && w.message.contains("500")), "{path}");
        assert_eq!((x.owners("new").len(), x.posts()), (1, vec![]));
        x.f.clear_rules();
        x.applied("new").await;
        x.delete("hello", "new").await.unwrap();
    }
}

// Модуль удалён мимо отказа роутера либо остался без права. Мутации: `read` не смотрится; `barred` — только
// наличие; отказ стирает заявку; вход служит модулю без права → красный.
#[tokio::test]
async fn publications_barred_module_is_forgotten() {
    let mut x = px().await;
    for (who, name) in [("hello", "a"), ("other", "b")] {
        assert_eq!(x.put(who, name, vec![to("/", target("t").await)]).await, Ok(APPLIED));
    }
    x.w.store.update(|c| { let r = paths(&["/g"]); c.publications.claims.get_mut(&l("b")).unwrap().insert(m("gone"), r); Ok::<(), ()>(()) }).await.unwrap();
    x.restart();
    x.f.clear();
    // Каталог модулей не прочитан: модуль может быть установлен.
    x.p.start(false).await.unwrap();
    assert_eq!((x.posts(), x.owners("b")), (vec![], vec!["gone".to_owned(), "other".to_owned()]));
    let slot = Arc::new(crate::module::Slot::new(crate::module::Found::Ok(installed("other", &[]))));
    crate::module::lock(&slot.sh).state = ModuleState::Running;
    x.p.0.modules.x.reg.lock().slots.insert(m("other"), slot);
    x.f.rule("proxy", Reply::Status("boom"));
    x.p.start(true).await.unwrap();
    // `gone` не последний на имени — уходит без команды; `other` остаётся: роутер отказал.
    assert_eq!((x.owners("a"), x.owners("b")), (vec!["hello".to_owned()], vec!["other".to_owned()]));
    assert_eq!((x.get("a.h.keenetic.pro", "/").await, x.get("b.h.keenetic.pro", "/").await), ("t".to_owned(), "404".to_owned()));
    assert!(warns().iter().any(|w| w.contains("other") && w.contains("не сняты") && w.contains("boom")));
    x.f.clear_rules();
    x.p.start(true).await.unwrap();
    assert_eq!((x.owners("b"), x.records()), (vec![], json!({"a": record("a")})));
}

// B9: удаление с `force`. Мутации: `shut` стирает и `owned`; стирает чужие заявки; путь остаётся у входа;
// модуль снимает имя без владельцев → красный.
#[tokio::test]
async fn publications_shut_leaves_name_owned() {
    let x = px().await;
    x.cloud(&["/"]).await;
    assert_eq!(x.put("other", "x", vec![to("/", target("t").await)]).await, Ok(APPLIED));
    x.f.rule("proxy", Reply::Status("boom"));
    let left = vec![Unremoved { id: Some("публикация cloud".into()), why: boom() }];
    assert_eq!(x.p.purge(Some(&m("hello"))).await, Err(left));
    assert_eq!(x.owners("cloud"), ["hello"]);
    x.p.shut(&m("hello")).await.unwrap();
    assert_eq!((x.owners("cloud").len(), x.owners("x").len(), x.saved()["owned"].clone()), (0, 1, json!(["cloud", "x"])));
    assert_eq!((x.get(CLOUD, "/").await, x.get("x.h.keenetic.pro", "/").await), ("404".to_owned(), "t".to_owned()));
    // Имя без владельцев — не модуля: команды нет, а роутер отказал бы.
    x.delete("other", "cloud").await.unwrap();
    x.f.clear_rules();
    x.p.apply().await;
    assert_eq!((x.records(), x.saved()["owned"].clone()), (json!({"x": record("x")}), json!(["x"])));
}

// B9. Мутации: снимать и у работающего; снимать чужие; отказ по одному имени держит остальные; после молчания
// идти дальше → красный.
#[tokio::test]
async fn publications_forget_and_purge_only_own() {
    let x = px().await;
    for (who, name, path) in [("hello", "a", "/h"), ("other", "a", "/o"), ("other", "b", "/"), ("other", "c", "/")] {
        assert_eq!(x.put(who, name, paths(&[path])).await, Ok(APPLIED));
    }
    x.f.clear();
    x.p.forget(&m("hello")).await.unwrap();
    assert_eq!(x.owners("a"), ["hello", "other"]);
    x.f.rule("\"b\"", Reply::Transport);
    assert_eq!(x.p.forget(&m("other")).await, Err(Refusal::Ndms(GuestError::Timeout)));
    assert_eq!((x.posts().len(), x.owners("a"), x.owners("b").len(), x.owners("c").len()), (1, vec!["hello".to_owned()], 1, 1));
    x.f.clear_rules();
    x.f.rule("\"b\"", Reply::Status("boom"));
    let left = x.p.purge(Some(&m("other"))).await.unwrap_err();
    assert_eq!(left, [Unremoved { id: Some("публикация b".into()), why: boom() }]);
    assert_eq!((x.owners("b").len(), x.owners("c").len()), (1, 0));
    x.f.clear_rules();
    x.p.forget(&m("other")).await.unwrap();
    assert_eq!((x.records(), x.saved()["owned"].clone()), (json!({"a": record("a")}), json!(["a"])));
    x.p.purge(None).await.unwrap();
    assert_eq!((x.records(), x.saved()), (json!({}), Value::Null));
}

// B24. Мутации: показ шлёт команду или событие; чужие заявки модулю; своя запись в `foreign`; `private` как `public`; `list` без заявок
// встаёт в очередь → красный.
#[tokio::test]
async fn publications_list_and_overview_only_look() {
    let mut x = px().await;
    let nobody = x.p.0.st.lock().await;
    assert_eq!(soon(x.p.list(None)).await, []);
    drop(nobody);
    x.cloud(&["/a"]).await;
    assert_eq!(x.put("other", "cloud", paths(&["/b"])).await, Ok(APPLIED));
    assert_eq!(x.p.overview().await.foreign, []);
    x.f.proxies(|p| {
        let nas = |level| json!({"upstream": {"proto": "http", "upstream": "192.168.0.1", "port": "2222"}, "security-level": level});
        p.insert("home".into(), nas(json!({"private": true})));
        p.insert("nas".into(), nas(json!({"public": true})));
        p.remove("cloud");
    });
    x.f.clear();
    x.events();
    let v = PublicationView { name: l("cloud"), fqdn: Some(CLOUD.into()), state: PublicationState::NotApplied, reason: Some(DRIFTED.into()), routes: paths(&["/b"]) };
    assert_eq!(x.p.list(Some(&m("other"))).await, [(m("other"), v)]);
    assert_eq!(x.p.list(Some(&m("third"))).await, []);
    let o = x.p.overview().await;
    assert_eq!(o.keendns, Some(KeenDns { name: "h.keenetic.pro".into(), direct: false }));
    let claims = [(m("hello"), paths(&["/a"])), (m("other"), paths(&["/b"]))].into();
    assert_eq!(o.items, [Item { name: l("cloud"), fqdn: Some(CLOUD.into()), state: PublicationState::NotApplied, reason: Some(DRIFTED.into()), claims }]);
    let foreign = |name: &str, public| Foreign { name: name.into(), upstream: "http://192.168.0.1:2222".into(), public };
    assert_eq!(o.foreign, [foreign("home", false), foreign("nas", true)]);
    assert_eq!((o.ssl, o.error), (false, None));
    x.f.get_rule(HTTP, Reply::Raw(r#"{"ssl":{"enable":true}}"#));
    assert!(x.p.overview().await.ssl);
    assert_eq!((x.posts(), x.events()), (vec![], (vec![], 0)));
}
