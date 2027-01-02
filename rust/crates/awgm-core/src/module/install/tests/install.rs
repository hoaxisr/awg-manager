//! Тесты установки модуля из каталога.

use super::*;
use crate::module::Broken;

// В1, П8. Мутации: без отбора по `ARCH` → `cc` в ответе; `installed` всегда `true`; `errors` не
// отдаётся; без операции `operation` нет в ответе; группа — константа; `diskBytes` — `size`; сторонний
// не посчитан; место установленного — из каталога выпуска; `replacedBytes` с манифестом → красный.
#[tokio::test]
async fn catalog_route_shape() {
    let mut x = ix(|d| {
        let foo = put_at(d, "x-foo", "0.4.1", "exit 0", |m| {
            third(m, "0.4.1");
            m.contract = Some(awgm_proto::CONTRACT - 1);
        });
        vec![asleep(d, "aa", "exit 1"), Found::Ok(foo)]
    })
    .await;
    std::fs::write(x.d.join("space"), "5000").unwrap();
    let row = |n: &str, req: Value, installed: bool| {
        let mut v = json!({"name": n, "title": {"ru": format!("М {n}"), "en": n}, "description": {"ru": "о", "en": "d"}, "group": "rules", "requires": req,
            "routes": [], "version": crate::VERSION, "size": 7, "unpackedSize": 9, "diskBytes": 9, "installed": installed, "update": installed});
        if installed {
            v["installedVersion"] = json!("0.9");
        }
        v
    };
    let modules = |aa: bool| json!([row("aa", json!([]), aa), row("bb", json!(["aa"]), false)]);
    let mods = x.d.join("mods");
    let disk = |v: &str| {
        let (all, own) = (bytes(mods.join(v)), std::fs::metadata(mods.join(v).join("manifest.json")).unwrap().len());
        assert!(own > 0 && own < all);
        json!({"diskBytes": all, "replacedBytes": all - own})
    };
    // Сторонний положен без `origin.json` — ссылки для «Обновить» нет.
    let foo = || {
        let mut v = disk("x-foo/0.4.1");
        v["relink"] = json!(true);
        v
    };
    let both = || json!({"aa": disk("aa/0.9"), "x-foo": foo()});
    let before = both();
    assert_ne!(before["aa"], before["x-foo"]);
    let want = |aa: bool, errors: Value, disk: Value| json!({"modules": modules(aa), "external": [], "receivedAt": null, "catalogError": null, "operation": null, "errors": errors, "pending": null, "probeError": null, "freeBytes": 5000, "reserveBytes": 4 << 20, "installed": disk});
    assert_eq!(x.call("GET", "/api/modules/catalog", "").await, (200, want(true, json!({}), before)));
    let e = x.uninstall("aa", Settings::Keep, false).await.unwrap();
    assert_eq!(x.call("GET", "/api/modules/catalog", "").await, (200, want(true, json!({"aa": {"kind": "uninstall", "force": true, "settings": "keep", "code": "hook_failed", "message": e.message}}), both())));
    assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
    assert_eq!(x.call("GET", "/api/modules/catalog", "").await, (200, want(false, json!({}), json!({"x-foo": foo()}))));
    x.fin().await;
}

// П8. Место неизвестно — это не «места нет», и накопитель считается не ubifs. Мутации: 0 вместо `null`;
// неизвестное — ubifs; ubifs не делится у каталога, у установленного или у ждущего → красный.
#[tokio::test]
async fn catalog_free_unknown_is_null() {
    let mut x = ix(|d| vec![asleep(d, "aa", "exit 0")]).await;
    x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    assert_eq!(x.probe(URL).await, None);
    let all = bytes(x.d.join("mods/aa/0.9"));
    let replaced = all - std::fs::metadata(x.d.join("mods/aa/0.9/manifest.json")).unwrap().len();
    let seen = |v: Value| (v["freeBytes"].clone(), v["modules"][0]["diskBytes"].clone(), v["installed"]["aa"].clone(), v["pending"]["diskBytes"].clone());
    File::create(x.d.join("ubifs")).unwrap();
    assert_eq!(seen(x.catalog().await), (Value::Null, json!(9), json!({"diskBytes": all, "replacedBytes": replaced}), json!(900)));
    // Место, пока скачанное ждёт.
    std::fs::write(x.d.join("space.staged"), "5000").unwrap();
    assert_eq!(seen(x.catalog().await), (json!(5000), json!(4), json!({"diskBytes": all / 2, "replacedBytes": replaced / 2}), json!(450)));
    x.fin().await;
}

// B6, B17. Мутации: запуск помощника с адресом в argv; stdin не закрыт → висит; шаги без
// зрителей или не в порядке; без инвалидации `installed`; `bin` остаётся 0644 → модуль не
// запустился — красный.
#[tokio::test]
async fn install_b6_lays_out_and_starts() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        Vec::new()
    })
    .await;
    let panel = x.w.bus.subscribe(SubKind::Panel);
    assert_eq!(x.call("POST", "/api/modules/aa/install", "").await, (202, Value::Null));
    assert_eq!(x.inst.view().operation, Some((Some(name("aa")), "install")));
    let (mut steps, mut installed, mut starts, mut end) = (Vec::new(), 0, 0, 0);
    while end < 2 {
        match &*x.tap.recv().await.unwrap() {
            Event::Stream { name, data } => {
                assert_eq!((name.as_str(), &data["name"]), ("modules:progress", &json!("aa")));
                steps.push(json!([data["step"], data["done"], data["total"]]));
            }
            Event::Core(CoreEvent::ModuleChanged { state: ModuleState::Starting, .. }) => starts += 1,
            Event::Core(CoreEvent::ModuleChanged { state, .. }) => {
                // Код выхода `/bin/true` под чужим именем — дело системы: в Alpine это общий бинарь.
                assert!(matches!(state, ModuleState::Stopped | ModuleState::Failed), "{state:?}");
                end += 1;
            }
            e if *e == changed("installed") => installed += 1,
            e if *e == changed("finished") => end += 1,
            _ => {}
        }
    }
    assert_eq!(steps, [json!(["download", 7, 7]), json!(["verify", 0, 0]), json!(["unpack", 9, 9]), json!(["start", 0, 0])]);
    assert_eq!((installed, starts, x.inst.view().errors.len()), (1, 1, 0));
    x.fresh("aa");
    let mode = |f: &str| x.d.join(f).metadata().unwrap().permissions().mode() & 0o7777;
    assert_eq!([mode("mods"), mode("mods/aa"), mode("mods/aa/current/awgm-mod")], [0o755; 3]);
    let home = x.d.join("mods/aa");
    let want = json!({"source": {"url": "https://h/a?key=SECRET"}, "archive": home.join(".archive"), "dir": home.join(".new"),
        "sha256": "0".repeat(64), "size": 7, "maxArchive": 7, "maxUnpacked": 9});
    assert_eq!(x.reqs(), [want]);
    assert_eq!(std::fs::read_to_string(x.d.join("argv")).unwrap(), "module\n");
    assert_eq!(x.row("aa").await.unwrap()["version"], crate::VERSION);
    assert!(crate::log::take_lines().iter().any(|l| l.contains("модуль aa установлен")));
    // Без зрителей хода нет.
    drop(panel);
    x.inst.install("aa").await.unwrap();
    loop {
        match &*x.tap.recv().await.unwrap() {
            Event::Stream { data, .. } => panic!("ход без зрителей: {data}"),
            e if *e == changed("finished") => break,
            _ => {}
        }
    }
    assert_eq!(x.code("aa"), None);
    x.fin().await;
}

// B6. Мутация: `swap_current` до `rename` → висячая ссылка на диске, красный.
#[tokio::test]
async fn install_rename_failure_leaves_no_current() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        std::fs::create_dir_all(d.join("mods/aa")).unwrap();
        std::fs::write(d.join("mods/aa").join(crate::VERSION), "").unwrap();
        Vec::new()
    })
    .await;
    let e = x.install("aa").await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains(crate::VERSION), "{e:?}");
    assert_eq!((x.ls("mods/aa"), x.m.state("aa")), (vec![crate::VERSION.to_owned()], None));
    x.fin().await;
}

// Отказ между `rename` и заменой ссылки: у нового модуля и у прежней версии; та же версия
// ссылку не меняет, и отказать нечему. Мутации: не удалять каталог версии → он на месте;
// менять ссылку всегда → отказ при той же версии — красный.
#[tokio::test]
async fn install_retry_after_swap_failure() {
    // Помеха — при скачивании: прежние остатки установка убирает сама.
    let block = format!("mkdir -p \"${{dir%.new}}.current/x\"\n{GOT}");
    for old in [false, true] {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            if old { vec![Found::Ok(put_at(d, "aa", "0.9", "exit 0", |m| (m.version, m.contract) = ("0.9".into(), None)))] } else { Vec::new() }
        })
        .await;
        x.fetch(&block);
        let e = x.install("aa").await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains(".current"), "{e:?}");
        assert!(!x.has(&format!("mods/aa/{}", crate::VERSION)));
        assert_eq!(x.link("aa").as_deref(), old.then_some("0.9"));
        assert_eq!(x.has("mods/aa/0.9/run.sh"), old);
        // Помеха убрана вместе с остатками.
        assert!(!x.has("mods/aa/.current") && !x.has("mods/aa/.new"));
        x.fetch(GOT);
        assert_eq!(x.install("aa").await, None);
        x.fresh("aa");
        x.fin().await;
    }
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        own(d, "aa", "exit 0")
    })
    .await;
    x.fetch(&block);
    assert_eq!(x.install("aa").await, None);
    x.fresh("aa");
    x.fin().await;
}

/// Каталог работающего `aa` унесён в `mods/out`, на его месте — ссылка; рядом с файлами
/// версии — чужой файл с точкой.
pub(super) fn away(x: &Ix) {
    std::fs::rename(x.d.join("mods/aa"), x.d.join("mods/out")).unwrap();
    std::os::unix::fs::symlink("out", x.d.join("mods/aa")).unwrap();
    std::fs::write(x.d.join("mods/out/.keep"), "k").unwrap();
}

// `<имя>` — ссылка: ядро по ней не ходит ни ставить, ни убирать, ни срезать; модуль работает.
// Мутации: не смотреть, что это каталог → срез: `run.sh` нет, процесс снят; смотреть позже
// `claim` и среза → то же; `discard` по ссылке → `.keep` нет — красный.
#[tokio::test]
async fn install_symlinked_home_refused() {
    for short in [false, true] {
        let mut x = ix(|d| {
            tree(d, "aa", |_| {});
            own(d, "aa", RUN)
        })
        .await;
        let pid = x.running_holder("aa").await;
        away(&x);
        let ver = format!("mods/out/{}", crate::VERSION);
        let before = (x.ls("mods/out"), x.ls(&ver));
        if short {
            std::fs::write(x.d.join("space"), (15 + disk::SPACE_RESERVE).to_string()).unwrap();
        }
        let e = x.install("aa").await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains("mods/aa — не каталог"), "{e:?}");
        assert_eq!(((x.ls("mods/out"), x.ls(&ver)), x.reqs().len()), (before, 0), "short: {short}");
        assert_eq!((x.m.pid("aa"), alive(pid), x.right().as_deref()), (Some(pid), true, Some("aa")));
        x.fin().await;
    }
}

// Остаток, который старт ядра не убрал (отказ удаления). Мутация: не убирать до скачивания →
// распаковка попадает в остаток, `bad_archive`, красный.
#[tokio::test]
async fn install_clears_leftover_before_fetch() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        let home = d.join("mods/aa");
        std::fs::create_dir_all(&home).unwrap();
        std::os::unix::fs::symlink("1.0-real", home.join("1.0")).unwrap();
        std::os::unix::fs::symlink("1.0", home.join("current")).unwrap();
        disk::sweep(&d.join("mods"));
        std::fs::create_dir_all(home.join(".new/half")).unwrap();
        std::fs::write(home.join(".archive"), "half").unwrap();
        disk::find(&d.join("mods")).unwrap()
    })
    .await;
    x.fetch(&format!("ls -A \"${{dir%/.new}}\" >> \"$D/log\"\n{GOT}"));
    assert_eq!(x.install("aa").await, None);
    assert_eq!(x.log(), ["1.0", "current"]);
    assert_eq!((x.link("aa").as_deref(), x.m.manifest("aa").is_some()), (Some(crate::VERSION), true));
    x.fin().await;
}

// Ядро останавливается, когда новая версия уже на месте: установка доходит до конца, модуль
// запустит следующий старт. Мутация: `Closed` от `replace` — отказ → красный.
#[tokio::test]
async fn install_finishes_while_core_stops() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        own(d, "aa", RUN)
    })
    .await;
    let pid = x.running_holder("aa").await;
    x.fetch(&format!("{GOT}: > \"$D/got\""));
    x.inst.install("aa").await.unwrap();
    // До `replace` ещё уборка в своём потоке.
    while !x.has("got") || x.has("mods/aa/.new") {
        tokio::task::yield_now().await;
    }
    let (i, m) = (x.inst.clone().shutdown(), x.m.clone().shutdown());
    tokio::join!(i, m);
    assert_eq!((x.inst.view().errors.len(), alive(pid), x.m.pid("aa")), (0, false, None));
    x.fresh("aa");
}

// B17. Мутации: любой код → `download_failed`; `.new` не убирается; журнал без `escape` —
// красный.
#[tokio::test]
async fn install_fetch_exit_codes_map_b17() {
    let mut x = ix(|d| {
        tree(d, "aa", |_| {});
        Vec::new()
    })
    .await;
    for (exit, code) in [(10, Code::DownloadFailed), (11, Code::HashMismatch), (12, Code::BadArchive), (13, Code::NoSpace), (14, Code::DownloadFailed), (1, Code::Internal)] {
        x.fetch(&format!("mkdir \"$dir\"; : > \"${{dir%.new}}.archive\"; printf 'h: причина {exit}\\033\\n' >&2; exit {exit}"));
        let e = x.install("aa").await.unwrap();
        assert_eq!((e.code, e.message.as_str()), (code, format!("h: причина {exit}\u{1b}").as_str()));
        assert_eq!(x.ls("mods/aa"), Vec::<String>::new());
        let log = x.errors();
        assert!(matches!(&log[..], [l] if l.contains(&format!("модуль aa: установка: h: причина {exit}\\u{{1b}}"))), "{log:?}");
    }
    // Причины нет — код или сигнал.
    for (sh, why) in [("exit 3", "код 3"), ("kill -9 $$", "сигнал 9")] {
        x.fetch(sh);
        let e = x.install("aa").await.unwrap();
        assert!(e.code == Code::Internal && e.message.contains(why), "{e:?}");
    }
    x.fetch(GOT);
    std::fs::rename(x.d.join("awgm-fetch"), x.d.join("away")).unwrap();
    let e = x.install("aa").await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains("awgm-fetch"), "{e:?}");
    std::fs::rename(x.d.join("away"), x.d.join("awgm-fetch")).unwrap();
    assert_eq!(x.install("aa").await, None);
    x.fresh("aa");
    x.fin().await;
}

// Мутации: читать stderr после stdout → висит; не дочитывать сверх предела → висит; без
// предела → длиннее 4 КиБ, красный.
#[tokio::test]
async fn install_stderr_flood_does_not_block() {
    let mut x = ix(|_| Vec::new()).await;
    x.fetch("head -c 1048576 /dev/zero | tr '\\0' '\\377' >&2 || exit 9\necho 'download 1 7'; exit 10");
    let e = x.install("aa").await.unwrap();
    assert!(e.code == Code::DownloadFailed && (1..=4096).contains(&e.message.len()), "{:?} {}", e.code, e.message.len());
    x.fin().await;
}

// B8. Мутации: имя, версия или `origin.json` не проверяются → модуль установлен, красный.
#[tokio::test]
async fn install_manifest_mismatch_is_bad_archive_b8() {
    let mut x = ix(|_| Vec::new()).await;
    let bad: [fn(&Path); 3] = [
        |d| tree(d, "aa", |m| m.name = name("bb")),
        |d| tree(d, "aa", |m| m.version = "0.0.1".into()),
        |d| {
            tree(d, "aa", |_| {});
            std::fs::write(d.join("tree/aa/origin.json"), "{}").unwrap();
        },
    ];
    for (f, why) in bad.into_iter().zip(["имя bb", "0.0.1", "origin.json"]) {
        f(&x.d);
        let e = x.install("aa").await.unwrap();
        assert!(e.code == Code::BadArchive && e.message.contains(why), "{e:?}");
        assert_eq!((x.ls("mods/aa"), x.m.state("aa")), (vec![], None));
    }
    x.fin().await;
}

// Повреждённая зависимость версии выпуска — не «уже стоит». Мутация: `ready` смотрит одну версию → запрос один, `bb`,
// красный.
#[tokio::test]
async fn install_replaces_broken_dependency() {
    let mut x = ix(|d| {
        for n in ["aa", "bb"] {
            tree(d, n, |_| {});
        }
        vec![Found::Broken(Broken { name: name("aa"), version: Some(crate::VERSION.into()), reason: "x".into() })]
    })
    .await;
    assert_eq!(x.install("bb").await, None);
    assert_eq!(x.fetched(), ["aa", "bb"]);
    x.fin().await;
}
