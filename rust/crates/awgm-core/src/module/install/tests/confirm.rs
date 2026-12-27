//! Тесты подтверждения и обновления сторонних модулей.

use super::*;

// Q13, П17, B28. Мутации: sha256 не сверяется → 202; права 0644; `origin.json` в `<имя>/`;
// `.staging` не убирается; ничего не ждёт — не 404 → красный.
#[tokio::test]
async fn confirm_bound_to_shown_sha256() {
    let mut x = ix(|_| Vec::new()).await;
    let body = |c| json!({"sha256": sha(c)}).to_string();
    let (s, v) = x.call("POST", "/api/modules/confirm", &body('a')).await;
    assert_eq!((s, &v["code"]), (404, &json!("not_found")), "{v}");
    x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    assert_eq!(x.probe(URL).await, None);
    let before = x.ls("mods/.staging/tree");
    let (s, v) = x.call("POST", "/api/modules/confirm", &body('b')).await;
    assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
    assert_eq!((x.ls("mods/.staging/tree"), x.pending().is_some(), x.has("mods/x-foo")), (before, true, false));
    assert_eq!(x.call("POST", "/api/modules/confirm", &body('a')).await, (202, Value::Null));
    // Принятое второй раз не подтвердить и не отменить.
    assert_eq!((x.pending(), x.inst.confirm(&sha('a')).await), (None, Err(Refused::Busy)));
    x.inst.cancel().await;
    // Порядок этих двух событий не задан.
    let (mut started, mut end) = (false, false);
    while !(started && end) {
        let e = x.tap.recv().await.unwrap();
        started |= *e == Event::Core(CoreEvent::ModuleChanged { name: name("x-foo"), state: ModuleState::Starting });
        end |= *e == changed("finished");
    }
    assert_eq!(x.code("x-foo"), None);
    assert_eq!((x.ls("mods"), x.ls("mods/x-foo"), x.link("x-foo").as_deref()), (vec!["x-foo".to_owned()], vec!["0.4.1".into(), "current".into()], Some("0.4.1")));
    assert_eq!(x.ls("mods/x-foo/0.4.1"), ["awgm-mod", "manifest.json", "origin.json"]);
    let mode = |f: &str| x.d.join("mods/x-foo/0.4.1").join(f).metadata().unwrap().permissions().mode() & 0o7777;
    assert_eq!((mode("origin.json"), mode("awgm-mod")), (0o600, 0o755));
    assert_eq!(x.origin(), json!({"url": URL, "sha256": sha('a')}));
    let row = x.row("x-foo").await.unwrap();
    assert_eq!((&row["source"], &row["version"]), (&json!("thirdParty"), &json!("0.4.1")));
    assert!(row["actions"].as_array().unwrap().contains(&json!("install")));
    x.fin().await;
}

/// На SIGTERM пишет, куда указывает `current`.
const LINK: &str = r#"trap 'readlink "$D/mods/x-foo/current" >> "$D/log"; kill $!; exit 0' TERM
echo up > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;

// Q15. Мутации: `same` не считается → 202; прежний каталог не удаляется; ссылка — из запроса — красный.
#[tokio::test]
async fn update_same_sha_reports_no_updates_q15() {
    let mut x = ix(|d| vec![third_own(d, "0.4.1", LINK, 'a')]).await;
    x.line("mods/x-foo/current/up").await;
    let pid = x.m.pid("x-foo").unwrap();
    x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    assert_eq!(x.call("POST", "/api/modules/x-foo/install", "").await, (202, Value::Null));
    assert_eq!(x.inst.view().operation, Some((Some(name("x-foo")), "probe")));
    assert_eq!(x.done("x-foo").await, None);
    assert_eq!(x.reqs()[0]["source"], json!({"url": URL}));
    let p = &x.catalog().await["pending"];
    assert_eq!((&p["same"], &p["installed"]), (&json!(true), &json!("0.4.1")));
    let (s, v) = x.call("POST", "/api/modules/confirm", &json!({"sha256": sha('a')}).to_string()).await;
    assert!((s, &v["code"]) == (409, &json!("conflict")) && v["message"].as_str().unwrap().contains("обновлений нет"), "{v}");
    assert_eq!((x.m.pid("x-foo"), alive(pid), x.log()), (Some(pid), true, vec![]));
    // Та же версия, другой архив — обновление; затем другая версия.
    for (v, c) in [("0.4.1", 'b'), ("0.5", 'c')] {
        x.fetch(&third_archive(&x.d, "x-foo", v, c));
        assert_eq!(x.install("x-foo").await, None);
        assert_eq!(x.catalog().await["pending"]["same"], false);
        assert_eq!(x.confirm("x-foo", c).await, None);
        assert_eq!((x.link("x-foo").as_deref(), x.ls("mods/x-foo")), (Some(v), vec![v.to_owned(), "current".into()]));
        assert_eq!(x.origin(), json!({"url": URL, "sha256": sha(c)}));
        assert!(!x.has("mods/x-foo/current/run.sh") && !alive(pid));
    }
    assert_eq!(x.log(), ["0.4.1"]);
    x.fin().await;
}

// Другая версия поверх работающей: прежняя снята до смены ссылки. Мутация: `claim` после
// `place` → «0.5», красный.
#[tokio::test]
async fn confirm_stops_old_before_swap() {
    let mut x = ix(|d| vec![third_own(d, "0.4.1", LINK, 'a')]).await;
    x.line("mods/x-foo/current/up").await;
    x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
    assert_eq!(x.install("x-foo").await, None);
    assert_eq!(x.confirm("x-foo", 'b').await, None);
    assert_eq!((x.log(), x.ls("mods/x-foo")), (vec!["0.4.1".to_owned()], vec!["0.5".to_owned(), "current".into()]));
    x.fin().await;
}

// Review Focus 7, B14: имя — только из реестра. Мутации: читать `origin.json` по имени из
// адреса → 202; ссылка повреждённого → 202; без неё — 500 → красный.
#[tokio::test]
async fn third_party_install_only_via_registry() {
    let mut x = ix(|d| {
        let ok = third_own(d, "0.4.1", "exit 0", 'a');
        std::fs::create_dir_all(d.join("mods/x-bad/1.0")).unwrap();
        disk::write_origin(&d.join("mods/x-bad/1.0"), &disk::Origin { url: URL.into(), sha256: sha('b') }).unwrap();
        std::os::unix::fs::symlink("1.0", d.join("mods/x-bad/current")).unwrap();
        let mut v = disk::find(&d.join("mods")).unwrap();
        v.retain(|f| f.name().as_str() == "x-bad");
        v.push(ok);
        v
    })
    .await;
    std::fs::create_dir_all(x.d.join("mods/x-ghost/current")).unwrap();
    disk::write_origin(&x.d.join("mods/x-ghost/current"), &disk::Origin { url: URL.into(), sha256: sha('a') }).unwrap();
    for n in ["x-ghost", "x-none", "..%2fx-ghost"] {
        assert_eq!(x.call("POST", &format!("/api/modules/{n}/install"), "").await.0, 404, "{n}");
    }
    let (s, v) = x.call("POST", "/api/modules/x-bad/install", "").await;
    assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
    assert_eq!(x.row("x-bad").await.unwrap()["actions"], json!(["uninstall"]));
    std::fs::remove_file(x.d.join("mods/x-foo/current/origin.json")).unwrap();
    // Панель узнаёт, что делать, по `relink`: код общий со всеми `conflict`.
    let (s, v) = x.call("POST", "/api/modules/x-foo/install", "").await;
    assert_eq!((s, &v["code"], &v["details"]), (409, &json!("conflict"), &json!({"relink": true})), "{v}");
    assert!(x.reqs().is_empty() && x.inst.view().operation.is_none());
    // B14: повреждённый ставится заново по ссылке, и из того же архива.
    x.fetch(&third_archive(&x.d, "x-bad", "1.0", 'b'));
    assert_eq!(x.probe(URL).await, None);
    // Файлы повреждены, а откуда взят — прочитано.
    let p = x.catalog().await["pending"].clone();
    assert_eq!((&p["installedSource"], &p["same"]), (&json!("https://h/p/a.tar.zst"), &json!(false)));
    assert_eq!(x.confirm("x-bad", 'b').await, None);
    assert!(x.m.manifest("x-bad").is_some() && x.ls("mods/x-bad") == ["1.0", "current"]);
    x.fin().await;
}

// B14: бинаря нет, а манифест цел — версия названа, но модуль остаётся повреждённым. Мутации:
// `version` в `Found::version` — `None`; `same` без `broken` → 409 — красный.
#[tokio::test]
async fn third_party_broken_with_version_reinstalls() {
    let mut x = ix(|d| {
        let Found::Ok(i) = third_own(d, "0.4.1", "exit 0", 'a') else { unreachable!() };
        std::fs::remove_file(i.dir.join(&i.manifest.bin)).unwrap();
        disk::find(&d.join("mods")).unwrap()
    })
    .await;
    let row = x.row("x-foo").await.unwrap();
    assert_eq!((&row["state"], &row["version"], &row["actions"]), (&json!("failed"), &json!("0.4.1"), &json!(["uninstall"])), "{row}");
    assert_eq!(x.call("POST", "/api/modules/x-foo/install", "").await.0, 409);
    x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    assert_eq!(x.probe(URL).await, None);
    let p = x.catalog().await["pending"].clone();
    assert_eq!((&p["installed"], &p["same"]), (&json!("0.4.1"), &json!(false)));
    assert_eq!(x.confirm("x-foo", 'a').await, None);
    assert!(x.m.manifest("x-foo").is_some());
    x.fin().await;
}

// Q11, Q15: чужой контракт — не порча, обновление — по своей ссылке. Мутация: чужой — как
// повреждённый → 409, красный.
#[tokio::test]
async fn third_party_foreign_contract_updates() {
    let mut x = ix(|d| {
        let Found::Ok(i) = third_own(d, "0.4.1", "exit 0", 'a') else { unreachable!() };
        std::fs::write(i.dir.join("manifest.json"), r#"{"name": "x-foo", "contract": 2, "version": "0.4.1", "colour": "red"}"#).unwrap();
        disk::find(&d.join("mods")).unwrap()
    })
    .await;
    assert_eq!(x.row("x-foo").await.unwrap()["actions"], json!(["install", "uninstall"]));
    x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
    assert_eq!(x.install("x-foo").await, None);
    assert_eq!(x.inst.view().pending.unwrap().installed.as_deref(), Some("0.4.1"));
    assert_eq!(x.confirm("x-foo", 'b').await, None);
    assert_eq!(x.row("x-foo").await.unwrap()["version"], "0.5");
    x.fin().await;
}

// Удалён, пока показанное ждёт: ставится как новый. Мутация: `same` остаётся → 409, красный.
#[tokio::test]
async fn uninstall_leaves_pending_installable() {
    let mut x = ix(|d| vec![third_own(d, "0.4.1", "exit 0", 'a')]).await;
    x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    assert_eq!(x.install("x-foo").await, None);
    assert!(x.inst.view().pending.unwrap().same);
    assert_eq!(x.uninstall("x-foo", Settings::Keep, true).await, None);
    let p = x.catalog().await["pending"].clone();
    assert_eq!((&p["same"], p.get("installed"), p.get("installedSource")), (&json!(false), None, None));
    assert_eq!(x.confirm("x-foo", 'a').await, None);
    assert_eq!(x.link("x-foo").as_deref(), Some("0.4.1"));
    x.fin().await;
}

// Отказ самой установки: прежняя версия работает снова, скачанного нет, отказ — под именем
// модуля. Мутация: `finish` после отказа не зовётся → `stopped`, красный.
#[tokio::test]
async fn confirm_failure_restarts_old() {
    let mut x = ix(|d| vec![third_own(d, "0.4.1", RUN, 'a')]).await;
    x.line("mods/x-foo/current/up").await;
    let pid = x.m.pid("x-foo").unwrap();
    // Файл на месте каталога новой версии: `rename` откажет уже после остановки.
    std::fs::write(x.d.join("mods/x-foo/0.5"), "").unwrap();
    x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
    assert_eq!(x.install("x-foo").await, None);
    let e = x.confirm("x-foo", 'b').await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains("0.5"), "{e:?}");
    // Владелец уже решил, запускать ли.
    x.m.sync().await;
    assert_eq!(x.m.state("x-foo"), Some(ModuleState::Starting));
    x.line("mods/x-foo/current/up").await;
    assert!(!alive(pid) && x.link("x-foo").as_deref() == Some("0.4.1"));
    assert_eq!((x.pending(), x.has("mods/.staging")), (None, false));
    x.fin().await;
}

// Ядро остановилось, пока прежний процесс не вышел: не отказ, прежняя версия на месте. Мутация:
// прерванная установка — отказ → красный.
#[tokio::test(start_paused = true)]
async fn confirm_cut_by_shutdown_is_not_failure() {
    let h = hold();
    let deaf = "trap 'echo TERM > \"$D/at\"' TERM; echo $$ > \"$AWGM_MODULE_DIR/up\"; while :; do sleep 1000 & wait; done";
    let mut x = ix(|d| vec![third_own(d, "0.4.1", deaf, 'a')]).await;
    x.line("mods/x-foo/current/up").await;
    x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
    assert_eq!(x.probe(URL).await, None);
    x.inst.confirm(&sha('b')).await.unwrap();
    assert_eq!(x.line("at").await, "TERM");
    let (i, m) = (x.inst.clone().shutdown(), x.m.clone().shutdown());
    tokio::join!(i, m, tokio::time::advance(STOP_BOUND));
    let v = x.inst.view();
    assert_eq!((v.errors.len(), v.probe_error, x.link("x-foo").as_deref()), (0, None, Some("0.4.1")));
    let log = crate::log::take_lines();
    assert!(!log.iter().any(|l| l.starts_with("E ")), "{log:?}");
    drop(h);
}

// Имя стороннего панели ничего не говорит, а его названия, пока он ставится, больше нигде нет. Мутации: `title`
// не запомнен; не отдан; остался после операции → красный.
#[tokio::test]
async fn confirm_operation_is_titled() {
    let slow = "trap 'echo TERM > \"$D/at\"; read x < \"$D/gate\"; kill $!; exit 0' TERM; echo up > \"$AWGM_MODULE_DIR/up\"; while :; do sleep 1000 & wait; done";
    let mut x = ix(|d| vec![third_own(d, "0.4.1", slow, 'a')]).await;
    x.line("mods/x-foo/current/up").await;
    x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
    assert_eq!(x.probe(URL).await, None);
    x.inst.confirm(&sha('b')).await.unwrap();
    assert_eq!(x.line("at").await, "TERM");
    let op = x.catalog().await["operation"].clone();
    assert_eq!((&op["name"], &op["kind"], &op["title"]), (&json!("x-foo"), &json!("install"), &json!({"ru": "П", "en": "H"})));
    x.gate();
    assert_eq!(x.done("x-foo").await, None);
    assert_eq!(x.inst.view().title, None);
    x.fin().await;
}

// Новый модуль не встал: в списке его нет, и отказ — в `probeError`. Мутация: под именем модуля →
// `errors`, красный.
#[tokio::test]
async fn confirm_failure_of_new_is_probe_error() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
    assert_eq!(x.probe(URL).await, None);
    std::fs::create_dir_all(x.d.join("mods/x-foo")).unwrap();
    std::fs::write(x.d.join("mods/x-foo/0.5"), "").unwrap();
    assert_eq!(x.confirm("x-foo", 'b').await, None);
    let c = x.catalog().await;
    let e = &c["probeError"];
    assert_eq!((&c["errors"], &e["code"], &e["kind"], &e["name"], &e["title"]["ru"]), (&json!({}), &json!("internal"), &json!("install"), &json!("x-foo"), &json!("П")), "{c}");
    assert!(matches!(&crate::log::take_lines()[..], [l] if l.starts_with("E сторонний модуль: ") && l.contains("x-foo/0.5")));
    assert!(x.row("x-foo").await.is_none());
    x.fin().await;
}

// Новая версия требует модуля, которого нет: это видно до подтверждения, оно не отклоняется, а
// модуль встаёт, когда требуемое появилось. Мутации: `missing` — всё из `requires` или запомнен
// при `probe`; не ждать появления → красный.
#[tokio::test]
async fn update_with_missing_requires_wakes_on_install() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        tree(d, "bb", |_| {});
        vec![third_own(d, "0.4.1", RUN, 'a')]
    })
    .await;
    x.line("mods/x-foo/current/up").await;
    let needs = |x: &Ix, v: &str, c: char, on: &[&str]| {
        x.fetch(&third_archive(&x.d, "x-foo", v, c));
        tree(&x.d, "x-foo", |m| {
            third(m, v);
            m.requires.modules = on.iter().map(|n| name(n)).collect();
        });
    };
    needs(&x, "0.5", 'b', &["aa"]);
    assert_eq!(x.install("x-foo").await, None);
    let p = x.catalog().await["pending"].clone();
    assert_eq!((&p["requires"], &p["missing"]), (&json!({"modules": ["aa"], "kmod": false}), &json!(["aa"])));
    assert_eq!(x.confirm("x-foo", 'b').await, None);
    x.m.sync().await;
    assert_eq!(x.row("x-foo").await.unwrap()["reason"], "нет компонента aa");
    x.fetch(GOT);
    assert_eq!(x.install("aa").await, None);
    x.m.sync().await;
    assert_eq!(x.m.state("x-foo"), Some(ModuleState::Waiting));
    // `/bin/true` из архива не работает, а выходит: `aa` заменён скриптом.
    let _ = x.m.stop("aa").await;
    executable(&x.d.join("mods/aa/current/awgm-mod"), &format!("#!/bin/sh\n{RUN}"));
    x.m.start("aa").await.unwrap();
    x.m.ready(&name("aa"), crate::VERSION, awgm_proto::CONTRACT).await.unwrap();
    x.until("x-foo", ModuleState::Starting).await;
    // Поставленное, пока показанное ждёт, — уже не недостающее.
    needs(&x, "0.6", 'c', &["aa", "bb"]);
    assert_eq!(x.probe(URL).await, None);
    assert_eq!(x.catalog().await["pending"]["missing"], json!(["bb"]));
    x.fetch(GOT);
    assert_eq!(x.install("bb").await, None);
    assert_eq!(x.catalog().await["pending"]["missing"], json!([]));
    x.fin().await;
}

// Q15: обновление ядра сторонний не трогает. Мутация: не смотреть архив в каталоге → отказ
// «модуля нет», красный.
#[tokio::test]
async fn core_update_skips_third_party() {
    let mut x = ux(&[("aa", &[])], |d| vec![stale(d, "aa"), third_own(d, "0.4.1", RUN, 'a')]).await;
    x.line("mods/x-foo/current/up").await;
    let pid = x.m.pid("x-foo");
    assert_eq!(x.done("aa").await, None);
    assert_eq!((x.fetched(), x.inst.view().errors.len(), x.m.pid("x-foo")), (vec!["aa".to_owned()], 0, pid));
    x.fresh("aa");
    x.fin().await;
}

// П12. Мутация: без отказа → каталог модуля из флага подменён, красный.
#[cfg(feature = "dev")]
#[tokio::test]
async fn third_party_flag_module_409() {
    let mut x = ix(|d| {
        let Found::Ok(i) = third_own(d, "0.4.1", "exit 0", 'a') else { unreachable!() };
        vec![Found::Ok(Installed { source: Source::Flag, ..i })]
    })
    .await;
    assert_eq!(x.inst.install("x-foo").await, Err(FLAG));
    x.fetch(&third_archive(&x.d, "x-foo", "0.5", 'b'));
    assert_eq!(x.probe(URL).await, None);
    let (s, v) = x.call("POST", "/api/modules/confirm", &json!({"sha256": sha('b')}).to_string()).await;
    assert_eq!((s, &v["message"]), (409, &json!("компонент задан флагом --module: не ставится и не снимается")));
    assert_eq!(x.link("x-foo").as_deref(), Some("0.4.1"));
    x.fin().await;
}
