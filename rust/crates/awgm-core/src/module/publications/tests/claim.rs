//! Тесты заявок на имя и их применения.

use super::*;

// B4, B5. Мутации: пустой раздел пишется; без `deny_unknown_fields`; `owned` без `default` → красный.
#[test]
fn publications_core_json_form() {
    let body = json!({"owned": ["cloud"], "claims": {"cloud": {"hello": [{"pathPrefix": "/a", "target": {"unix": "x.sock"}}]}}});
    let c: CoreData = serde_json::from_value(json!({"schema": 1, "publications": body})).unwrap();
    assert_eq!(c.publications.claims[&l("cloud")][&m("hello")], [to("/a", Target::Unix("x.sock".into()))]);
    assert_eq!(serde_json::to_value(&c).unwrap()["publications"], body);
    assert_eq!(serde_json::to_value(CoreData::default()).unwrap().get("publications"), None);
    let part = |v: Value| serde_json::from_value::<CoreData>(json!({"schema": 1, "publications": v}));
    assert_eq!(serde_json::to_value(part(json!({"owned": ["a"]})).unwrap()).unwrap()["publications"], json!({"owned": ["a"]}));
    assert!(part(json!({"claims": {}})).is_ok());
    for bad in [json!({"own": []}), json!({"owned": ["Admin"]}), json!({"claims": {"a.b": {}}})] {
        assert!(part(bad.clone()).is_err(), "{bad}");
    }
}

// B1, B4. Мутация: `owned` после команды → красный.
#[tokio::test]
async fn publications_claim_writes_owned_before_record() {
    let x = px().await;
    x.f.rule("proxy", Reply::Delay(Duration::from_secs(60), Box::new(Reply::Ok)));
    let p = x.p.clone();
    let claim = tokio::spawn(async move { p.claim(&granted(), &m("hello"), l("cloud"), paths(&["/a"])).await });
    x.until_post().await;
    // Роутер ещё не ответил.
    assert_eq!(x.posts(), [publish("cloud")]);
    let claims = json!({"cloud": {"hello": [{"pathPrefix": "/a", "target": {"port": 8080}}]}});
    assert_eq!(x.saved(), json!({"owned": ["cloud"], "claims": claims}));
    assert!(!claim.is_finished());
}

// Review Focus 1. Мутации: «переиспользовать» совместимую запись; сведение не смотрит `owned`; отзыв снимает и
// имя не из `owned` → красный.
#[tokio::test]
async fn publications_foreign_record_untouched() {
    let x = px().await;
    let theirs = json!({"cloud": record("cloud"), "nas": {"upstream": {"proto": "http", "upstream": "192.168.0.1", "port": "2222"}, "auth": true}});
    // Заявка раньше чужой записи: KeenDNS ещё не настроен.
    x.f.ndns(None);
    assert_eq!(x.put("hello", "nas", paths(&["/"])).await, Ok(not(NO_KEENDNS)));
    x.f.ndns(Some(("h", "keenetic.pro")));
    x.f.proxies(|p| *p = theirs.as_object().unwrap().clone());
    assert_eq!(x.put("hello", "cloud", paths(&["/"])).await, Err(Refusal::Foreign));
    let o = x.p.apply().await;
    assert_eq!(o.items.iter().map(|i| (i.name.as_str(), i.reason.as_deref())).collect::<Vec<_>>(), [("nas", Some(FOREIGN))]);
    assert_eq!(o.foreign.len(), 2);
    assert_eq!(x.p.unpublish(&l("cloud")).await, Ok(false));
    x.delete("hello", "nas").await.unwrap();
    x.f.proxies(|p| p.remove("nas"));
    assert_eq!(x.put("hello", "nas", paths(&["/"])).await, Ok(APPLIED));
    x.f.proxies(|p| p.insert("nas2".into(), theirs["nas"].clone()));
    x.p.purge(None).await.unwrap();
    assert_eq!(x.posts(), [publish("nas"), httpproxy::unpublish(&l("nas"))]);
    assert_eq!(x.records(), json!({"cloud": theirs["cloud"], "nas2": theirs["nas"]}));
    assert_eq!(x.saved(), Value::Null);
}

// B6. Мутация: не сравнивать поля → красный.
#[tokio::test]
async fn publications_own_drift_restored() {
    let x = px().await;
    x.cloud(&["/"]).await;
    x.f.proxies(|p| {
        p["cloud"]["auth"] = json!(true);
        p["cloud"]["upstream"]["port"] = json!("22");
        p["cloud"]["comment"] = json!("человека");
    });
    x.f.clear();
    assert_eq!(x.state("cloud").await, not(DRIFTED));
    assert_eq!(x.posts(), Vec::<Value>::new());
    x.applied("cloud").await;
    assert_eq!(x.posts(), [publish("cloud")]);
    let mut want = record("cloud");
    want["comment"] = json!("человека");
    assert_eq!(x.records()["cloud"], want);
    // Лишнее поле человека — не повод для команды.
    x.applied("cloud").await;
    assert_eq!(x.posts().len(), 1);
    // Запись удалена человеком — возвращается.
    x.f.proxies(|p| p.clear());
    x.applied("cloud").await;
    assert_eq!((x.posts().len(), x.records()), (2, json!({"cloud": record("cloud")})));
}

// B6. Мутации: убрать имя из `owned` до ответа; на старте не снимать → красный.
#[tokio::test]
async fn publications_ownerless_name_removed_after_confirm() {
    let x = px().await;
    x.seed(Published { owned: [l("cloud")].into(), claims: BTreeMap::new() }).await;
    x.f.proxies(|p| drop(p.insert("cloud".into(), record("cloud"))));
    for (reply, left) in [(Some(Reply::Status("boom")), true), (Some(Reply::Transport), true), (None, false)] {
        x.f.clear();
        x.f.clear_rules();
        if let Some(r) = reply {
            x.f.rule("proxy", r);
        }
        x.p.start(true).await.unwrap();
        assert_eq!(x.posts(), [httpproxy::unpublish(&l("cloud"))]);
        assert_eq!(x.saved(), if left { json!({"owned": ["cloud"]}) } else { Value::Null });
        assert_eq!(x.p.overview().await.items.iter().map(|i| i.reason.as_deref()).collect::<Vec<_>>(), if left { vec![Some(OWNERLESS)] } else { vec![] });
    }
    assert_eq!(x.records(), json!({}));
}

// B3. Мутации: сравнивать только равенство; одна сторона вложенности; без границы сегмента; сверять и со своими
// → красный.
#[tokio::test]
async fn publications_conflicts_b3() {
    let x = px().await;
    x.cloud(&["/a/b"]).await;
    assert_eq!(x.put("hello", "root", paths(&["/"])).await, Ok(APPLIED));
    x.f.clear();
    let was = x.saved();
    for path in ["/a/b", "/a", "/a/b/c", "/"] {
        assert_eq!(x.put("other", "cloud", paths(&["/z", path])).await, Err(Refusal::Held(m("hello"))), "{path}");
    }
    assert_eq!(x.put("other", "root", paths(&["/x"])).await, Err(Refusal::Held(m("hello"))));
    assert_eq!((x.saved(), x.posts()), (was, vec![]));
    assert_eq!(x.put("other", "cloud", paths(&["/a/bc", "/c"])).await, Ok(APPLIED));
    // Свои — вложенные друг в друга, набор заменяется целиком.
    x.cloud(&["/a/b", "/a/b/x", "/d"]).await;
    let c = x.w.store.get().publications.claims[&l("cloud")].clone();
    assert_eq!(c, [(m("hello"), paths(&["/a/b", "/a/b/x", "/d"])), (m("other"), paths(&["/a/bc", "/c"]))].into());
    assert_eq!(x.posts(), Vec::<Value>::new());
}

// B3, B5. Мутации: команда всегда; событие всегда; заявка пишется с отметкой времени — файл новый → красный.
#[tokio::test]
async fn publications_repeat_put_no_write_no_command() {
    let mut x = px().await;
    x.cloud(&["/a", "/b"]).await;
    let (events, told) = x.events();
    assert_eq!(events, [("hello".to_owned(), "cloud".to_owned(), PublicationState::Applied)]);
    // Заявка и смена состояния. Мутация: запись `owned` — ещё одна → красный.
    assert_eq!(told, 2);
    x.f.clear();
    let was = x.inode();
    x.cloud(&["/a", "/b"]).await;
    x.p.apply().await;
    assert_eq!((x.posts(), x.inode(), x.events()), (vec![], was, (vec![], 0)));
}

// B8. Мутации: отказать в заявке, пока применить нельзя; причина потеряна; команда при занятом входе или без
// KeenDNS → красный.
#[tokio::test]
async fn publications_not_applied_keeps_claim_b8() {
    let mut x = px().await;
    for case in ["keendns", "ndms", "вход"] {
        x.f.clear();
        let name = l(if case == "ndms" { "b" } else if case == "вход" { "c" } else { "a" });
        let mut busy = None;
        match case {
            "keendns" => x.f.ndns(None),
            "ndms" => x.f.rule("proxy", Reply::Status("boom")),
            _ => {
                // Адрес свободен, только пока действующих имён нет.
                let addr = x.p.0.ingress.local_addr().unwrap();
                x.p.purge(None).await.unwrap();
                x.f.clear();
                busy = Some(soon(bind(addr)).await);
            }
        }
        x.events();
        let (state, why) = x.put("hello", name.as_str(), paths(&["/"])).await.unwrap();
        assert_eq!(state, PublicationState::NotApplied, "{case}");
        let (want, posts) = match case {
            "keendns" => (NO_KEENDNS, 0),
            "ndms" => ("boom", 1),
            _ => ("порт входа занят", 0),
        };
        assert!(why.as_deref().is_some_and(|w| w.contains(want)), "{case}: {why:?}");
        assert_eq!((x.owners(name.as_str()), x.posts().len()), (vec!["hello".to_owned()], posts), "{case}");
        assert_eq!(x.state(name.as_str()).await, (state, why), "{case}");
        assert_eq!(x.events().0, [("hello".to_owned(), name.to_string(), PublicationState::NotApplied)]);
        drop(busy);
        x.f.clear_rules();
        x.f.ndns(Some(("h", "keenetic.pro")));
        // Причина ушла, но сведения ещё не было. Мутация: `look` верит записи, а не входу → красный.
        if case == "keendns" {
            x.f.proxies(|p| drop(p.insert("a".into(), record("a"))));
            assert_eq!(x.state("a").await, not(FOREIGN));
            x.f.proxies(|p| p.clear());
            assert_eq!(x.state("a").await, not(UNCHECKED));
        }
        x.applied(name.as_str()).await;
        assert_eq!(x.records()[name.as_str()], record(name.as_str()));
        assert_eq!(x.events().0.last().unwrap().2, PublicationState::Applied);
    }
}

/// Занять адрес, как только он свободен.
async fn bind(addr: std::net::SocketAddr) -> TcpListener {
    loop {
        if let Ok(l) = TcpListener::bind(addr) {
            return l;
        }
        tokio::task::yield_now().await;
    }
}

// B10. Мутации: не проверять; смотреть только первую цель; pid модуля не передан; порт входа не отсечён; ошибка
// чтения `/proc` — «не слушают» → красный.
#[tokio::test]
async fn publications_port_target_of_foreign_process_409() {
    let x = px().await;
    process(&x.w.proc, 50, 50, &[200]);
    process(&x.w.proc, 42, GROUP, &[100]);
    socket(&x.w.proc, "tcp", 79, "0A", 200);
    socket(&x.w.proc, "tcp", 2053, "0A", 100);
    let port = |path: &str, n: u16| to(path, Target::Port(NonZeroU16::new(n).unwrap()));
    assert_eq!(x.put("hello", "cloud", vec![port("/a", 2053), port("/b", 79)]).await, Err(Refusal::Listening));
    assert_eq!((x.posts(), x.w.store.get().publications.is_empty()), (vec![], true));
    // Порт самого входа: до первого пути его никто не слушает.
    assert_eq!(x.put("hello", "cloud", vec![port("/", 9009)]).await, Err(Refusal::Listening));
    assert_eq!((x.posts(), x.w.store.get().publications.is_empty()), (vec![], true));
    assert_eq!(x.put("hello", "cloud", vec![port("/a", 2053), port("/b", 2054)]).await, Ok(APPLIED));
    std::fs::remove_file(x.w.proc.join("net/tcp")).unwrap();
    assert!(matches!(x.put("hello", "x", vec![port("/", 2054)]).await, Err(Refusal::Internal(_))));
}

// Мутации: таблица из всех заявок; имя после отказа роутера остаётся у входа; имя KeenDNS как есть, без нижнего
// регистра; пути второго владельца не доходят до входа → красный.
#[tokio::test]
async fn publications_table_only_applied() {
    let x = px().await;
    x.f.ndns(Some(("H", "Keenetic.pro")));
    let (a, b) = (target("a").await, target("b").await);
    assert_eq!(x.put("hello", "cloud", vec![to("/a", a.clone())]).await, Ok(APPLIED));
    assert_eq!(x.p.list(None).await[0].1.fqdn.as_deref(), Some("cloud.H.Keenetic.pro"));
    x.f.rule("\"drop\"", Reply::Status("boom"));
    assert_eq!(x.put("hello", "drop", vec![to("/", a)]).await.unwrap().0, PublicationState::NotApplied);
    assert_eq!(x.get("drop.h.keenetic.pro", "/").await, "404");
    assert_eq!(x.put("other", "cloud", vec![to("/b", b)]).await, Ok(APPLIED));
    for (host, path, want) in [(CLOUD, "/a", "a"), (CLOUD, "/b/x", "b"), (CLOUD, "/", "404"), ("drop.h.keenetic.pro", "/", "404")] {
        assert_eq!(x.get(host, path).await, want, "{host} {path}");
    }
    x.f.clear_rules();
    x.applied("drop").await;
    assert_eq!(x.get("drop.h.keenetic.pro", "/").await, "a");
    // KeenDNS сменил имя: до сведения вход знает прежнее. Мутация: `look` не сверяет имя → красный.
    x.f.ndns(Some(("n", "keenetic.pro")));
    assert_eq!(x.state("cloud").await, not(UNCHECKED));
    x.applied("cloud").await;
    assert_eq!((x.get("cloud.n.keenetic.pro", "/a").await, x.get(CLOUD, "/a").await), ("a".into(), "404".into()));
    // KeenDNS выключен: имён нет, вход закрыт.
    x.f.ndns(None);
    x.p.apply().await;
    assert_eq!(x.p.0.ingress.local_addr(), None);
}

// B10: сокет — в рабочем каталоге своего модуля. Мутация: путь без каталога модуля → красный.
#[tokio::test]
async fn publications_unix_target_in_run_dir() {
    let mut x = px().await;
    let mut i = crate::module::test_module(&x.d, "app", "exec sleep 1000");
    i.manifest = Arc::new(awgm_proto::manifest::Manifest { capabilities: manifest(&["publications"]).capabilities, ..(*i.manifest).clone() });
    let run = x.d.join("run");
    let paths = crate::module::Paths { run: run.clone(), data: x.d.join("data"), fetch: x.d.join("awgm-fetch") };
    let ms = crate::module::spawn(crate::module::Registry::of(vec![i]), paths, x.w.bus.clone(), None, crate::module::Boot::Run);
    ms.ready(&m("app"), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
    x.p = crate::testutil::publications(&x.w, ms.clone());
    let s = tokio::net::UnixListener::bind(run.join("mod-app/x.sock")).unwrap();
    tokio::spawn(async move {
        let (mut c, _) = s.accept().await.unwrap();
        head(&mut c).await;
        c.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nunix").await.unwrap();
    });
    assert_eq!(x.put("app", "cloud", vec![to("/", Target::Unix("x.sock".into()))]).await, Ok(APPLIED));
    assert_eq!(x.get(CLOUD, "/").await, "unix");
    ms.shutdown().await;
}
