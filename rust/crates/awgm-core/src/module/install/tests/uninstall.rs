//! Тесты снятия модуля: порядок шагов, порты, публикации, право.

use super::*;

// B22, B23. Мутация: `forget` до хука → «права нет», красный. Прочий порядок: снос меток до
// хука → снос виден у ждущего хука; `current` удалён до хука → запускать нечего, висит;
// настройки удаляются при `Keep` → красный.
#[tokio::test]
async fn uninstall_b22_order() {
    let see = "[ -L \"$D/mods/aa/current\" ] && c=есть || c=нет";
    let run = format!("trap '{see}; echo \"TERM: current $c\" >> \"$D/log\"; exit 0' TERM\necho up > \"$AWGM_MODULE_DIR/up\"\nwhile :; do sleep 1000 & wait; done");
    let hook = format!("{see}; grep -q routing \"$D/core.json\" && p=есть || p=нет\necho \"хук: current $c, право $p\" >> \"$D/log\"\necho hook > \"$D/at\"; read x < \"$D/gate\"");
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(&run, &hook), |_| {}))]).await;
    let pid = x.running_holder("aa").await;
    assert_eq!(x.call("POST", "/api/modules/aa/uninstall", r#"{"settings":"keep"}"#).await, (202, Value::Null));
    // О занятости панель узнаёт сразу; действий у занятого нет (В1).
    while *x.tap.recv().await.unwrap() != changed("uninstall") {}
    assert_eq!(x.line("at").await, "hook");
    assert!(!alive(pid));
    assert_eq!((x.removals(), x.has(HOOK_FILE)), (0, true));
    assert_eq!(x.row("aa").await.unwrap()["actions"], json!([]));
    x.gate();
    assert_eq!(x.done("aa").await, None);
    assert_eq!(x.log(), ["TERM: current есть", "хук: current есть, право есть"]);
    assert_eq!((x.removals(), x.has("data/aa.json")), (1, true));
    x.gone().await;
    assert!(crate::log::take_lines().iter().any(|l| l.contains("модуль aa удалён")));
    x.fin().await;
}

// B26. Хук `aa` отказал, модули нужны друг другу: `bb` удалён, `aa` стоит без процесса — его следы
// снимает `unmark_all`, есть модуль на диске или нет. Мутации: выход на первом отказе → `bb`
// остался; `unwrap_or(0)` → паника; отказ не в возврате; настройки удаляются — красный.
#[tokio::test]
async fn remove_all_goes_past_refusal_b26() {
    let needs = |n: &'static str| move |m: &mut Manifest| m.requires.modules = vec![name(n)];
    let x = ix(|d| vec![
        Found::Ok(put(d, "aa", &with_hook("exit 0", "exit 1"), needs("bb"))),
        Found::Ok(put(d, "bb", &with_hook("exit 0", NO_HOOK), needs("aa"))),
    ]).await;
    let cfg = Cfg { modules: x.d.join("mods"), ndm: x.d.join("ndm"), data: x.d.join("data"), catalog: Arc::new(disk::empty_catalog()), fetch: PathBuf::new(), space };
    let ctx = Ctx { cfg, modules: x.m.clone(), exclusive: x.ex.clone(), ports: crate::testutil::ports(&x.w, x.m.clone()), publications: crate::testutil::publications(&x.w, x.m.clone()), guests: Guests::new(x.w.clone(), x.m.clone()), unrestored: x.m.unrestored(x.w.store.clone()), ndms: x.w.ndms.clone(), bus: x.w.bus.clone(), via: None };
    let failed = remove_all(&ctx).await;
    assert_eq!(failed.iter().map(|(n, e)| (n.as_str(), e.code)).collect::<Vec<_>>(), [("aa", Code::HookFailed)]);
    assert!(x.m.pid("aa").is_none() && x.has("mods/aa/current") && !x.has("mods/bb"));
    assert_eq!((x.log(), x.removals(), x.has(HOOK_FILE)), (vec!["хук".to_owned()], 0, true));
    unmark_all(&ctx).await.unwrap();
    assert_eq!((x.removals(), x.has(HOOK_FILE)), (1, false));
    assert!(x.has("data/aa.json") && x.has("data/bb.json"));
    x.fin().await;
}

fn strs<const N: usize>(a: [&str; N]) -> Vec<String> {
    a.map(str::to_owned).into()
}

// B6. Правило, исправленное человеком, остаётся и удалению не мешает. Мутации: `unmark` порты не снимает;
// снимаются и чужие; правленая — отказ → красный.
#[tokio::test]
async fn uninstall_closes_ports() {
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
    x.ports().await;
    x.f.acl(|l, _| {
        let mut edited = port_line("aa", 2056);
        edited["source"] = "203.0.113.5".into();
        edited["source-mask"] = "255.255.255.255".into();
        l.push(edited);
    });
    assert_eq!(x.uninstall("aa", Settings::Keep, false).await, None);
    assert_eq!(x.open(), (strs(["22", "2055", "2056"]), strs(["tcp/2055"])));
    assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("tcp/2056") && l.contains("оставлена")));
    x.gone().await;
    x.fin().await;
}

// Записи туннелей модуля — его настройки, отметка незаконченного восстановления — нет. Мутации: стирать всегда; не
// стирать никогда; стирать и чужие; не стирать отметку → красный.
#[tokio::test]
async fn uninstall_guest_tunnels_follow_settings() {
    for (settings, left) in [(Settings::Keep, vec!["aa:de-1", "bb:de-1"]), (Settings::Delete, vec!["bb:de-1"])] {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |m| m.tunnels = true))]).await;
        let records = json!({"aa:de-1": {"name": "Германия", "kind": "WDTT"}, "bb:de-1": {"name": "Чужой", "kind": "WDTT"}});
        x.w.store.update(move |d| serde_json::from_value(records).map(|r| d.guest_tunnels = r)).await.unwrap();
        x.m.unrestored(x.w.store.clone()).set(&name("aa")).await.unwrap();
        let rows = async |x: &Ix| x.call("GET", "/api/module-tunnels", "").await.1.as_array().unwrap().len();
        assert_eq!(rows(&x).await, 1);
        assert_eq!(x.uninstall("aa", settings, false).await, None);
        x.gone().await;
        assert_eq!(x.w.store.get().guest_tunnels.keys().map(ToString::to_string).collect::<Vec<_>>(), left);
        assert_eq!(rows(&x).await, 0);
        // Установленный заново должен стартовать.
        assert!(x.w.store.get().restoring.is_empty());
        x.fin().await;
    }
}

// Review Focus 5: NDMS отказала или молчит. Без `force` модуль остаётся; с ним — удалён, а порт закрывает
// следующий старт ядра. Мутации: отказ — лишь `W`; отказ останавливает и `force`; заявка при отказе
// стёрта (закрыть порт больше некому) → красный.
#[tokio::test]
async fn uninstall_ports_refused_by_ndms() {
    for (reply, code) in [(Reply::Status("boom"), Code::NdmsRejected), (Reply::Transport, Code::NdmsTimeout)] {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
        x.ports().await;
        x.f.rule("access-list", reply);
        x.running_holder("aa").await;
        let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
        assert_eq!((e.code, e.forcible), (code, true), "{e:?}");
        assert!(e.message.contains("список USER"), "{e:?}");
        assert_eq!(x.open(), (strs(["22", "2053", "2054", "2055"]), strs(["tcp/2053", "tcp/2055"])));
        assert_eq!(x.right().as_deref(), Some("aa"));
        x.intact("aa").await;
        assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
        assert_eq!(x.open().1, strs(["tcp/2053", "tcp/2055"]));
        // M3: модулю, поставленному заново, порт не достанется. Мутация: без `shut` → красный.
        assert_eq!(x.w.store.get().ports.values().map(|c| c.off).collect::<Vec<_>>(), [true, false]);
        assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("удаление продолжено") && l.contains("список USER")));
        x.gone().await;
        x.f.clear_rules();
        let mods = Modules::fixed(vec![(edit(module(&x.d.join("left"), "bb", "exit 0"), |m| m.capabilities = vec![awgm_proto::manifest::Capability::Ports]), None)]);
        let task = crate::testutil::ports(&x.w, mods).start(true);
        let mut snap = x.w.store.subscribe();
        within(snap.wait_for(|c| c.ports.len() == 1)).await.unwrap();
        task.abort();
        assert_eq!(x.open(), (strs(["22", "2055"]), strs(["tcp/2055"])));
        x.fin().await;
    }
}

// B9, Review Focus 3: NDMS отказала или молчит. Без `force` модуль и заявка на месте; с ним модуля и заявок
// нет, запись снимет следующий старт. Мутации: отказ — лишь `W`; отказ останавливает и `force`; `force`
// стирает `owned`; `unmark` без `shut` → красный.
#[tokio::test]
async fn uninstall_publication_refusal_stops_unless_forced() {
    for (reply, code) in [(Reply::Status("boom"), Code::NdmsRejected), (Reply::Transport, Code::NdmsTimeout)] {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
        x.publication().await;
        let was = x.published();
        x.f.rule("proxy", reply);
        x.running_holder("aa").await;
        let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
        assert_eq!((e.code, e.forcible), (code, true), "{e:?}");
        assert!(e.message.contains("публикация cloud"), "{e:?}");
        assert_eq!((x.published(), x.right().as_deref()), (was, Some("aa")));
        x.intact("aa").await;
        assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
        assert_eq!(x.published(), (strs(["cloud"]), json!({"owned": ["cloud"]})));
        assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("удаление продолжено") && l.contains("публикация cloud")));
        x.gone().await;
        x.f.clear_rules();
        crate::testutil::publications(&x.w, Modules::fixed(Vec::new())).start(true).await.unwrap();
        assert_eq!(x.published(), (vec![], json!({})));
        x.fin().await;
    }
}

// Решение контроллера: версия без права `publications` — заявки отзываются сразу. Мутации: без отзыва; отзыв
// и у версии с правом; отказ роутера оставляет заявку → красный.
#[tokio::test]
async fn update_without_right_revokes_publications() {
    for (keeps, refused) in [(true, false), (false, false), (false, true)] {
        let mut x = ix(|d| {
            tree(d, "aa", |m| if keeps { m.capabilities = vec![awgm_proto::manifest::Capability::Publications] });
            own(d, "aa", RUN)
        })
        .await;
        x.publication().await;
        let was = x.published();
        if refused {
            x.f.rule("proxy", Reply::Status("boom"));
        }
        x.fetch(GOT);
        assert_eq!(x.install("aa").await, None);
        let want = match (keeps, refused) {
            (true, _) => was,
            (false, false) => (vec![], json!({})),
            (false, true) => (strs(["cloud"]), json!({"owned": ["cloud"]})),
        };
        assert_eq!(x.published(), want, "{keeps} {refused}");
        if refused {
            assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("публикаций не сняты")));
        }
        x.fin().await;
    }
}

// Версия без права `ports` закрывает порты сразу. Мутации: без отзыва; отзыв и у версии с правом; отказ
// роутера без `shut`; `purge` вместо `forget` — уходит и доступ с интерфейса → красный.
#[tokio::test]
async fn update_without_right_closes_ports() {
    for (keeps, refused) in [(true, false), (false, false), (false, true)] {
        let mut x = ix(|d| {
            tree(d, "aa", |m| if keeps { m.capabilities = vec![awgm_proto::manifest::Capability::Ports] });
            own(d, "aa", RUN)
        })
        .await;
        x.ports().await;
        // Строка `aa`, но не порта.
        x.f.acl(|l, _| {
            let mut access = port_line("aa", 2060);
            access["description"] = "aa: доступ [awgm:aa/s1]".into();
            l.push(access);
        });
        if refused {
            x.f.rule("access-list", Reply::Status("boom"));
        }
        x.fetch(GOT);
        assert_eq!(x.install("aa").await, None);
        let all = (strs(["22", "2053", "2054", "2055", "2060"]), strs(["tcp/2053", "tcp/2055"]));
        let want = if keeps || refused { all } else { (strs(["22", "2054", "2055", "2060"]), strs(["tcp/2055"])) };
        assert_eq!(x.open(), want, "{keeps} {refused}");
        assert_eq!(x.w.store.get().ports.values().map(|c| c.off).filter(|off| *off).count(), usize::from(refused), "{keeps} {refused}");
        if refused {
            assert!(crate::log::take_lines().iter().any(|l| l.starts_with("W ") && l.contains("порты не закрыты")));
        }
        x.fin().await;
    }
}

// R018. Мутация: `remove` не зовёт `forget` → `holder` = aa, красный.
#[tokio::test]
async fn reinstall_after_uninstall_has_no_right_r018() {
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
    x.running_holder("aa").await;
    assert_eq!(x.uninstall("aa", Settings::Keep, false).await, None);
    x.m.adopt(Found::Ok(put(&x.d, "aa", RUN, |_| {}))).unwrap();
    let st = x.ex.get(&name("aa")).await.unwrap();
    assert_eq!((st.group.as_str(), st.holder), ("routing", None));
    x.fin().await;
}
