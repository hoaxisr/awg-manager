//! Тесты отказов и краёв снятия модуля.

use super::*;

// B23, R004. Мутация: удалять каталог данных или всё с именем `aa*` → `aa2.json` или чужие
// файлы исчезли, красный.
#[tokio::test]
async fn uninstall_delete_settings_removes_only_own_file() {
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", "exit 0", |_| {}))]).await;
    std::fs::write(x.d.join("data/aa2.json"), "{}").unwrap();
    assert_eq!(x.uninstall("aa", Settings::Delete, true).await, None);
    x.gone().await;
    let left = ["aa.json", "aa2.json", "bb.json", "amneziawg.ko"].map(|f| x.has(&format!("data/{f}")));
    assert_eq!(left, [false, true, true, true]);
    x.fin().await;
}

// Review Focus 6. Мутации: продолжать после отказа → модуля нет; одна ошибка на всех (или
// начало операции стирает чужие) → `aa` стёрта операцией над `bb`; начало не стирает свою →
// отказ виден и после удачи — красный.
#[tokio::test]
async fn uninstall_hook_failure_keeps_module() {
    let fails = "[ -e \"$D/ok\" ] || { echo 'E не вышло' >&2; exit 1; }";
    let mut x = ix(|d| ["aa", "bb"].map(|n| Found::Ok(put(d, n, &with_hook(RUN, fails), |_| {}))).into()).await;
    x.running_holder("aa").await;
    let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
    assert_eq!((e.code, e.details.is_none()), (Code::HookFailed, true));
    // Причина — в журнале один раз, строкой владельца.
    let log = x.errors();
    assert!(matches!(&log[..], [a, b] if a.contains("не вышло") && b.contains("хук удаления") && b.contains(&e.message)), "{log:?}");
    assert_eq!((x.right().as_deref(), x.removals(), x.has(HOOK_FILE)), (Some("aa"), 0, true));
    x.intact("aa").await;
    assert_eq!(x.uninstall("bb", Settings::Keep, false).await.map(|e| e.code), Some(Code::HookFailed));
    assert_eq!(x.inst.view().errors.get(&name("aa")).map(|f| &f.error), Some(&e));
    File::create(x.d.join("ok")).unwrap();
    assert_eq!(x.uninstall("aa", Settings::Keep, false).await, None);
    assert_eq!(x.inst.view().errors.keys().map(ModuleName::as_str).collect::<Vec<_>>(), ["bb"]);
    x.gone().await;
    x.fin().await;
}

// Q3. Мутация: хук и с `force` → след в журнале, красный.
#[tokio::test]
async fn uninstall_force_skips_hook_q3() {
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, NO_HOOK), |_| {}))]).await;
    x.running_holder("aa").await;
    assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
    assert_eq!((x.log(), x.removals()), (vec![], 1));
    x.gone().await;
    x.fin().await;
}

// В6: и интерфейс, и файл хука (каталог `x.d` не прочитать и от root — `ELOOP`). Мутации:
// отказ всегда лишь `W` → модуля нет без `force`; отказ всегда останавливает → модуль есть
// после `force` — красный. Текст отказа NDMS строку журнала не рвёт: без `escape` (в `E` или в
// `W`) — красный.
#[tokio::test]
async fn uninstall_label_failure_stops_unless_forced_v6() {
    for (ndms, code, why) in [(true, Code::NdmsRejected, r"boom\nE подделка\u{1b}"), (false, Code::Internal, "ndm/x.d: ")] {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
        if ndms {
            x.f.rule(&forms::remove("Wireguard1").to_string(), Reply::Status("boom\nE подделка\u{1b}"));
        } else {
            std::os::unix::fs::symlink("x.d", x.d.join("ndm/x.d")).unwrap();
        }
        x.running_holder("aa").await;
        let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
        assert_eq!(e.code, code, "{e:?}");
        let log = x.errors();
        assert!(matches!(&log[..], [l] if l.contains("модуль aa: удаление:") && l.contains(why)), "{log:?}");
        assert_eq!(x.right().as_deref(), Some("aa"));
        x.intact("aa").await;
        assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
        let warn: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ") && l.contains("удаление продолжено")).collect();
        assert!(matches!(&warn[..], [l] if l.contains(why)), "{warn:?}");
        x.gone().await;
        x.fin().await;
    }
}

// B14, R018. Мутации: без `force` — отказ хука; право остаётся → красный.
#[tokio::test]
async fn uninstall_broken_skips_hook() {
    let mut x = ix(|d| {
        std::fs::create_dir_all(d.join("mods/aa/1.0")).unwrap();
        std::os::unix::fs::symlink("1.0", d.join("mods/aa/current")).unwrap();
        disk::find(&d.join("mods")).unwrap()
    })
    .await;
    x.w.store.update(|c| {
        c.exclusive.insert("routing".into(), name("aa"));
        Ok::<(), ()>(())
    }).await.unwrap();
    assert_eq!(x.row("aa").await.unwrap()["actions"], json!(["install", "uninstall"]));
    assert_eq!(x.uninstall("aa", Settings::Keep, false).await, None);
    assert_eq!((x.right(), x.removals(), x.has(HOOK_FILE), x.has("data/aa.json")), (None, 1, false, true));
    x.gone().await;
    x.fin().await;
}

// Q6; и с `force`. Мутация: без проверки → 202, красный.
#[tokio::test]
async fn uninstall_dependents_409_q6() {
    let mut x = ix(|d| {
        vec![Found::Ok(put(d, "aa", &with_hook(RUN, NO_HOOK), |_| {})), Found::Ok(put(d, "bb", "exit 0", |m| m.requires.modules = vec![name("aa")]))]
    })
    .await;
    let pid = x.running_holder("aa").await;
    assert_eq!(x.inst.uninstall("aa", Settings::Keep, false).await, Err(Refused::Dependents(vec![name("bb")])));
    let (s, v) = x.call("POST", "/api/modules/aa/uninstall", r#"{"settings":"delete","force":true}"#).await;
    assert_eq!((s, &v["code"], &v["details"]), (409, &json!("conflict"), &json!({"dependents": ["bb"]})), "{v}");
    assert!(x.inst.view().operation.is_none());
    assert_eq!((x.m.state("aa"), x.m.pid("aa"), alive(pid)), (Some(ModuleState::Running), Some(pid), true));
    // Зависящий удалён — можно.
    assert_eq!(x.uninstall("bb", Settings::Keep, true).await, None);
    assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
    x.gone().await;
    x.fin().await;
}

// B5. Мутации: без проверки идущей → второй принят; операция — в самом запросе → снята вместе
// с ним, второй принят — красный.
#[tokio::test]
async fn uninstall_second_is_409_b5() {
    let hook = "echo hook > \"$D/at\"; read x < \"$D/gate\"";
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook("exit 0", hook), |_| {})), Found::Ok(put(d, "bb", "exit 0", |_| {}))]).await;
    let req = Request::post("/api/modules/aa/uninstall").body(Body::from(r#"{"settings":"keep"}"#)).unwrap();
    let first = tokio::spawn(x.app.clone().oneshot(req));
    assert_eq!(x.line("at").await, "hook");
    // Клиент ушёл, ответ не дочитан.
    first.abort();
    let _ = first.await;
    for n in ["aa", "bb"] {
        assert_eq!(x.inst.uninstall(n, Settings::Keep, true).await, Err(Refused::Busy));
        let (s, v) = x.call("POST", &format!("/api/modules/{n}/uninstall"), r#"{"settings":"keep"}"#).await;
        assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
    }
    let (_, v) = x.call("GET", "/api/modules/catalog", "").await;
    assert_eq!(v["operation"], json!({"id": x.inst.view().id, "name": "aa", "kind": "uninstall", "cancellable": false, "steps": []}));
    x.gate();
    assert_eq!(x.done("aa").await, None);
    x.gone().await;
    assert!(x.has("mods/bb/current"));
    x.fin().await;
}

// Review Focus 7: имя ищется в реестре, до диска оно не доходит. Мутации: принимать годное имя
// без записи в реестре → `zz` 202; лишнее поле тела не отвергается → 202 — красный.
#[tokio::test]
async fn uninstall_bad_name_touches_nothing() {
    let x = ix(|d| vec![Found::Ok(put(d, "aa", "exit 0", |_| {}))]).await;
    std::fs::create_dir_all(x.d.join("mods/zz/1.0")).unwrap();
    std::os::unix::fs::symlink("1.0", x.d.join("mods/zz/current")).unwrap();
    for n in ["../x", "%2e%2e", "..%2fdata", ".", "a".repeat(17).as_str(), "zz", "AA"] {
        let (s, _) = x.call("POST", &format!("/api/modules/{n}/uninstall"), r#"{"settings":"delete","force":true}"#).await;
        assert_eq!(s, 404, "{n}");
    }
    for n in ["..", "../data", "", "zz"] {
        assert_eq!(x.inst.uninstall(n, Settings::Delete, true).await, Err(Refused::NotFound), "{n:?}");
    }
    // Без `settings` и с чужим полем — 400: выбор делает пользователь (B23).
    for b in ["{}", "", r#"{"settings":"all"}"#, r#"{"settings":"keep","forse":true}"#] {
        assert_eq!(x.call("POST", "/api/modules/aa/uninstall", b).await.0, 400, "{b}");
    }
    assert!(x.inst.view().operation.is_none() && x.has("mods/zz/1.0") && x.has("mods/aa/current/run.sh"));
    assert!(x.has("data/aa.json") && x.has(HOOK_FILE));
    x.fin().await;
}

// П12. Мутация: `FLAG` не возвращается → 202, красный.
#[cfg(feature = "dev")]
#[tokio::test]
async fn uninstall_flag_module_409() {
    let x = ix(|d| vec![Found::Ok(Installed { source: Source::Flag, ..put(d, "aa", "exit 0", |_| {}) })]).await;
    let (s, v) = x.call("POST", "/api/modules/aa/uninstall", r#"{"settings":"keep","force":true}"#).await;
    assert_eq!((s, &v["code"], &v["message"]), (409, &json!("conflict"), &json!("компонент задан флагом --module: не ставится и не снимается")));
    assert!(x.has("mods/aa/current/run.sh") && x.inst.view().operation.is_none());
    assert!(!x.row("aa").await.unwrap()["actions"].as_array().unwrap().contains(&json!("uninstall")));
    x.fin().await;
}

// `<имя>` — ссылка: удаление за неё не ходит и с `force`. Мутация: не смотреть, что это каталог
// → процесс снят, `current` за ссылкой удалён, красный.
#[tokio::test]
async fn uninstall_symlinked_home_untouched() {
    let mut x = ix(|d| own(d, "aa", RUN)).await;
    let pid = x.running_holder("aa").await;
    away(&x);
    let e = x.uninstall("aa", Settings::Delete, true).await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains("mods/aa — не каталог"), "{e:?}");
    assert_eq!((x.m.pid("aa"), alive(pid), x.right().as_deref()), (Some(pid), true, Some("aa")));
    assert_eq!(x.ls("mods/out"), [".keep", crate::VERSION, "current"]);
    assert!(x.has("data/aa.json") && x.has(HOOK_FILE));
    x.fin().await;
}

// `current` — настоящий каталог: не наша раскладка. Не тронуто ничего, модуль работает.
// Мутация: без `check_layout` → процесс снят, право стёрто, красный.
#[tokio::test]
async fn uninstall_real_directory_current_untouched() {
    let mut x = ix(|d| {
        let i = put(d, "aa", &with_hook(RUN, NO_HOOK), |_| {});
        std::fs::remove_file(d.join("mods/aa/current")).unwrap();
        std::fs::rename(d.join("mods/aa/1.0"), d.join("mods/aa/current")).unwrap();
        vec![Found::Ok(i)]
    })
    .await;
    let pid = x.running_holder("aa").await;
    let e = x.uninstall("aa", Settings::Delete, true).await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains("mods/aa/current — каталог, а не ссылка"), "{e:?}");
    assert_eq!((x.m.pid("aa"), alive(pid), x.right().as_deref(), x.removals()), (Some(pid), true, Some("aa"), 0));
    assert!(x.has("mods/aa/current/run.sh") && x.has("data/aa.json") && x.has(HOOK_FILE));
    x.fin().await;
}

fn ofd(f: &File, kind: libc::c_int) {
    // SAFETY: `flock` — POD; указатель на живую переменную, дескриптор открыт.
    let rc = unsafe {
        let mut l: libc::flock = std::mem::zeroed();
        l.l_type = kind as _;
        libc::fcntl(std::os::fd::AsRawFd::as_raw_fd(f), libc::F_OFD_SETLK, &mut l)
    };
    assert_eq!(rc, 0);
}

// Прежний процесс не снялся (`Conflict`) или его не проверить (`Io`): файлы не тронуты и с
// `force`, причина — готовая, а не «действие не применимо». Мутация: `refusal` с `Conflict` →
// красный.
#[tokio::test]
async fn uninstall_unconfirmed_prior_touches_nothing() {
    for io in [false, true] {
        let mut x = ix(|d| vec![Found::Ok(put(d, "aa", "[ -e \"$D/ok\" ] || exit 0; echo up > \"$AWGM_MODULE_DIR/up\"; exec sleep 1000", |_| {}))]).await;
        x.until("aa", ModuleState::Stopped).await;
        let lock = x.d.join("run/mod-aa.lock");
        let held = if io {
            std::os::unix::fs::symlink(&lock, &lock).unwrap();
            None
        } else {
            let f = File::create(&lock).unwrap();
            ofd(&f, libc::F_WRLCK);
            Some(f)
        };
        let e = x.uninstall("aa", Settings::Delete, true).await.unwrap();
        let want = if io { (Code::Internal, "mod-aa.lock") } else { (Code::Conflict, "прежний процесс компонента (pid -1) не завершился") };
        assert!(e.code == want.0 && e.message.contains(want.1), "{e:?}");
        assert_eq!((x.removals(), x.has(HOOK_FILE)), (0, true));
        match held {
            // Явно, а не закрытием: копия дескриптора в `fork` параллельного теста держала бы замок.
            Some(f) => ofd(&f, libc::F_UNLCK),
            None => std::fs::remove_file(&lock).unwrap(),
        }
        File::create(x.d.join("ok")).unwrap();
        // Свободен и цел: следующее занятие проходит.
        drop(x.m.claim("aa").await.unwrap());
        x.intact("aa").await;
        x.fin().await;
    }
}

// Настройки не удалить — модуль остаётся установленным, повтор проходит. Мутация: отказ
// проглочен → модуля нет, а настройки есть, красный.
#[tokio::test]
async fn uninstall_settings_failure_keeps_module() {
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "exit 0"), |_| {}))]).await;
    x.running_holder("aa").await;
    let f = x.d.join("data/aa.json");
    std::fs::remove_file(&f).unwrap();
    std::fs::create_dir(&f).unwrap();
    let e = x.uninstall("aa", Settings::Delete, true).await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains("data/aa.json"), "{e:?}");
    assert_eq!(x.right(), None);
    x.intact("aa").await;
    std::fs::remove_dir(&f).unwrap();
    assert_eq!(x.uninstall("aa", Settings::Delete, false).await, None);
    x.gone().await;
    x.fin().await;
}

// Право не стёрлось: `core.json` не записать. Каталог и настройки целы, повтор проходит. Мутации:
// отказ проглочен; `forget` после `remove_current` или `retire` → `current` нет, красный.
#[tokio::test]
async fn uninstall_forget_failure_keeps_module() {
    let hook = "[ -e \"$D/ok\" ] || { mv \"$D/core.json\" \"$D/core.bak\"; mkdir \"$D/core.json\"; }";
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, hook), |_| {}))]).await;
    x.running_holder("aa").await;
    let e = x.uninstall("aa", Settings::Delete, false).await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains("core.json"), "{e:?}");
    assert_eq!(x.right().as_deref(), Some("aa"));
    x.intact("aa").await;
    std::fs::remove_dir(x.d.join("core.json")).unwrap();
    std::fs::rename(x.d.join("core.bak"), x.d.join("core.json")).unwrap();
    File::create(x.d.join("ok")).unwrap();
    assert_eq!(x.uninstall("aa", Settings::Delete, false).await, None);
    x.gone().await;
    x.fin().await;
}

// `current` не удалить: право уже стёрто (B22, R018), модуль в реестре и свободен, повтор
// проходит. Мутации: отказ проглочен → модуля нет; `forget` позже → право цело — красный.
#[tokio::test]
async fn uninstall_current_failure_keeps_entry() {
    let hook = "[ -e \"$D/ok\" ] || { rm \"$D/mods/aa/current\"; mkdir \"$D/mods/aa/current\"; }";
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, hook), |_| {}))]).await;
    x.running_holder("aa").await;
    let e = x.uninstall("aa", Settings::Keep, false).await.unwrap();
    assert!(e.code == Code::Internal && e.message.contains("mods/aa/current"), "{e:?}");
    assert_eq!((x.right(), x.has("mods/aa/1.0/run.sh")), (None, true));
    std::fs::remove_dir(x.d.join("mods/aa/current")).unwrap();
    std::os::unix::fs::symlink("1.0", x.d.join("mods/aa/current")).unwrap();
    x.intact("aa").await;
    File::create(x.d.join("ok")).unwrap();
    assert_eq!(x.uninstall("aa", Settings::Keep, false).await, None);
    x.gone().await;
    x.fin().await;
}

// Ядро останавливается посреди удаления, хук уже прошёл: операция доходит до конца, иначе
// удалённый модуль числился бы отказом. Мутация: `Closed` от `retire` — отказ → каталог на
// месте, красный.
#[tokio::test]
async fn uninstall_finishes_while_core_stops() {
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook("exit 0", "echo hook > \"$D/at\""), |_| {}))]).await;
    x.until("aa", ModuleState::Stopped).await;
    // Снос меток ждёт конца создания.
    let flight = x.w.ndms.creation_flight().await;
    x.inst.uninstall("aa", Settings::Keep, false).await.unwrap();
    assert_eq!(x.line("at").await, "hook");
    // Хук кончился, и владелец уже ответил установщику.
    while x.m.pid("aa").is_some() {
        tokio::task::yield_now().await;
    }
    let (i, m) = (x.inst.clone().shutdown(), x.m.clone().shutdown());
    assert_eq!(x.inst.uninstall("aa", Settings::Keep, false).await, Err(Refused::Closed));
    drop(flight);
    tokio::join!(i, m);
    assert_eq!((x.inst.view().errors.len(), x.has("mods/aa"), x.removals()), (0, false, 1));
}

// Ядро не останавливается: `Unavailable` — отказ. Мутация: смотреть только код → отказа нет, красный.
#[tokio::test]
async fn uninstall_unavailable_without_stop_is_failure() {
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", "exit 0", |_| {}))]).await;
    x.m.clone().shutdown().await;
    assert_eq!(x.uninstall("aa", Settings::Keep, false).await.map(|e| e.code), Some(Code::Unavailable));
    assert!(matches!(&x.errors()[..], [l] if l.contains("модуль aa: удаление: ")));
    x.fin().await;
}

fn server() -> crate::Server {
    crate::Server::spawn(|rx| async move {
        let _ = rx.await;
        Ok(())
    })
}

// Хук и модуль по SIGTERM не выходят: команда — обоим сразу, SIGKILL обоих — через один `STOP_BOUND`.
// Часы — после SIGTERM обоим: к нему владелец уже взвёл границу. Одного `yield_now` мало: чужой поток
// (SIGCHLD соседнего теста) отмечает владельца разбуженным раньше, чем ставит в очередь.
// Мутации: ждать установщик, потом звать `modules.shutdown()` → модули не закрыты, висит;
// наоборот → установщик не закрыт; прерванное удаление — отказ → красный.
#[tokio::test(start_paused = true)]
async fn halt_stops_installer_and_modules_together() {
    let h = hold();
    let deaf = |f: &str| format!("trap 'echo TERM > \"$D/{f}\"' TERM; echo $$ > \"$D/{f}\"; while :; do sleep 1000 & wait; done");
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook("exit 0", &deaf("at")), |_| {})), Found::Ok(put(d, "bb", &deaf("mods/bb/current/up"), |_| {}))]).await;
    x.line("mods/bb/current/up").await;
    x.until("aa", ModuleState::Stopped).await;
    x.inst.uninstall("aa", Settings::Keep, false).await.unwrap();
    x.line("at").await;
    let pids = ["aa", "bb"].map(|n| x.m.pid(n).unwrap());
    let sock = x.d.join("core.sock");
    let t0 = Instant::now();
    let halted = crate::halt(&x.w.bus, (server(), "HTTP"), x.inst.clone(), x.m.clone(), server(), &sock);
    let (r, ()) = tokio::join!(halted, async {
        tokio::task::yield_now().await;
        assert_eq!(x.inst.uninstall("bb", Settings::Keep, false).await, Err(Refused::Closed));
        assert_eq!(x.m.claim("bb").await.err(), Some(ActionError::Closed));
        for f in ["at", "mods/bb/current/up"] {
            assert_eq!(x.line(f).await, "TERM");
        }
        tokio::time::advance(STOP_BOUND).await;
    });
    assert_eq!((r, t0.elapsed()), (Ok(()), STOP_BOUND));
    assert_eq!(pids.map(alive), [false, false]);
    assert_eq!((x.code("aa"), x.errors()), (None, Vec::new()));
    assert!(x.has("mods/aa/current/run.sh"));
    drop(h);
}

// Не кончаются ни операция, ни модуль: окно одно на обоих, предупреждение — о каждом.
// Мутация: два `timeout` по очереди → два окна, красный.
#[tokio::test(start_paused = true)]
async fn halt_waits_installer_and_modules_in_one_window() {
    let inst = Installer::idle(disk::empty_catalog());
    *lock(&inst.0.hand) = Some(Hand { tx: mpsc::unbounded_channel().0, _stop: watch::channel(()).0, probe: None, apply: None, task: tokio::spawn(std::future::pending()) });
    crate::log::take_lines();
    let t0 = Instant::now();
    let r = crate::halt(&Bus::new("x".into()), (server(), "HTTP"), inst, Modules::stuck(), server(), Path::new("/nonexistent/core.sock")).await;
    assert_eq!((r, t0.elapsed()), (Ok(()), crate::MODULES_DOWN_BOUND));
    let warns: Vec<String> = crate::log::take_lines().into_iter().filter(|l| l.starts_with("W ")).collect();
    assert!(matches!(&warns[..], [a, b] if a.contains("операция над модулем") && b.contains("модули не вышли")), "{warns:?}");
}

/// Модуль прежней версии `0.9`: не запускается, и файлы его не растут.
pub(super) fn asleep(d: &Path, n: &str, hook: &str) -> Found {
    Found::Ok(put_at(d, n, "0.9", &with_hook("exit 0", hook), |m| m.version = "0.9".into()))
}

/// Байты файлов каталога, без вложенных; FIFO — 0.
pub(super) fn bytes(dir: PathBuf) -> u64 {
    std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().metadata().unwrap()).filter(|m| m.is_file()).map(|m| m.len()).sum()
}
