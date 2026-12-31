//! Тесты пробы стороннего архива.

use super::*;

pub(super) const URL: &str = "https://h/p/a.tar.zst?key=SECRET#frag";

/// Манифест стороннего модуля своей версии.
pub(super) fn third(m: &mut Manifest, v: &str) {
    (m.version, m.contract, m.author) = (v.into(), Some(awgm_proto::CONTRACT), Some("Автор".into()));
    m.exclusive = None;
}

pub(super) fn sha(c: char) -> String {
    c.to_string().repeat(64)
}

/// Архив `n` версии `v` и удачный запуск помощника за ним: sha256 — 64 знака `c`.
pub(super) fn third_archive(d: &Path, n: &str, v: &str, c: char) -> String {
    tree(d, n, |m| third(m, v));
    format!("cp -r \"$D/tree/{n}\" \"$dir\"\necho \"download 70 70\"; echo verify; echo \"unpack 900 900\"\necho \"done {} 70 900\"", sha(c))
}

/// Установленный сторонний `x-foo` версии `v` из архива `URL` с sha256 из знаков `c`.
pub(super) fn third_own(d: &Path, v: &str, body: &str, c: char) -> Found {
    let i = put_at(d, "x-foo", v, body, |m| third(m, v));
    disk::write_origin(&i.dir, &disk::Origin { url: Some(URL.into()), sha256: sha(c) }).unwrap();
    Found::Ok(i)
}

// Q13, В5. Мутации: `adopt` в `probe` → модуль в списке; пределы или `sha256` в запросе другие;
// поле ответа потеряно — красный.
#[tokio::test]
async fn probe_unpacks_without_starting_q13() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    tree(&x.d, "x-foo", |m| {
        third(m, "0.4.1");
        m.capabilities = vec![awgm_proto::manifest::Capability::NdmsWrite];
        m.public = vec!["/api/m/x-foo/sub".into()];
        (m.reads, m.shares) = (vec!["firc.groups".into()], vec!["x-foo.items".into()]);
        m.exclusive = Some(Decl { group: "routing".into(), locks: vec![] });
    });
    let panel = x.w.bus.subscribe(SubKind::Panel);
    assert_eq!(x.call("POST", "/api/modules/probe", &json!({"url": URL}).to_string()).await, (202, Value::Null));
    assert_eq!(x.catalog().await["operation"], json!({"id": x.inst.view().id, "name": null, "kind": "probe", "cancellable": false, "steps": []}));
    let mut steps = Vec::new();
    loop {
        match &*x.tap.recv().await.unwrap() {
            Event::Stream { data, .. } => steps.push(json!([data["name"], data["step"], data["done"]])),
            Event::Core(e @ CoreEvent::ModuleChanged { .. }) => panic!("{e:?}"),
            e if *e == changed("finished") => break,
            _ => {}
        }
    }
    assert_eq!(steps, [json!([null, "download", 70]), json!([null, "verify", 0]), json!([null, "unpack", 900])]);
    let c = x.catalog().await;
    let want = json!({"name": "x-foo", "author": "Автор", "version": "0.4.1", "title": {"ru": "П", "en": "H"}, "source": "https://h/p/a.tar.zst",
        "sha256": sha('a'), "capabilities": ["ndms.write"], "public": ["/api/m/x-foo/sub"], "reads": ["firc.groups"], "shares": ["x-foo.items"], "exclusive": {"group": "routing", "locks": []},
        "requires": {"modules": [], "kmod": false}, "missing": [], "size": 70, "unpackedSize": 900, "diskBytes": 900, "same": false});
    assert_eq!((&c["pending"], &c["probeError"], &c["operation"]), (&want, &Value::Null, &Value::Null));
    assert_eq!((x.ls("mods"), x.ls("mods/.staging")), (vec![".staging".to_owned()], vec!["tree".to_owned()]));
    assert_eq!(x.call("GET", "/api/modules", "").await.1, json!([]));
    let staging = x.d.join("mods/.staging");
    assert_eq!(x.reqs(), [json!({"source": {"url": URL}, "archive": staging.join("archive"), "dir": staging.join("tree"), "maxArchive": 64 << 20, "maxUnpacked": 128 << 20})]);
    assert_eq!(std::fs::read_to_string(x.d.join("argv")).unwrap(), "module\n");
    drop(panel);
    x.fin().await;
}

// В4. Мутации: `Pending.url` в ответе как есть; `shown` режет только `#` → красный.
#[tokio::test]
async fn probe_url_query_never_shown_v4() {
    let mut x = ix(|_| Vec::new()).await;
    let mut said = Vec::new();
    let got = third_archive(&x.d, "x-foo", "0.4.1", 'a');
    let _panel = x.w.bus.subscribe(SubKind::Panel);
    // Отказ загрузки, затем удача: на каждом шаге — всё, что отдаёт ручка.
    for sh in ["echo 'h: http status 404' >&2; exit 10", "cp -r \"$D/tree\" \"$dir\"", got.as_str()] {
        x.fetch(sh);
        x.inst.probe(URL).await.unwrap();
        said.push(x.catalog().await.to_string());
        while !said.last().unwrap().contains("\"finished\"") {
            let e = x.tap.recv().await.unwrap();
            said.push(format!("{e:?}"));
        }
        said.push(x.catalog().await.to_string());
    }
    assert!(said.last().unwrap().contains("https://h/p/a.tar.zst"));
    assert_eq!(x.confirm("x-foo", 'a').await, None);
    assert_eq!(x.origin(), json!({"url": URL, "sha256": sha('a')}));
    // Обновление по сохранённой ссылке.
    assert_eq!(x.install("x-foo").await, None);
    assert_eq!(x.reqs().last().unwrap()["source"], json!({"url": URL}));
    said.extend([x.catalog().await.to_string(), x.call("GET", "/api/modules", "").await.1.to_string()]);
    // Негодное тело и негодная ссылка с ключом.
    for b in [r#""https://h/?key=SECRET""#, r#"{"url": {"SECRET": 1}}"#, r#"{"url": "http://h/?key=SECRET"}"#, r#"{"url": "https://h/", "SECRET": 1}"#] {
        let (s, v) = x.call("POST", "/api/modules/probe", b).await;
        assert_eq!((s, &v["code"]), (400, &json!("invalid_body")), "{v}");
        said.push(v.to_string());
    }
    said.extend(crate::log::take_lines());
    said.push(std::fs::read_to_string(x.d.join("argv")).unwrap());
    while let Ok(e) = x.tap.try_recv() {
        said.push(format!("{e:?}"));
    }
    for s in said {
        assert!(!s.contains("SECRET"), "{s}");
    }
    x.fin().await;
}

// Q11, Q14, П17. Мутации: имя не сверяется; `compatible` не смотрится; `Foreign` — порча; свой
// `origin.json` принят; `.staging` остаётся после отказа; текст из манифеста как есть → красный.
#[tokio::test]
async fn probe_refuses_catalog_name_bad_contract_own_origin() {
    let mut x = ix(|_| Vec::new()).await;
    const WRONG: &str = "нужна версия компонента для контракта 1";
    // Что из манифеста прочитано: имя и название, одно имя или ничего.
    let both = |n: &str| json!({"name": n, "title": {"ru": "П", "en": "H"}});
    let (foo, nameless) = (both("x-foo"), json!({}));
    type Case<'a> = (Code, &'static str, &'a Value, fn(&Path));
    let cases: [Case; 9] = [
        (Code::BadArchive, "компоненту нужен модуль ядра роутера: это не поддерживается", &foo, |d| tree(d, "x-foo", |m| {
            third(m, "0.4.1");
            m.requires.kmod = true;
        })),
        (Code::BadArchive, "bin = ", &nameless, |d| tree(d, "x-foo", |m| {
            third(m, "0.4.1");
            m.bin = "a\nE \u{202e}".into();
        })),
        (Code::BadArchive, "имя aa", &both("aa"), |d| tree(d, "x-foo", |m| m.name = name("aa"))),
        (Code::VersionMismatch, WRONG, &foo, |d| tree(d, "x-foo", |m| {
            third(m, "0.4.1");
            (m.contract, m.bin) = (Some(2), "нет".into());
        })),
        // Форма чужого контракта неизвестна.
        (Code::VersionMismatch, WRONG, &json!({"name": "x-foo"}), |d| std::fs::write(d.join("tree/x-foo/manifest.json"), r#"{"name": "x-foo", "contract": 2, "colour": "red"}"#).unwrap()),
        (Code::BadArchive, "origin.json", &foo, |d| std::fs::write(d.join("tree/x-foo/origin.json"), "{}").unwrap()),
        (Code::BadArchive, "\\nE \\u{202e}", &nameless, |d| std::fs::write(d.join("tree/x-foo/manifest.json"), "{\"name\": \"x-foo\", \"\\nE \u{202e}\": 1}").unwrap()),
        // Текст из манифеста длины отказа не задаёт.
        (Code::BadArchive, "unknown field", &nameless, |d| std::fs::write(d.join("tree/x-foo/manifest.json"), format!("{{\"name\": \"x-foo\", \"{}\": 1}}", "a".repeat(60_000))).unwrap()),
        (Code::BadArchive, "больше 65536 байт", &nameless, |d| std::fs::write(d.join("tree/x-foo/manifest.json"), " ".repeat(70_000)).unwrap()),
    ];
    let good = third_archive(&x.d, "x-foo", "0.4.1", 'a');
    x.fetch(&good);
    for (i, (code, why, who, spoil)) in cases.into_iter().enumerate() {
        spoil(&x.d);
        let e = x.probe(URL).await.unwrap();
        std::fs::remove_dir_all(x.d.join("tree")).unwrap();
        third_archive(&x.d, "x-foo", "0.4.1", 'a');
        assert!(e.code == code && e.message.contains(why) && e.message.len() <= STDERR_LINE_MAX, "{i}: {e:?}");
        assert!(!e.message.contains(['\n', '\u{202e}']), "{i}: {e:?}");
        assert_eq!((x.pending(), x.ls("mods"), x.inst.view().errors.len()), (None, vec![], 0), "{i}");
        let mut want = json!({"kind": "probe", "code": code, "message": e.message});
        want.as_object_mut().unwrap().extend(who.as_object().unwrap().clone());
        assert_eq!(x.catalog().await["probeError"], want, "{i}");
        assert!(matches!(&crate::log::take_lines()[..], [l] if l.starts_with("E сторонний модуль: ")), "{i}");
    }
    // Следующий `probe` прежний отказ стирает; строки `done` нет — отказ.
    assert_eq!(x.probe(URL).await, None);
    x.fetch("cp -r \"$D/tree/x-foo\" \"$dir\"");
    let e = x.probe(URL).await.unwrap();
    assert!(e.code == Code::Internal && x.pending().is_none() && x.ls("mods").is_empty(), "{e:?}");
    x.fin().await;
}

// Мутации: снять любую из проверок ссылки → своя строка красная.
#[tokio::test]
async fn probe_url_rules() {
    let x = ix(|_| Vec::new()).await;
    let long = format!("https://h/{}", "a".repeat(fetch::URL_MAX));
    for u in ["", "http://h/a", "ftp://h/a", "https://", "https:///a", "https://?a", "https://user:p@h/a", "https://u@h", "https://h\\@good/a", " https://h/a", "https://h/a\u{202e}", "https://h/a?key=ключ", "https://h/a b", "file://h/a", &long] {
        assert_eq!(x.inst.probe(u).await, Err(Refused::BadUrl), "{u}");
        let why = "ссылка на архив: нужен адрес https:// без имени и пароля, латиницей, до 2048 символов";
        assert_eq!(x.call("POST", "/api/modules/probe", &json!({"url": u}).to_string()).await, (400, json!({"code": "invalid_body", "message": why})), "{u}");
    }
    assert_eq!(url_ok("file:///a"), cfg!(feature = "dev"));
    assert!(x.inst.view().operation.is_none() && x.reqs().is_empty() && !x.has("mods"));
    // `@` вне узла — не имя с паролем.
    assert!(url_ok("https://h:8443/@scope/a?u=x@y"));
    x.fin().await;
}

// В2, B27. Мутации: прежнее не удаляется → «остаток» или отказ; отмена не стирает файлы; отмена
// считается операцией → `probe` после неё не занят — красный.
#[tokio::test]
async fn probe_replaces_pending_and_cancel_removes_v2() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        Vec::new()
    })
    .await;
    let first = third_archive(&x.d, "x-foo", "0.4.1", 'a');
    let second = format!("ls -A \"$D/mods/.staging\" >> \"$D/log\"\n{}", third_archive(&x.d, "x-bar", "2.0", 'b'));
    x.fetch(&first);
    assert_eq!(x.probe(URL).await, None);
    assert_eq!(x.pending(), Some(("x-foo".into(), "0.4.1".into())));
    x.fetch(&second);
    assert_eq!(x.probe(URL).await, None);
    assert_eq!((x.pending(), x.log()), (Some(("x-bar".into(), "2.0".into())), vec![]));
    // Модуль каталога ставится, показанное ждёт.
    x.fetch(GOT);
    assert_eq!(x.install("aa").await, None);
    x.fresh("aa");
    assert!(x.pending().is_some() && x.has("mods/.staging/tree/manifest.json"));
    assert_eq!(x.call("DELETE", "/api/modules/pending", "").await, (204, Value::Null));
    assert_eq!((x.pending(), x.inst.confirm(&sha('b'), None).await), (None, Err(Refused::NotFound)));
    // Следующая операция той же очереди: отмена исполнена раньше неё.
    assert_eq!((x.install("aa").await, x.has("mods/.staging")), (None, false));
    // Нечего отменять — тоже 204. Отмена не задевает `probe`, принятый следом за ней.
    assert_eq!(x.call("DELETE", "/api/modules/pending", "").await.0, 204);
    x.fetch(&first);
    assert_eq!(x.probe(URL).await, None);
    x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{second}"));
    x.inst.cancel().await;
    x.inst.probe(URL).await.unwrap();
    x.line("at").await;
    assert_eq!((x.inst.view().operation, x.inst.probe(URL).await), (Some((None, "probe")), Err(Refused::Busy)));
    x.gate();
    x.finished().await;
    assert!(x.pending().is_some() && x.has("mods/.staging/tree/manifest.json"));
    // Перезапуск ядра.
    disk::sweep(&x.d.join("mods"));
    assert_eq!(x.ls("mods"), ["aa"]);
    x.fin().await;
}

// В2: место смотрится и до удаления неподтверждённого, и после. Мутации: отказать сразу → 409;
// не мерить заново → срез: прежний процесс снят до скачивания; удалять всегда → `pending`
// пропал при достатке; `pending` остаётся в `View` — красный.
#[tokio::test]
async fn catalog_install_drops_pending_when_short_v2() {
    let need = 16 + disk::SPACE_RESERVE;
    // Во втором случае хватило бы и среза.
    for (staged, after) in [(5, need), (need - 1, need), (5, 5), (need, need)] {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            own(d, "aa", OLD)
        })
        .await;
        x.running_holder("aa").await;
        x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
        assert_eq!(x.probe(URL).await, None);
        for (f, n) in [("space.staged", staged), ("space", after)] {
            std::fs::write(x.d.join(f), n.to_string()).unwrap();
        }
        x.fetch(GOT);
        x.inst.install("aa").await.unwrap();
        let e = x.done("aa").await;
        assert_eq!(e.map(|e| e.code), (after < need).then_some(Code::NoSpace));
        let kept = staged == need;
        assert_eq!((x.pending().is_some(), x.has("mods/.staging/tree")), (kept, kept));
        if after == need {
            x.fresh("aa");
            assert_eq!(x.log(), ["TERM: новый есть"]);
        } else {
            assert!(x.m.pid("aa").is_some() && x.fetched() == [".staging"]);
        }
        x.fin().await;
    }
}

// В3. По своей ссылке отказ — у модуля, по новой — в `probe_error`, даже если имя в архиве то же. Мутации:
// наоборот; модуль занят до скачивания → pid другой — красный.
#[tokio::test]
async fn probe_enospc_keeps_running_version_v3() {
    let mut x = ix(|d| vec![third_own(d, "0.4.1", RUN, 'a')]).await;
    x.line("mods/x-foo/current/up").await;
    let (pid, files) = (x.m.pid("x-foo"), x.ls("mods/x-foo/0.4.1"));
    x.fetch("mkdir \"$dir\"; : > \"$dir/x\"; echo 'файл компонента: нет места' >&2; exit 13");
    assert_eq!(x.install("x-foo").await.map(|e| e.code), Some(Code::NoSpace));
    assert_eq!(x.kinds().await, json!({"x-foo": "install"}));
    let intact = |x: &Ix| {
        assert_eq!((x.m.pid("x-foo"), alive(pid.unwrap()), x.ls("mods/x-foo/0.4.1"), x.ls("mods")), (pid, true, files.clone(), vec!["x-foo".to_owned()]));
        assert!(x.pending().is_none());
    };
    intact(&x);
    assert_eq!(x.inst.view().probe_error, None);
    x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
    tree(&x.d, "x-foo", |m| {
        third(m, "0.5");
        m.contract = Some(2);
    });
    assert_eq!(x.probe("https://new/a").await.map(|e| e.code), Some(Code::VersionMismatch));
    assert_eq!(x.kinds().await, json!({"x-foo": "install"}), "прежний отказ — на месте");
    assert_eq!(x.code("x-foo"), Some(Code::NoSpace));
    intact(&x);
    // Удача прежний отказ стирает.
    third_archive(&x.d, "x-foo", "0.5", 'b');
    assert_eq!((x.probe("https://new/a?key=SECRET").await, x.code("x-foo")), (None, None));
    // Ссылка другая: видно, чей модуль заменят. Мутация: прежняя ссылка как есть или нынешняя → красный.
    let p = x.catalog().await["pending"].clone();
    assert_eq!((&p["source"], &p["installedSource"]), (&json!("https://new/a"), &json!("https://h/p/a.tar.zst")));
    x.fin().await;
}

// Отмена снимает идущую загрузку: чужой сервер по байту в секунду держал бы все операции до
// `FETCH_BOUND`. Мутации: ответить, не дождавшись; не снимать → отказ по сроку; отмену
// записать отказом → красный.
#[tokio::test(start_paused = true)]
async fn cancel_stops_probe() {
    let h = hold();
    let mut x = ix(|d| vec![third_own(d, "0.4.1", "exit 0", 'a')]).await;
    for own in [false, true] {
        x.fetch("mkdir \"$dir\"; echo $$ > \"$D/at\"; exec sleep 100000");
        if own { x.inst.install("x-foo").await.unwrap() } else { x.inst.probe(URL).await.unwrap() }
        let pid = x.line("at").await.parse().unwrap();
        assert_eq!(x.call("DELETE", "/api/modules/pending", "").await, (204, Value::Null));
        let v = x.inst.view();
        assert_eq!((alive(pid), v.operation, v.probe_error, v.errors.len(), x.has("mods/.staging")), (false, None, None, 0, false));
        assert!(!crate::log::take_lines().iter().any(|l| l.starts_with("E ")));
    }
    // Операции снова принимаются.
    x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
    while x.tap.try_recv().is_ok() {}
    assert_eq!((x.probe(URL).await, x.pending().is_some()), (None, true));
    drop(h);
    x.fin().await;
}

// Отмена застала разбор скачанного. Мутация: не смотреть отмену после загрузки → `pending`, красный.
#[tokio::test]
async fn cancel_after_download_shows_nothing() {
    let x = ix(|_| Vec::new()).await;
    // Разбор ждёт манифест, пока его не напишут.
    let got = third_archive(&x.d, "x-foo", "0.4.1", 'a');
    x.fetch(&format!("{got}\nrm \"$dir/manifest.json\"; mkfifo \"$dir/manifest.json\"; echo x > \"$D/at\""));
    x.inst.probe(URL).await.unwrap();
    x.line("at").await;
    let mf = x.d.join("mods/.staging/tree/manifest.json");
    let mut w = spawn_blocking(move || File::options().write(true).open(mf).unwrap()).await.unwrap();
    {
        let c = x.inst.cancel();
        tokio::pin!(c);
        assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(c.as_mut().poll(cx).is_pending())).await);
        std::io::Write::write_all(&mut w, &std::fs::read(x.d.join("tree/x-foo/manifest.json")).unwrap()).unwrap();
        drop(w);
        c.await;
    }
    assert_eq!((x.pending(), x.inst.view().operation, x.has("mods/.staging")), (None, None, false));
    x.fin().await;
}

// «Скрыть» стирает только отказ, `DELETE pending` — и его; панели узнают об этом, а пустой запрос молчит.
// Мутации: `dismiss` стирает `pending` или снимает загрузку; `cancel` без `dismiss`; без инвалидации;
// инвалидация всегда → красный.
#[tokio::test]
async fn dismiss_forgets_only_the_failure() {
    let mut x = ix(|_| Vec::new()).await;
    let (bad, good) = ("echo 'нет ответа' >&2; exit 10", third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    const HIDE: &str = "/api/modules/probe-error";
    for path in [HIDE, "/api/modules/pending"] {
        x.fetch(bad);
        assert!(x.probe(URL).await.is_some());
        while x.tap.try_recv().is_ok() {}
        for told in [1, 0] {
            assert_eq!(x.call("DELETE", path, "").await, (204, Value::Null));
            assert_eq!((x.catalog().await["probeError"].clone(), std::iter::from_fn(|| x.tap.try_recv().ok()).count()), (Value::Null, told), "{path}");
        }
    }
    // Плашка нажата, когда с другого устройства уже качают или скачали другое.
    x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{good}"));
    x.inst.probe(URL).await.unwrap();
    x.line("at").await;
    assert_eq!(x.call("DELETE", HIDE, "").await.0, 204);
    assert_eq!(x.inst.view().operation, Some((None, "probe")));
    x.gate();
    x.finished().await;
    assert_eq!(x.call("DELETE", HIDE, "").await.0, 204);
    assert!(x.pending().is_some() && x.has("mods/.staging/tree/manifest.json"));
    assert_eq!(x.confirm("x-foo", 'a').await, None);
    x.fin().await;
}

// B9 и у стороннего: размер известен только после загрузки. Мутации: без проверки → `pending`;
// сравнить строго или без запаса → красный.
#[tokio::test]
async fn probe_keeps_space_reserve() {
    let mut x = ix(|d| vec![third_own(d, "0.4.1", "exit 0", 'a')]).await;
    x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
    let left = |x: &Ix, n: u64| std::fs::write(x.d.join("space.staged"), n.to_string()).unwrap();
    left(&x, disk::SPACE_RESERVE - 1);
    let need = 970 + disk::SPACE_RESERVE;
    let e = x.probe(URL).await.unwrap();
    let f = x.inst.view().probe_error.unwrap();
    assert_eq!((f.kind, f.name, f.title.map(|t| t.ru)), ("probe", Some(name("x-foo")), Some("П".into())));
    assert_eq!((e.code, e.details), (Code::NoSpace, Some(json!({"need": need, "have": 900 + disk::SPACE_RESERVE - 1}))));
    assert_eq!((x.pending(), x.has("mods/.staging"), x.link("x-foo").as_deref()), (None, false, Some("0.4.1")));
    left(&x, disk::SPACE_RESERVE);
    assert_eq!((x.probe(URL).await, x.pending().is_some()), (None, true));
    x.fin().await;
}

// Остановка ядра снимает скачивание стороннего. Мутация: `.staging` не убирается → красный.
#[tokio::test]
async fn probe_shutdown_leaves_nothing() {
    let x = ix(|_| Vec::new()).await;
    x.fetch("mkdir \"$dir\"; echo $$ > \"$D/at\"; exec sleep 1000");
    x.inst.probe(URL).await.unwrap();
    let pid = x.line("at").await.parse().unwrap();
    x.inst.clone().shutdown().await;
    assert_eq!((alive(pid), x.ls("mods").len(), x.inst.probe(URL).await), (false, 0, Err(Refused::Closed)));
    x.inst.cancel().await;
    x.m.shutdown().await;
}
