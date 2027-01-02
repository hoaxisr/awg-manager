//! Тесты обновления модулей при старте ядра.

use super::*;

// B18. Мутации: `spawn` без заявки → висит; прежний каталог не удаляется → `0.9` на месте,
// красный.
#[tokio::test]
async fn update_on_start_installs_own_version_b18() {
    let mut x = ux(&[("aa", &[])], |d| vec![stale(d, "aa")]).await;
    assert_eq!(x.done("aa").await, None);
    assert_eq!(x.fetched(), ["aa"]);
    x.fresh("aa");
    assert_eq!(x.row("aa").await.unwrap()["version"], crate::VERSION);
    x.fin().await;
}

// Версия компонента — из записи каталога, а не ядра (R152). `aa` и повреждённый `cc` стоят в ней, `bb` годен, но отстал.
// Мутации: годного не обновлять; `ready`, ссылка `current` или скачанный манифест сверяются с версией ядра → красный.
#[tokio::test]
async fn update_to_catalog_version_not_core() {
    let mut c = catalog_of(&[("aa", disk::ARCH, &[]), ("bb", disk::ARCH, &["aa"]), ("cc", disk::ARCH, &[])]);
    c.modules.iter_mut().for_each(|e| e.version = "1.5".into());
    let mut x = ix_of(c, spawn, |d| {
        for n in ["aa", "bb", "cc"] {
            tree(d, n, |m| m.version = "1.5".into());
        }
        put_at(d, "cc", "1.5", "exit 0", |_| {});
        let broken = crate::module::Broken { name: name("cc"), version: None, reason: "x".into() };
        let old = put_at(d, "bb", "1.4", "exit 0", |m| m.version = "1.4".into());
        vec![Found::Ok(put_at(d, "aa", "1.5", "exit 0", |m| m.version = "1.5".into())), Found::Ok(old), Found::Broken(broken)]
    })
    .await;
    assert_eq!(x.done("bb").await, None);
    assert_eq!((x.fetched(), x.link("bb").as_deref()), (vec!["bb".to_owned()], Some("1.5")));
    // Архив не той версии, что в записи, — хотя бы и версии ядра.
    tree(&x.d, "cc", |_| {});
    let e = x.install("cc").await.unwrap();
    assert!(e.code == Code::BadArchive && e.message.ends_with("в каталоге 1.5"), "{e:?}");
    x.fin().await;
}

// Q2: на событие — одна попытка, без события — ни одной. Мутации: повтор по таймеру; `wan_ups`
// или ручка ни к чему не ведут → висит, красный.
#[tokio::test(start_paused = true)]
async fn update_one_attempt_per_event_q2() {
    let mut h = hold();
    let mut x = ux(&[("aa", &[])], |d| vec![stale(d, "aa")]).await;
    x.fetch(&refuse("aa"));
    for n in 1..=3 {
        match n {
            1 => {}
            2 => x.wan_up(),
            _ => assert_eq!(x.call("POST", "/api/modules/update", "").await, (202, Value::Null)),
        }
        assert_eq!(x.done("aa").await.map(|e| e.code), Some(Code::DownloadFailed));
        h = x.quiet(h).await;
        assert_eq!(x.reqs().len(), n);
        x.old("aa");
    }
    x.fin().await;
}

// П15: сколько бы поводов ни пришло во время операции — чужой или самого прохода, — следом
// один проход. Мутации: заявка при занятом теряется → висит; каждый повод — свой проход →
// `quiet` красный.
#[tokio::test(start_paused = true)]
async fn update_remembered_while_busy_p15() {
    let mut h = hold();
    let mut x = ux(&[("aa", &[]), ("bb", &[])], |d| {
        tree(d, "bb", |_| {});
        vec![stale(d, "aa")]
    })
    .await;
    x.fetch(&format!("echo $n > \"$D/at\"; read g < \"$D/gate\"\n{}", refuse("aa")));
    // Проход старта; за ним — чужая установка; за ней — проход.
    for n in ["aa", "bb", "aa"] {
        assert_eq!(x.line("at").await, n);
        assert_eq!(x.inst.install("bb").await, Err(Refused::Busy));
        if n == "bb" {
            x.wan_up();
            x.wan_up();
            x.inst.update();
        }
        x.gate();
        x.finished().await;
        if n == "aa" {
            h = x.quiet(h).await;
        }
        if x.reqs().len() == 1 {
            x.inst.install("bb").await.unwrap();
        }
    }
    assert_eq!(x.fetched(), ["aa", "bb", "aa"]);
    // Поводы посреди самого прохода.
    x.inst.update();
    x.line("at").await;
    x.wan_up();
    x.wan_up();
    x.inst.update();
    x.gate();
    x.finished().await;
    assert_eq!(x.line("at").await, "aa");
    x.gate();
    x.done("aa").await;
    x.quiet(h).await;
    assert_eq!(x.reqs().len(), 5);
    x.fin().await;
}

// B5: операцию пользователя приняли, пока проход читал диск: она первая, заявка остаётся.
// Мутации: занятость не смотреть → первым идёт проход; заявку не вернуть → висит — красный.
#[test]
fn update_yields_to_accepted_operation_b5() {
    // Один поток на файловые шаги: пока он занят, проход стоит на чтении диска.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
    rt.block_on(async {
        let mut x = ux(&[("aa", &[]), ("bb", &[])], |d| vec![stale(d, "aa"), stale(d, "bb")]).await;
        let h = hold();
        for _ in 0..100 {
            tokio::task::yield_now().await;
        }
        x.inst.uninstall("aa", Settings::Keep, true).await.unwrap();
        drop(h);
        x.finished().await;
        assert_eq!((x.has("mods/aa"), x.link("bb").as_deref()), (false, Some("0.9")));
        x.done("bb").await;
        assert_eq!(x.fetched(), ["bb"]);
        x.fresh("bb");
        x.fin().await;
    });
}

// Заявка во время удаления: удалённый не возвращается. Мутация: обновлять всё из каталога →
// `aa` скачан, красный.
#[tokio::test]
async fn update_during_uninstall_skips_removed() {
    let hook = with_hook("exit 0", "echo hook > \"$D/at\"; read x < \"$D/gate\"");
    let mut x = ux(&[("aa", &[]), ("bb", &[])], |d| {
        tree(d, "aa", |_| {});
        vec![Found::Ok(put_at(d, "aa", "0.9", &hook, |m| (m.version, m.contract) = ("0.9".into(), None))), stale(d, "bb")]
    })
    .await;
    x.fetch("exit 10");
    x.done("aa").await;
    x.fetch(GOT);
    x.inst.uninstall("aa", Settings::Keep, false).await.unwrap();
    x.line("at").await;
    x.inst.update();
    x.gate();
    x.finished().await;
    x.done("bb").await;
    assert_eq!((x.fetched(), x.has("mods/aa")), (vec!["aa".to_owned(), "bb".into(), "bb".into()], false));
    x.fresh("bb");
    x.fin().await;
}

// Противоречие 11. Мутации: стирать ошибки началом любой операции; остановиться на первом
// отказе → одно имя; журнал без `escape` — красный.
#[tokio::test]
async fn update_errors_kept_per_module() {
    let mut x = ux(&[("aa", &[]), ("cc", &[])], |d| vec![stale(d, "aa"), stale(d, "cc")]).await;
    x.fetch("printf 'h: сеть %s\\033\\n' $n >&2; exit 10");
    x.done("aa").await;
    let v = x.inst.view();
    let got: Vec<_> = v.errors.iter().map(|(n, f)| (n.as_str(), f.error.code, f.error.message.as_str())).collect();
    assert_eq!(got, [("aa", Code::DownloadFailed, "h: сеть aa\u{1b}"), ("cc", Code::DownloadFailed, "h: сеть cc\u{1b}")]);
    assert_eq!(x.kinds().await, json!({"aa": "install", "cc": "install"}));
    let want = ["aa", "cc"].map(|n| format!("E модуль {n}: обновление: h: сеть {n}\\u{{1b}}"));
    assert_eq!(x.errors(), want);
    for n in ["aa", "cc"] {
        x.old(n);
    }
    x.fin().await;
}

// B11: `aa` требует `bb`, `ee` — `aa`; `dd` нужен `bb`, но ещё не установлен. Мутации: порядок
// имён → `aa` раньше `bb`; отказ держит только прямых зависимых → `ee` скачан; отказ
// останавливает проход → `cc` прежний; недостающее не ставить → без `dd` — красный.
#[tokio::test]
async fn update_dependency_order_and_isolation() {
    let mut x = ux(&[("aa", &["bb"]), ("bb", &["dd"]), ("cc", &[]), ("dd", &[]), ("ee", &["aa"])], |d| {
        tree(d, "dd", |_| {});
        ["aa", "bb", "cc", "ee"].map(|n| stale(d, n)).into()
    })
    .await;
    x.fetch(&refuse("bb"));
    assert_eq!(x.done("bb").await.map(|e| e.code), Some(Code::DownloadFailed));
    assert_eq!(x.fetched(), ["dd", "bb", "cc"]);
    assert_eq!(x.inst.view().errors.len(), 1);
    x.fresh("cc");
    x.fresh("dd");
    for n in ["aa", "bb", "ee"] {
        x.old(n);
    }
    x.fetch(GOT);
    x.inst.update();
    assert_eq!(x.done("bb").await, None);
    assert_eq!(x.fetched()[3..], ["bb", "aa", "ee"]);
    x.fresh("ee");
    x.fin().await;
}

// Q9. Мутации: без среза → в `0.9` всё; срез и когда места нет и с ним → `run.sh` нет — красный.
#[tokio::test]
async fn update_strips_old_dir_when_short_q9() {
    let mut x = ux(&[("aa", &[])], |d| vec![stale(d, "aa")]).await;
    let need = 16 + disk::SPACE_RESERVE;
    let short = need - disk::freed(&x.d.join("mods/aa/0.9"), false) - 1;
    let at = x.d.join("space");
    let have = |n: u64| std::fs::write(&at, n.to_string()).unwrap();
    have(short);
    let e = x.done("aa").await.unwrap();
    assert_eq!((e.code, e.details), (Code::NoSpace, Some(json!({"need": need, "have": short}))));
    assert_eq!(x.reqs().len(), 0);
    x.old("aa");
    have(short + 1);
    x.fetch("ls -A \"$D/mods/aa/0.9\" >> \"$D/log\"; exit 10");
    x.inst.update();
    assert_eq!(x.done("aa").await.map(|e| e.code), Some(Code::DownloadFailed));
    assert_eq!(x.log(), ["manifest.json"]);
    x.until("aa", ModuleState::Outdated).await;
    assert_eq!(x.row("aa").await.unwrap()["state"], "outdated");
    // От прежней версии один манифест — обновляется и так.
    have(need);
    x.fetch(GOT);
    x.inst.update();
    assert_eq!(x.done("aa").await, None);
    x.fresh("aa");
    x.fin().await;
}

// B19. Мутации: `forget` при каждой установке → права нет; удалять файл данных → красный.
#[tokio::test]
async fn update_keeps_right_and_data_b19() {
    let mut x = ux(&[("aa", &[])], |d| vec![stale(d, "aa")]).await;
    x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{GOT}"));
    x.line("at").await;
    std::fs::write(x.d.join("data/aa.json"), "настройки").unwrap();
    x.w.store.update(|c| {
        c.exclusive.insert("routing".into(), name("aa"));
        Ok::<(), ()>(())
    }).await.unwrap();
    x.gate();
    assert_eq!(x.done("aa").await, None);
    x.fresh("aa");
    assert_eq!(x.right().as_deref(), Some("aa"));
    assert_eq!(std::fs::read_to_string(x.d.join("data/aa.json")).unwrap(), "настройки");
    x.fin().await;
}

// B20: вне каталога, без архива под это ядро и из `--module` — не тронуты и без ошибки. Мутации:
// пробовать и их → ошибка под их именем; `--module` — как обычный → `ff` скачан — красный.
#[tokio::test]
async fn update_skips_absent_and_flag_b20() {
    let old = |d: &Path, n: &str| put_at(d, n, "0.9", "exit 0", |m| (m.version, m.contract) = ("0.9".into(), None));
    let other = if disk::ARCH == "mipsel" { "mips" } else { "mipsel" };
    let cat = catalog_of(&[("bb", disk::ARCH, &[]), ("cc", other, &[]), ("ff", disk::ARCH, &[])]);
    let mut x = ix_of(cat, spawn, |d| {
        tree(d, "ff", |_| {});
        let v = vec![Found::Ok(old(d, "aa")), stale(d, "bb"), Found::Ok(old(d, "cc"))];
        #[cfg(feature = "dev")]
        let v = v.into_iter().chain([Found::Ok(Installed { source: Source::Flag, ..old(d, "ff") })]).collect();
        v
    })
    .await;
    x.done("bb").await;
    assert_eq!((x.fetched(), x.inst.view().errors.len()), (vec!["bb".to_owned()], 0));
    x.fresh("bb");
    x.old("aa");
    x.old("cc");
    assert_eq!(x.has("mods/ff/0.9/run.sh"), cfg!(feature = "dev"));
    x.fin().await;
}

// Манифест прежней версии новое ядро может не разобрать, а цель `current` может пропасть:
// версию называет ссылка. Повреждённый модуль версии ядра чинит пользователь — и если он нужен
// обновляемому. Мутации: только разобранные → `aa` прежний; любой повреждённый → `bb` скачан —
// красный.
#[tokio::test]
async fn update_takes_version_from_link_when_manifest_unread() {
    let mut x = ux(&[("aa", &["bb"]), ("bb", &[]), ("cc", &[])], |d| {
        let break_at = |n: &str, v: &str| {
            tree(d, n, |_| {});
            put_at(d, n, v, "exit 0", |_| {});
            std::fs::write(d.join("mods").join(n).join(v).join("manifest.json"), r#"{"novel":1}"#).unwrap();
        };
        break_at("aa", "0.9");
        break_at("bb", crate::VERSION);
        tree(d, "cc", |_| {});
        std::fs::create_dir_all(d.join("mods/cc")).unwrap();
        std::os::unix::fs::symlink("2.0", d.join("mods/cc/current")).unwrap();
        let v = disk::find(&d.join("mods")).unwrap();
        assert!(v.len() == 3 && v.iter().all(|f| matches!(f, Found::Broken(_))));
        v
    })
    .await;
    x.done("aa").await;
    assert_eq!((x.fetched(), x.inst.view().errors.len()), (vec!["aa".to_owned(), "cc".into()], 0));
    x.fresh("aa");
    x.fresh("cc");
    assert_eq!(x.m.state("bb"), Some(ModuleState::Failed));
    x.fin().await;
}

// Не наша раскладка: `<имя>` — ссылка (`aa`), `current` — настоящий каталог (`bb`). Отказ под
// своим именем, файлы целы, `cc` обновлён. Мутации: без `check_layout`; `current`-не-ссылку
// пропускать молча → красный.
#[tokio::test]
async fn update_refuses_unfit_layout() {
    let mut x = ux(&[("aa", &[]), ("bb", &[]), ("cc", &[])], |d| {
        tree(d, "bb", |_| {});
        std::fs::create_dir_all(d.join("mods/bb/current")).unwrap();
        std::fs::write(d.join("mods/bb/current/keep"), "k").unwrap();
        let mut v = disk::find(&d.join("mods")).unwrap();
        v.extend([stale(d, "aa"), stale(d, "cc")]);
        v
    })
    .await;
    away(&x);
    x.done("cc").await;
    let v = x.inst.view().errors;
    let why = |n: &str| v.get(&name(n)).map(|f| (f.error.code, f.error.message.split(" — ").nth(1).unwrap_or_default()));
    assert_eq!(why("aa"), Some((Code::Internal, "не каталог")));
    assert_eq!(why("bb"), Some((Code::Internal, "каталог, а не ссылка: ядро его не удаляет")));
    assert_eq!((x.fetched(), v.len()), (vec!["cc".to_owned()], 2));
    assert_eq!((x.ls("mods/out"), x.ls("mods/bb"), x.has("mods/bb/current/keep")), (vec![".keep".into(), "0.9".into(), "current".into()], vec!["current".to_owned()], true));
    x.fresh("cc");
    x.fin().await;
}

// Остановка ядра посреди скачивания: помощник снят, следующий модуль не начат, ни ошибки, ни
// строки `E`. Мутация: `Closed` — обычный отказ → ошибка под `aa`, красный.
#[tokio::test]
async fn update_shutdown_ends_pass() {
    let mut x = ux(&[("aa", &[]), ("cc", &[])], |d| vec![stale(d, "aa"), stale(d, "cc")]).await;
    x.fetch("echo $$ > \"$D/at\"; exec sleep 1000");
    let pid = x.line("at").await.parse().unwrap();
    x.wan_up();
    x.inst.clone().shutdown().await;
    assert_eq!((alive(pid), x.begun(), x.reqs().len()), (false, 1, 1));
    let v = x.inst.view();
    assert_eq!((v.operation, v.errors.len(), x.errors().len()), (None, 0, 0));
    x.old("aa");
    x.old("cc");
    x.fin().await;
}

// Остановка застала конец установки: она доведена, следующий модуль не начат. Мутация: без
// проверки перед следующим → начато два, красный.
#[tokio::test]
async fn update_shutdown_between_modules() {
    let mut x = ux(&[("aa", &[]), ("cc", &[])], |d| vec![stale(d, "aa"), stale(d, "cc")]).await;
    let _panel = x.w.bus.subscribe(SubKind::Panel);
    // Скачано и проверено, а занять модуль владелец ещё не дал.
    let owner = x.m.hold("aa");
    let mut begun = 0;
    loop {
        match &*x.tap.recv().await.unwrap() {
            Event::Stream { data, .. } if data["step"] == "start" => break,
            e => begun += usize::from(*e == changed("install")),
        }
    }
    let i = x.inst.clone().shutdown();
    drop(owner);
    i.await;
    assert_eq!((begun + x.begun(), x.inst.view().errors.len()), (1, 0));
    x.fresh("aa");
    x.old("cc");
    x.fin().await;
}

// `Closed` от самого модуля. Мутация: продолжать после него → начат `cc`, висит.
#[tokio::test]
async fn update_claim_closed_ends_pass() {
    let mut x = ux(&[("aa", &[]), ("cc", &[])], |d| vec![stale(d, "aa"), stale(d, "cc")]).await;
    x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{GOT}"));
    x.line("at").await;
    x.m.clone().shutdown().await;
    x.gate();
    x.done("aa").await;
    assert_eq!((x.fetched(), x.inst.view().errors.len(), x.errors().len()), (vec!["aa".to_owned()], 0, 0));
    x.old("aa");
    x.fin().await;
}
