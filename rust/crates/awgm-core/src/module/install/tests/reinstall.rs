//! Тесты места, переустановки и замены модуля.

use super::*;

/// Старый модуль: пишет свой pid в `$D/pid`, на SIGTERM — есть ли уже распакованный новый.
pub(super) const OLD: &str = r#"trap '[ -e "$D/mods/aa/.new/manifest.json" ] && c=есть || c=нет; echo "TERM: новый $c" >> "$D/log"; exit 0' TERM
echo $$ > "$D/pid"
echo up > "$AWGM_MODULE_DIR/up"
while :; do sleep 1000 & wait; done"#;

// В7, B13, B15. Мутации: `claim` до запуска помощника → «нет»; `forget` и при той же группе →
// права нет — красный.
#[tokio::test]
async fn reinstall_downloads_before_stop_v7() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        own(d, "aa", OLD)
    })
    .await;
    let pid = x.running_holder("aa").await;
    let dir = format!("mods/aa/{}", crate::VERSION);
    let before = x.ls(&dir);
    std::fs::write(x.d.join("data/aa.json"), "настройки").unwrap();
    for (sh, code) in [("echo e >&2; exit 10", Code::DownloadFailed), ("mkdir \"$dir\"", Code::BadArchive)] {
        x.fetch(sh);
        assert_eq!(x.install("aa").await.map(|e| e.code), Some(code));
        assert_eq!((x.m.pid("aa"), alive(pid), x.m.state("aa")), (Some(pid), true, Some(ModuleState::Running)));
        assert_eq!((x.ls(&dir), x.ls("mods/aa"), x.log()), (before.clone(), vec![crate::VERSION.to_owned(), "current".into()], vec![]));
    }
    x.fetch(GOT);
    assert_eq!(x.install("aa").await, None);
    assert_eq!((x.log(), alive(pid)), (vec!["TERM: новый есть".to_owned()], false));
    x.fresh("aa");
    assert_eq!(std::fs::read_to_string(x.d.join("data/aa.json")).unwrap(), "настройки");
    assert_eq!(x.right().as_deref(), Some("aa"));
    assert_eq!(x.code("aa"), None);
    x.fin().await;
}

// П9. Мутации: срез без `claim` → «жив»; без среза → файлы на месте; после отказа запись
// прежняя → `stopped`; место — без учёта среза → 409; `have` в отказе — с
// учётом среза → красный.
#[tokio::test]
async fn reinstall_strips_when_short_p9() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        own(d, "aa", OLD)
    })
    .await;
    let pid = x.running_holder("aa").await;
    let old = x.d.join("mods/aa").join(crate::VERSION);
    let need = 16 + disk::SPACE_RESERVE;
    let at = x.d.join("space");
    let have = |n: u64| std::fs::write(&at, n.to_string()).unwrap();
    // И со срезом не хватает: ничего не тронуто.
    let short = need - disk::freed(&old, false) - 1;
    have(short);
    assert_eq!(x.inst.install("aa").await, Err(Refused::NoSpace { need, have: short }));
    assert_eq!((x.m.pid("aa"), old.join("run.sh").exists()), (Some(pid), true));
    have(short + 1);
    x.fetch(r#"ls -A "$D/mods/aa/$V" >> "$D/log"; kill -0 "$(cat "$D/pid")" && echo жив >> "$D/log"; echo сеть >&2; exit 10"#);
    let e = x.install("aa").await.unwrap();
    assert_eq!(e.code, Code::DownloadFailed);
    assert_eq!(x.log(), ["TERM: новый нет", "manifest.json"]);
    let row = x.row("aa").await.unwrap();
    assert_eq!((&row["state"], &row["version"], &row["actions"]), (&json!("failed"), &json!(crate::VERSION), &json!(["install", "uninstall"])), "{row}");
    assert!(row["reason"].as_str().unwrap().starts_with("файлы компонента повреждены"), "{row}");
    assert_eq!(x.right().as_deref(), Some("aa"));
    // Без перезапуска ядра.
    have(need);
    x.fetch(GOT);
    assert_eq!(x.install("aa").await, None);
    x.fresh("aa");
    assert_eq!((x.right().as_deref(), x.m.manifest("aa").is_some()), (Some("aa"), true));
    x.fin().await;
}

// B18, П9: прежняя версия срезана, новая не скачалась — модуль `outdated`, не «повреждён».
// Мутация: после отказа — всегда `Broken` → `failed`, красный.
#[tokio::test]
async fn install_strip_failure_keeps_outdated() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        vec![Found::Ok(put_at(d, "aa", "0.9", "exit 0", |m| m.version = "0.9".into()))]
    })
    .await;
    x.until("aa", ModuleState::Outdated).await;
    let need = 16 + disk::SPACE_RESERVE;
    std::fs::write(x.d.join("space"), (need - 1).to_string()).unwrap();
    x.fetch("ls -A \"$D/mods/aa/0.9\" >> \"$D/log\"; exit 10");
    assert_eq!(x.install("aa").await.map(|e| e.code), Some(Code::DownloadFailed));
    assert_eq!(x.log(), ["manifest.json"]);
    x.until("aa", ModuleState::Outdated).await;
    let row = x.row("aa").await.unwrap();
    assert_eq!((&row["version"], &row["actions"]), (&json!("0.9"), &json!(["reset", "install", "uninstall"])), "{row}");
    assert_eq!(row["hookless"], true);
    std::fs::remove_file(x.d.join("space")).unwrap();
    x.fetch(GOT);
    assert_eq!(x.install("aa").await, None);
    x.fresh("aa");
    x.fin().await;
}

// Каталог новой версии остался от неудачного удаления или установки, `current` — на прежней:
// он убран, прежняя версия — тоже. Мутации: остаток не убирать → `ENOTEMPTY`; прежнюю не
// удалять → `0.9` на месте — красный.
#[tokio::test]
async fn install_replaces_leftover_version_dir() {
    for old in [false, true] {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            let left = d.join("mods/aa").join(crate::VERSION).join("junk");
            let v = if old { vec![Found::Ok(put_at(d, "aa", "0.9", "exit 0", |m| m.version = "0.9".into()))] } else { Vec::new() };
            std::fs::create_dir_all(left).unwrap();
            v
        })
        .await;
        assert_eq!(x.install("aa").await, None);
        x.fresh("aa");
        x.fin().await;
    }
}

// B14: повреждённый ставится так же, право остаётся у него. Мутация: занимать только
// исправного → `Conflict` у `adopt`, красный.
#[tokio::test]
async fn install_repairs_broken() {
    for to in ["2.0", crate::VERSION, "../out"] {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            std::fs::create_dir_all(d.join("mods/aa")).unwrap();
            std::fs::create_dir_all(d.join("mods/out/keep")).unwrap();
            std::os::unix::fs::symlink(to, d.join("mods/aa/current")).unwrap();
            disk::find(&d.join("mods")).unwrap()
        })
        .await;
        x.w.store.update(|c| {
            c.exclusive.insert("routing".into(), name("aa"));
            Ok::<(), ()>(())
        }).await.unwrap();
        assert_eq!(x.m.state("aa"), Some(ModuleState::Failed));
        assert_eq!(x.install("aa").await, None);
        x.fresh("aa");
        assert_eq!((x.right().as_deref(), x.m.manifest("aa").is_some(), x.has("mods/out/keep")), (Some("aa"), true, true));
        x.fin().await;
    }
}

// `current` — настоящий каталог: отказ до скачивания и остановки. Мутация: без
// `check_layout` → помощник звали, красный.
#[tokio::test]
async fn install_real_directory_current_untouched() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        let i = put(d, "aa", RUN, |_| {});
        std::fs::remove_file(d.join("mods/aa/current")).unwrap();
        std::fs::rename(d.join("mods/aa/1.0"), d.join("mods/aa/current")).unwrap();
        vec![Found::Ok(i)]
    })
    .await;
    let pid = x.running_holder("aa").await;
    let e = x.install("aa").await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains("mods/aa/current — каталог, а не ссылка"), "{e:?}");
    assert_eq!((x.m.pid("aa"), alive(pid), x.reqs().len()), (Some(pid), true, 0));
    assert!(x.has("mods/aa/current/run.sh"));
    x.fin().await;
}

// Модуль не занять (прежний процесс не снялся): скачанное убрано, файлы версии целы. Мутация:
// отказ `claim` проглочен → установлено, красный.
#[tokio::test]
async fn install_claim_refused_touches_nothing() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        own(d, "aa", "exit 0")
    })
    .await;
    x.until("aa", ModuleState::Stopped).await;
    let lock = x.d.join("run/mod-aa.lock");
    std::os::unix::fs::symlink(&lock, &lock).unwrap();
    let e = x.install("aa").await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains("mod-aa.lock"), "{e:?}");
    assert!(x.has("mods/aa/current/run.sh"));
    assert_eq!(x.ls("mods/aa"), [crate::VERSION, "current"]);
    std::fs::remove_file(&lock).unwrap();
    assert_eq!(x.install("aa").await, None);
    x.fresh("aa");
    x.fin().await;
}

// Review Focus 5. Мутации: `retire` + `adopt` вместо `replace` → панели сказано `removed`; и
// ожидание между ними → модуля в списке нет — красный.
#[tokio::test]
async fn replace_keeps_right_without_gap() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        let mut v = own(d, "aa", OLD);
        v.extend(own(d, "bb", "exit 0"));
        v
    })
    .await;
    x.running_holder("aa").await;
    let (ex, m, inst) = (x.ex.clone(), x.m.clone(), x.inst.clone());
    inst.install("aa").await.unwrap();
    let busy = inst.clone();
    let rights = tokio::spawn(async move {
        let mut n = 0;
        while busy.view().operation.is_some() {
            assert_eq!(ex.take(&name("bb")).await, Err(Refusal::Held(name("aa"))));
            n += 1;
        }
        n
    });
    // Без других ожиданий: список виден на каждом обороте рантайма.
    let list = tokio::spawn(async move {
        while inst.view().operation.is_some() {
            assert_eq!(m.list().len(), 2);
            tokio::task::yield_now().await;
        }
    });
    loop {
        match &*x.tap.recv().await.unwrap() {
            e if *e == changed("removed") => panic!("запись убиралась"),
            e if *e == changed("finished") => break,
            _ => {}
        }
    }
    assert_eq!(x.code("aa"), None);
    assert!(rights.await.unwrap() > 1);
    list.await.unwrap();
    x.fresh("aa");
    assert_eq!(x.ex.take(&name("bb")).await, Err(Refusal::Held(name("aa"))));
    x.fin().await;
}

// Группу новый манифест сменил или не назвал — прежнее право и замок стёрты до запуска новой
// версии. Мутации: без `forget` → право у `aa`, чужой замок занят; `forget` после запуска →
// запуск раньше — красный.
#[tokio::test]
async fn reinstall_dropped_group_forgets_right() {
    for group in [None, Some("other")] {
        let locks = vec![awgm_proto::manifest::LockFile { path: "/tmp/x.lock".into(), title: "X".into() }];
        let decl = Decl { group: "routing".into(), locks };
        let (a, b) = (decl.clone(), decl);
        let mut x = ix(|d| {
            tree(d, "aa", |m| m.exclusive = group.map(|g| Decl { group: g.into(), locks: vec![] }));
            let i = put_at(d, "aa", crate::VERSION, RUN, |m| m.exclusive = Some(a));
            vec![Found::Ok(i), Found::Ok(put(d, "bb", "exit 0", |m| m.exclusive = Some(b)))]
        })
        .await;
        x.running_holder("aa").await;
        x.inst.install("aa").await.unwrap();
        loop {
            match &*x.tap.recv().await.unwrap() {
                Event::Core(CoreEvent::ModuleChanged { name, state: ModuleState::Starting }) if name.as_str() == "aa" => break,
                _ => {}
            }
        }
        assert_eq!(x.right(), None, "{group:?}");
        assert_eq!(x.ex.take(&name("bb")).await, Ok(()), "{group:?}");
        x.fresh("aa");
        x.fin().await;
    }
}

// Группа та же, замки другие: после `get` новой версии держатель держит ровно новый набор, без
// перезапуска ядра. Новый занят чужим — отказ с его названием, право остаётся, не держится
// ничего; освободился — следующий `get` берёт все. Мутации: `Taken` не пересматривать → новый
// замок свободен; совпавший открыть заново → `Busy` на своём же; лишние не отпускать → прежний
// занят — красный.
#[tokio::test]
async fn reinstall_changed_locks_are_retaken() {
    for busy in [false, true] {
        let decl = |f: [&str; 2]| Decl {
            group: "routing".into(),
            locks: f.map(|f| awgm_proto::manifest::LockFile { path: format!("/tmp/{f}.lock"), title: f.to_uppercase() }).into(),
        };
        let mut x = ix(|d| {
            tree(d, "aa", |m| m.exclusive = Some(decl(["keep", "new"])));
            vec![Found::Ok(put_at(d, "aa", crate::VERSION, RUN, |m| m.exclusive = Some(decl(["old", "keep"]))))]
        })
        .await;
        let root = x.d.join("root");
        // Свободны для службы вне AWGM.
        let free = || ["old", "keep", "new"].map(|f| service_at(&root, &format!("/tmp/{f}.lock")).is_some());
        x.running_holder("aa").await;
        assert_eq!(free(), [false, false, true]);
        assert_eq!(x.install("aa").await, None);
        if busy {
            let foreign = service_at(&root, "/tmp/new.lock").unwrap();
            for _ in 0..2 {
                assert_eq!(x.ex.get(&name("aa")).await, Err(Refusal::Busy("NEW".into())));
            }
            assert_eq!((x.right().as_deref(), free()), (Some("aa"), [true, true, false]));
            assert_eq!(x.ex.view(&name("aa")).await.unwrap().lock.as_deref(), Some("NEW"));
            drop(foreign);
        }
        assert_eq!(x.ex.get(&name("aa")).await.map(|s| s.holder), Ok(Some(name("aa"))), "busy: {busy}");
        assert_eq!((x.right().as_deref(), free()), (Some("aa"), [true, false, false]));
        x.fin().await;
    }
}

// Право не стёрлось: прежняя версия цела и снова работает. Мутация: `forget` после замены
// файлов → прежних файлов нет, красный.
#[tokio::test]
async fn reinstall_forget_failure_restarts_old() {
    let mut x = ix(|d| {
        tree(d, "aa", |m| m.exclusive = None);
        own(d, "aa", RUN)
    })
    .await;
    let pid = x.running_holder("aa").await;
    x.fetch(&format!("mv \"$D/core.json\" \"$D/core.bak\"; mkdir \"$D/core.json\"\n{GOT}"));
    let e = x.install("aa").await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains("core.json"), "{e:?}");
    x.line("mods/aa/current/up").await;
    assert!(!alive(pid) && x.m.pid("aa").is_some_and(|p| p != pid));
    assert_eq!((x.right().as_deref(), x.ls("mods/aa")), (Some("aa"), vec![crate::VERSION.to_owned(), "current".into()]));
    std::fs::remove_dir(x.d.join("core.json")).unwrap();
    std::fs::rename(x.d.join("core.bak"), x.d.join("core.json")).unwrap();
    x.fetch(GOT);
    assert_eq!(x.install("aa").await, None);
    x.fresh("aa");
    assert_eq!(x.right(), None);
    x.fin().await;
}

// B11: `bb` требует `aa`. Мутации: без зависимостей → только `bb`; после отказа дальше →
// `bb` скачан; установленную той же версии — снова → `aa` в третьем заходе — красный.
#[tokio::test]
async fn install_requires_first_b11() {
    let mut x = ix(|d| {
        for n in ["aa", "bb"] {
            tree(d, n, |_| {});
        }
        Vec::new()
    })
    .await;
    let refuse = |n: &str| format!("[ $n = {n} ] && exit 10\n{GOT}");
    x.fetch(&refuse("aa"));
    assert_eq!(x.install("bb").await, None);
    assert_eq!((x.fetched(), x.code("aa"), x.has("mods/bb")), (vec!["aa".to_owned()], Some(Code::DownloadFailed), false));
    x.fetch(&refuse("bb"));
    assert_eq!(x.install("bb").await.map(|e| e.code), Some(Code::DownloadFailed));
    assert_eq!((x.fetched()[1..].to_vec(), x.code("aa")), (vec!["aa".to_owned(), "bb".into()], None));
    x.fresh("aa");
    x.fetch(GOT);
    assert_eq!(x.install("bb").await, None);
    assert_eq!(x.fetched()[3..], ["bb"]);
    x.fresh("bb");
    x.fin().await;
}

// Review Focus 3, П7. Мутации: `shutdown` не прерывает помощника → висит; прерван, но жив →
// `alive`; прерванное остановкой — отказ → красный.
#[tokio::test]
async fn install_shutdown_kills_fetch() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        own(d, "aa", RUN)
    })
    .await;
    let old = x.running_holder("aa").await;
    x.fetch("mkdir \"$dir\"; sleep 1000 & echo $$ $! > \"$D/at\"; wait");
    x.inst.install("aa").await.unwrap();
    let pids: Vec<i32> = x.line("at").await.split(' ').map(|p| p.parse().unwrap()).collect();
    x.inst.clone().shutdown().await;
    assert!(!alive(pids[0]));
    wait_dead(pids[1]).await;
    assert_eq!((x.m.pid("aa"), alive(old)), (Some(old), true));
    assert_eq!((x.link("aa").as_deref(), x.ls("mods/aa")), (Some(crate::VERSION), vec![crate::VERSION.to_owned(), "current".into()]));
    assert_eq!((x.code("aa"), x.errors()), (None, Vec::new()));
    assert_eq!(x.inst.install("aa").await, Err(Refused::Closed));
    x.m.shutdown().await;
}

// Граница одна и без повтора. Мутация: без `timeout` → висит.
#[tokio::test(start_paused = true)]
async fn install_fetch_bound() {
    let h = hold();
    let mut x = ix(|_| Vec::new()).await;
    x.fetch("echo $$ > \"$D/at\"; exec sleep 100000");
    x.inst.install("aa").await.unwrap();
    let pid = x.line("at").await.parse().unwrap();
    tokio::time::advance(FETCH_BOUND).await;
    let e = x.done("aa").await.unwrap();
    assert!(e.code == Code::DownloadFailed && e.message.contains("20 мин"), "{e:?}");
    assert_eq!((alive(pid), x.reqs().len(), x.ls("mods/aa").len()), (false, 1, 0));
    drop(h);
    x.fin().await;
}

// П7: ядро умерло — помощник получает SIGKILL; группа у него своя. Мутации: без
// `PR_SET_PDEATHSIG` → 0; без `process_group` → чужая группа — красный.
#[tokio::test]
async fn fetch_dies_with_core_p7() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch(&format!(
        r#"exec perl -e 'my $s = pack("i", 0); syscall({}, {}, $s); print STDERR unpack("i", $s), " ", getpgrp(0) == $$ ? "своя" : "чужая"; exit 1'"#,
        libc::SYS_prctl,
        libc::PR_GET_PDEATHSIG
    ));
    assert_eq!(x.install("aa").await.unwrap().message, "9 своя");
    x.fin().await;
}

// `ENOSPC` у самого ядра — тоже `no_space` (B9). Мутации: всё — `internal`; текст
// системы → красный.
#[tokio::test]
async fn install_enospc_is_no_space_b9() {
    let e = files(|| Err::<(), _>(io::Error::from_raw_os_error(libc::ENOSPC))).await.unwrap_err();
    assert_eq!((e.code, e.message.as_str()), (Code::NoSpace, "закончилось место"));
    let e = files(|| Err::<(), _>(io::Error::from_raw_os_error(libc::EACCES))).await.unwrap_err();
    assert_eq!((e.code, e.message), (Code::Internal, io::Error::from_raw_os_error(libc::EACCES).to_string()));
}

// Мутации: модуль без архива под это ядро → 202; занятость не проверяется → 202; `mods`
// создаётся до проверок — красный.
#[tokio::test]
async fn install_route_statuses() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        Vec::new()
    })
    .await;
    for n in ["zz", "cc", "..%2fx", "%2e%2e", "AA"] {
        let (s, v) = x.call("POST", &format!("/api/modules/{n}/install"), "").await;
        assert_eq!((s, &v["code"]), (404, &json!("not_found")), "{n}");
    }
    assert!(!x.has("mods") && x.inst.view().operation.is_none());
    x.fetch(&format!("echo x > \"$D/at\"; read g < \"$D/gate\"\n{GOT}"));
    assert_eq!(x.call("POST", "/api/modules/aa/install", "").await, (202, Value::Null));
    x.line("at").await;
    for n in ["aa", "bb"] {
        let (s, v) = x.call("POST", &format!("/api/modules/{n}/install"), "").await;
        assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
    }
    let (_, v) = x.call("GET", "/api/modules/catalog", "").await;
    assert_eq!(v["operation"], json!({"id": x.inst.view().id, "name": "aa", "kind": "install", "cancellable": false, "steps": []}));
    assert!(!v.to_string().contains("SECRET"));
    x.gate();
    assert_eq!(x.done("aa").await, None);
    x.fresh("aa");
    assert!(crate::log::take_lines().iter().all(|l| !l.contains("SECRET")));
    x.fin().await;
}

// П12: и сам модуль из `--module`, и он же — чужой зависимостью. Мутации: без отказа → 202;
// зависимость из флага ставится → запрос `aa` — красный.
#[cfg(feature = "dev")]
#[tokio::test]
async fn install_flag_module_409() {
    let mut x = ix(|d| {
        for n in ["aa", "bb"] {
            tree(d, n, |_| {});
        }
        vec![Found::Ok(Installed { source: Source::Flag, ..put(d, "aa", "exit 0", |m| m.version = "0.1".into()) })]
    })
    .await;
    let (s, v) = x.call("POST", "/api/modules/aa/install", "").await;
    assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
    assert!(!x.row("aa").await.unwrap()["actions"].as_array().unwrap().contains(&json!("install")));
    // Файлы не наши: места они не занимают.
    assert_eq!(x.catalog().await["installed"], json!({}));
    assert_eq!(x.install("bb").await, None);
    assert_eq!(x.fetched(), ["bb"]);
    x.fin().await;
}
