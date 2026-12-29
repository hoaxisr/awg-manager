//! Тесты снятия заявок и ответов роутера при этом.

use super::*;

// B3, B6. Мутации: снимать на любом отзыве; последнего не снимать; чужой `DELETE` стирает; путь ушедшего
// остаётся у входа → красный.
#[tokio::test]
async fn publications_release_last_owner_only() {
    let mut x = px().await;
    assert_eq!(x.put("hello", "cloud", vec![to("/a", target("a").await)]).await, Ok(APPLIED));
    assert_eq!(x.put("other", "cloud", vec![to("/b", target("b").await)]).await, Ok(APPLIED));
    x.f.clear();
    x.events();
    x.delete("third", "cloud").await.unwrap();
    x.delete("hello", "none").await.unwrap();
    assert_eq!(x.owners("cloud"), ["hello", "other"]);
    x.delete("hello", "cloud").await.unwrap();
    assert_eq!((x.posts(), x.owners("cloud")), (vec![], vec!["other".to_owned()]));
    assert_eq!((x.get(CLOUD, "/a").await, x.get(CLOUD, "/b").await), ("404".into(), "b".into()));
    assert_eq!(x.state("cloud").await, APPLIED);
    x.delete("other", "cloud").await.unwrap();
    assert_eq!((x.posts(), x.records(), x.saved()), (vec![httpproxy::unpublish(&l("cloud"))], json!({}), Value::Null));
    assert_eq!(x.p.0.ingress.local_addr(), None);
    // Отзывает сам модуль: событий ему нет, панели — по одному на правку.
    assert_eq!(x.events(), (vec![], 2));
}

// Решение контроллера: `DELETE` при отказе и молчании. Мутации: стереть заявку до команды; отказ «записи нет» —
// ошибка → красный.
#[tokio::test]
async fn publications_release_refused_keeps_claim() {
    let x = px().await;
    assert_eq!(x.put("hello", "cloud", vec![to("/", target("a").await)]).await, Ok(APPLIED));
    let was = x.saved();
    for (reply, why) in [(Reply::Status("boom"), boom()), (Reply::Transport, GuestError::Timeout)] {
        x.f.clear_rules();
        x.f.rule("proxy", reply);
        assert_eq!(x.delete("hello", "cloud").await, Err(Refusal::Ndms(why)));
        assert_eq!((x.saved(), x.get(CLOUD, "/").await), (was.clone(), "a".to_owned()));
    }
    // Снята, но ответ потерян: повтор — удача.
    x.f.clear_rules();
    x.f.rule("proxy", Reply::Lost);
    assert_eq!(x.delete("hello", "cloud").await, Err(Refusal::Ndms(GuestError::Timeout)));
    assert_eq!((x.saved(), x.records()), (was, json!({})));
    x.f.clear_rules();
    x.delete("hello", "cloud").await.unwrap();
    assert_eq!(x.saved(), Value::Null);
}

// Старт: модулей уже нет. Роутер молчит — на одной команде и стоп, отказ остальных не держит. Мутации: идти
// дальше и при молчании; стоп и на отказе → красный.
#[tokio::test]
async fn publications_silent_router_stops_forgetting() {
    let x = px().await;
    let claims = [("a", "gone"), ("b", "lost")].map(|(n, who)| (l(n), [(m(who), paths(&["/"]))].into())).into();
    x.seed(Published { owned: [l("a"), l("b")].into(), claims, panel: None }).await;
    let was = x.saved();
    x.f.proxies(|p| p.extend(["a", "b"].map(|n| (n.to_owned(), record(n)))));
    for (reply, n) in [(Reply::Transport, 1), (Reply::Status("boom"), 2)] {
        x.f.clear();
        x.f.clear_rules();
        x.f.rule("proxy", reply);
        x.p.start(true).await.unwrap();
        assert_eq!((x.posts().len(), x.saved()), (n, was.clone()));
    }
    x.f.clear_rules();
    x.p.start(true).await.unwrap();
    assert_eq!((x.records(), x.saved()), (json!({}), Value::Null));
}

// Вход имя без владельцев с правом не обслуживает — «применено» ему не говорят. Мутации: без проверки; хватает
// одного владельца без права → красный.
#[tokio::test]
async fn publications_barred_owner_not_applied() {
    let x = px().await;
    let claim = |who: &str, path: &str| (m(who), paths(&[path]));
    let claims = [(l("a"), [claim("gone", "/")].into()), (l("b"), [claim("gone", "/g"), claim("hello", "/h")].into())].into();
    x.seed(Published { owned: [l("a"), l("b")].into(), claims, panel: None }).await;
    x.f.proxies(|p| p.extend(["a", "b"].map(|n| (n.to_owned(), record(n)))));
    x.p.apply().await;
    assert_eq!(x.state("a").await, not(NO_RIGHT));
    assert_eq!(x.state("b").await, APPLIED);
}

// B9. Мутации: событие всем; событие и при отказе; инвалидации нет → красный.
#[tokio::test]
async fn publications_unpublish_tells_every_owner() {
    let mut x = px().await;
    x.cloud(&["/a"]).await;
    assert_eq!(x.put("other", "cloud", paths(&["/b"])).await, Ok(APPLIED));
    assert_eq!(x.put("third", "x", paths(&["/"])).await, Ok(APPLIED));
    x.events();
    x.f.rule("proxy", Reply::Status("boom"));
    assert_eq!(x.p.unpublish(&l("cloud")).await, Err(Refusal::Ndms(boom())));
    assert_eq!((x.owners("cloud").len(), x.events()), (2, (vec![], 0)));
    x.f.clear_rules();
    assert_eq!(x.p.unpublish(&l("cloud")).await, Ok(true));
    let gone = |who: &str| (who.to_owned(), "cloud".to_owned(), PublicationState::Removed);
    assert_eq!(x.events(), (vec![gone("hello"), gone("other")], 1));
    assert_eq!((x.records(), x.saved()["owned"].clone()), (json!({"x": record("x")}), json!(["x"])));
    assert_eq!(x.p.unpublish(&l("cloud")).await, Ok(false));
    assert_eq!(x.events(), (vec![], 0));
}

// B9. Мутации: снимать по событию модуля; на старте снимать заявки неработающих → красный.
#[tokio::test]
async fn publications_stopped_module_keeps_record() {
    let mut x = px().await;
    x.cloud(&["/"]).await;
    x.f.clear();
    let was = x.inode();
    for state in [ModuleState::Stopped, ModuleState::Failed, ModuleState::Outdated] {
        x.restart();
        let ms = &x.p.0.modules;
        let slot = ms.x.reg.slot("hello").unwrap();
        {
            let mut sh = crate::module::lock(&slot.sh);
            (sh.state, sh.pid) = (state, None);
        }
        let task = x.p.start(true);
        x.w.bus.publish(Event::Core(CoreEvent::ModuleChanged { name: m("hello"), state }));
        task.await.unwrap();
        // Слушай задача события, её правка встала бы в очередь раньше этой.
        x.p.apply().await;
        assert_eq!((x.posts(), x.inode(), x.state("cloud").await), (vec![], was, APPLIED), "{state:?}");
    }
    assert_eq!(x.records(), json!({"cloud": record("cloud")}));
}

// B7. Мутации: повтор команды; без перечитывания; потерянный ответ — всегда удача → красный.
#[tokio::test]
async fn publications_unknown_outcome_rereads_once() {
    for (reply, landed) in [(Reply::Lost, true), (Reply::Transport, false)] {
        let x = px().await;
        x.f.rule("proxy", reply);
        let (state, why) = x.put("hello", "cloud", paths(&["/"])).await.unwrap();
        assert_eq!((state == PublicationState::Applied, why.is_none()), (landed, landed));
        assert_eq!((x.posts().len(), x.f.gets(HTTP)), (1, 2), "{landed}");
        // Имя записано: запись, легшая позже, ничьей не останется.
        assert_eq!(x.saved()["owned"], json!(["cloud"]));
        x.f.clear_rules();
        x.applied("cloud").await;
    }
}

// Решение контроллера: отказ, и записи нет — имя не наше; нет ответа — запись могла лечь. Мутации: не убирать;
// убирать и при потере ответа; убирать без чтения (отказ в правке) → красный.
#[tokio::test]
async fn publications_refused_name_is_not_ours() {
    for (reply, ours) in [(Reply::Status("boom"), false), (FAIL, false), (Reply::Transport, true)] {
        let x = px().await;
        x.f.rule("proxy", reply);
        assert_eq!(x.put("hello", "cloud", paths(&["/"])).await.unwrap().0, PublicationState::NotApplied);
        assert_eq!((x.owners("cloud").len(), x.saved()["owned"] == json!(["cloud"])), (1, ours));
        // Запись под этим именем завёл человек.
        let theirs = json!({"upstream": {"proto": "http", "upstream": "192.168.0.1", "port": "2222"}});
        x.f.proxies(|p| p.insert("cloud".into(), theirs.clone()));
        x.f.clear_rules();
        x.f.clear();
        if ours {
            x.applied("cloud").await;
            // Отказ в правке стоящей записи: она по-прежнему наша.
            x.f.proxies(|p| p["cloud"]["upstream"]["port"] = json!("22"));
            x.f.rule("proxy", Reply::Status("boom"));
            x.p.apply().await;
            assert_eq!((x.state("cloud").await, x.saved()["owned"].clone()), (not((PublicationReason::Router, "ndms: boom")), json!(["cloud"])));
        } else {
            x.p.apply().await;
            assert_eq!(x.state("cloud").await, not(FOREIGN));
            assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Err(Refusal::Foreign));
            x.delete("hello", "cloud").await.unwrap();
            assert_eq!((x.posts(), x.records()), (vec![], json!({"cloud": theirs})));
        }
    }
}

// Решение контроллера: команда не ушла — нашей может быть только прежняя запись. Мутации: как потеря ответа;
// имя новое, а чтения нет или запись завёл человек — оставить; имя прежнее, а чтения нет — убрать → красный.
#[tokio::test]
async fn publications_unsent_command_name_is_not_ours() {
    for (owned, read, theirs, left) in [
        (false, true, false, false),
        (false, false, false, false),
        (false, true, true, false),
        (true, true, false, false),
        (true, false, false, true),
    ] {
        let x = px().await;
        let claims = [(l("cloud"), [(m("hello"), paths(&["/"]))].into())].into();
        x.seed(Published { owned: owned.then(|| l("cloud")).into_iter().collect(), claims, panel: None }).await;
        x.w.ndms.close().await.unwrap();
        let i = &x.p.0;
        let mut st = i.st.lock().await;
        let seen = i.see().await;
        if theirs {
            x.f.proxies(|p| drop(p.insert("cloud".into(), record("cloud"))));
        }
        if !read {
            x.f.get_rule(HTTP, FAIL);
        }
        assert_eq!(i.settle(&mut st, None, seen).await, read);
        assert_eq!((x.posts(), st[&l("cloud")].state()), (vec![], PublicationState::NotApplied));
        assert_eq!(x.saved().get("owned").is_some(), left, "{owned} {read} {theirs}");
    }
}

// Запись второго имени человек завёл, пока роутер отвечал на команду первого. Мутации: после отказа не
// перечитывать; прочитанное ко второму имени не применять; роутер замолчал — команды дальше → красный.
#[tokio::test]
async fn publications_settle_looks_before_every_command() {
    for (reply, read) in [(Reply::Transport, true), (Reply::Status("boom"), true), (Reply::Status("boom"), false)] {
        let x = px().await;
        x.f.ndns(None);
        for n in ["a", "b"] {
            assert_eq!(x.put("hello", n, paths(&["/"])).await, Ok(not(NO_KEENDNS)));
        }
        x.f.ndns(Some(("h", "keenetic.pro")));
        let i = &x.p.0;
        let mut st = i.st.lock().await;
        let seen = i.see().await;
        let theirs = json!({"upstream": {"proto": "http", "upstream": "192.168.0.1", "port": "2222"}, "auth": true});
        x.f.proxies(|p| drop(p.insert("b".into(), theirs.clone())));
        x.f.rule("\"a\"", reply);
        if !read {
            x.f.get_rule(HTTP, FAIL);
        }
        assert_eq!(i.settle(&mut st, None, seen).await, read);
        assert_eq!((x.posts(), x.records()), (vec![publish("a")], json!({"b": theirs})));
        assert!(!x.saved()["owned"].to_string().contains("\"b\""));
        let why = st[&l("b")].why.as_ref().unwrap();
        assert!(if read { *why == FOREIGN.into() } else { why.code == "router" && why.message.contains("500") }, "{why:?}");
    }
}

// Мутация: сводить все имена на каждой заявке → красный.
#[tokio::test]
async fn publications_claim_settles_only_its_name() {
    let x = px().await;
    x.f.ndns(None);
    for (who, n) in [("hello", "a"), ("other", "b")] {
        assert_eq!(x.put(who, n, paths(&["/"])).await, Ok(not(NO_KEENDNS)));
    }
    x.f.ndns(Some(("h", "keenetic.pro")));
    assert_eq!(x.put("other", "b", paths(&["/"])).await, Ok(APPLIED));
    assert_eq!((x.posts(), x.records()), (vec![publish("b")], json!({"b": record("b")})));
}
