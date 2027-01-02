//! Тесты операции apply.

use super::*;

/// Установщик с каталогом выпуска для набора: `bb` нужен `aa`, `ee` — `bb`, `gg` — `cc`; у `hh` нет
/// архива под это ядро, и он нужен `ii`. Архивы `aa`…`gg` готовы.
pub(super) async fn set(mods: impl FnOnce(&Path) -> Vec<Found>) -> Ix {
    let other = if disk::ARCH == "mipsel" { "mips" } else { "mipsel" };
    let a = disk::ARCH;
    let c = catalog_of(&[("aa", a, &[]), ("bb", a, &["aa"]), ("cc", a, &[]), ("dd", a, &[]), ("ee", a, &["bb"]), ("gg", a, &["cc"]), ("hh", other, &[]), ("ii", a, &["hh"])]);
    let x = ix_of(c, launch, mods).await;
    for n in ["aa", "bb", "cc", "dd", "ee", "gg"] {
        tree(&x.d, n, |_| {});
    }
    x
}

/// Установленный модуль, который пишет в журнал, что его снимают; `req` — кто ему нужен.
pub(super) fn logged(d: &Path, n: &str, req: &[&str]) -> Found {
    Found::Ok(put(d, n, &with_hook("exit 0", &format!("echo 'снят {n}' >> \"$D/log\"")), |m| m.requires.modules = req.iter().map(|n| name(n)).collect()))
}

/// Помощник пишет в журнал, кого ставят, ждёт `gate` на модуле `n` и отказывает модулю `bad`.
pub(super) fn traced(n: &str, bad: &str) -> String {
    format!("echo \"ставится $n\" >> \"$D/log\"\n[ $n = {n} ] && {{ echo $n > \"$D/at\"; read g < \"$D/gate\"; }}\n{}", refuse(bad))
}

// П3, B11: место освобождается раньше, чем занимается, недостающее ставится само. Мутации: установки
// первыми; без зависимостей; о принятом наборе панели не сказано → висит — красный.
#[tokio::test]
async fn apply_removes_then_installs_in_order() {
    let mut x = set(|d| vec![logged(d, "cc", &[])]).await;
    x.fetch(&format!("[ -L \"$D/mods/cc/current\" ] && c=есть || c=нет\necho \"$n: cc $c\" >> \"$D/log\"\n{GOT}"));
    assert_eq!(x.apply(&["bb"], &[("cc", "keep")]).await.0, 202);
    while *x.tap.recv().await.unwrap() != changed("apply") {}
    x.finished().await;
    assert_eq!(x.log(), ["снят cc", "aa: cc нет", "bb: cc нет"]);
    assert!(!x.has("mods/cc") && x.inst.view().errors.is_empty());
    x.fresh("aa");
    x.fresh("bb");
    x.fin().await;
}

// П4: отказ — раньше любого действия, и прежние отказы целы. Мутация на строку: снять проверку → её
// строка красная.
#[tokio::test]
async fn apply_refusals_change_nothing() {
    let mut x = set(|d| vec![logged(d, "aa", &[]), logged(d, "bb", &["aa"]), logged(d, "cc", &[])]).await;
    x.fetch(&refuse("dd"));
    assert!(x.install("dd").await.is_some());
    let before = x.reqs().len();
    x.fetch(GOT);
    type Case<'a> = (&'a [&'a str], &'a [(&'a str, &'a str)], u16, &'a str, Value);
    let cases: [Case; 13] = [
        (&[], &[], 400, "invalid_body", Value::Null),
        (&["dd", "dd"], &[], 400, "invalid_body", Value::Null),
        (&[], &[("cc", "keep"), ("cc", "delete")], 400, "invalid_body", Value::Null),
        (&["cc"], &[("cc", "keep")], 400, "invalid_body", Value::Null),
        (&["dd", "zz"], &[], 404, "not_found", json!({"name": "zz"})),
        (&["../x"], &[], 404, "not_found", json!({"name": "../x"})),
        (&["hh"], &[], 404, "not_found", json!({"name": "hh"})),
        (&["dd", "ii"], &[], 404, "not_found", json!({"name": "hh"})),
        (&["dd"], &[("cc", "keep"), ("ee", "keep")], 404, "not_found", json!({"name": "ee"})),
        (&["dd", "cc"], &[], 409, "conflict", json!({"name": "cc"})),
        (&["dd"], &[("aa", "keep")], 409, "conflict", json!({"dependents": ["bb"]})),
        (&["dd", "gg"], &[("cc", "keep")], 409, "conflict", json!({"name": "cc"})),
        // По цепочке `ee` → `bb` → `aa` установке мешает снятие `bb`: `aa` нужен только ему.
        (&["ee"], &[("aa", "keep"), ("bb", "keep")], 409, "conflict", json!({"name": "bb"})),
    ];
    for (put, gone, status, code, details) in cases {
        let (s, v) = x.apply(put, gone).await;
        assert_eq!((s, &v["code"], &v["details"]), (status, &json!(code), &details), "{put:?} {gone:?}: {v}");
    }
    for b in [r#"{"install":["dd"]}"#, r#"{"uninstall":[]}"#, r#"{"install":["dd"],"uninstall":[],"force":true}"#,
        r#"{"install":[],"uninstall":[{"name":"cc"}]}"#, r#"{"install":[],"uninstall":[{"name":"cc","settings":"keep","force":true}]}"#] {
        let (s, v) = x.call("POST", "/api/modules/apply", b).await;
        assert_eq!((s, &v["code"]), (400, &json!("invalid_body")), "{b}: {v}");
    }
    let need = 16 + disk::SPACE_RESERVE;
    std::fs::write(x.d.join("space"), (need - 1).to_string()).unwrap();
    let (s, v) = x.apply(&["dd"], &[]).await;
    assert_eq!((s, &v["code"], &v["details"]), (409, &json!("no_space"), &json!({"need": need, "have": need - 1})), "{v}");
    std::fs::remove_file(x.d.join("space")).unwrap();
    let v = x.inst.view();
    assert!(v.operation.is_none() && v.steps.is_empty() && v.errors.contains_key(&name("dd")));
    assert_eq!((x.reqs().len(), x.log()), (before, vec![]));
    // Идёт другая операция.
    x.fetch(&traced("dd", "-"));
    x.inst.install("dd").await.unwrap();
    x.line("at").await;
    let (s, v) = x.apply(&[], &[("cc", "keep")]).await;
    assert_eq!((s, &v["code"], &v["details"]), (409, &json!("conflict"), &Value::Null), "{v}");
    x.gate();
    assert_eq!(x.done("dd").await, None);
    assert_eq!(x.log(), ["ставится dd"]);
    x.fin().await;
}

// B5: автообновление — такая же операция. Мутация: занятость не смотреть → 202, красный.
#[tokio::test]
async fn apply_during_update_409() {
    let mut x = ux(&[("aa", &[]), ("dd", &[])], |d| vec![stale(d, "aa")]).await;
    x.fetch(&traced("aa", "-"));
    x.line("at").await;
    let (s, v) = x.apply(&["dd"], &[]).await;
    assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
    x.gate();
    assert_eq!(x.done("aa").await, None);
    assert_eq!(x.fetched(), ["aa"]);
    x.fin().await;
}

// Пока читался диск, реестр сменился: решает нынешний. Мутация: принять проверенное раньше → `Ok`, красный.
#[test]
fn apply_checks_registry_at_acceptance() {
    // Один поток на файловые шаги: пока он занят, проверка места стоит.
    let rt = tokio::runtime::Builder::new_current_thread().enable_all().max_blocking_threads(1).build().unwrap();
    rt.block_on(async {
        let x = set(|_| Vec::new()).await;
        let h = hold();
        let (inst, put_dd) = (x.inst.clone(), ["dd".to_owned()]);
        let mut a = std::pin::pin!(inst.apply(&put_dd, &[]));
        assert!(std::future::poll_fn(|cx| std::task::Poll::Ready(a.as_mut().poll(cx).is_pending())).await);
        x.m.adopt(Found::Ok(put(&x.d, "dd", "exit 0", |_| {}))).unwrap();
        drop(h);
        assert_eq!(a.await, Err(Refused::Installed(name("dd"))));
        assert!(x.inst.view().operation.is_none());
        x.fin().await;
    });
}

// П12. Мутация: без отказа → 202, красный.
#[cfg(feature = "dev")]
#[tokio::test]
async fn apply_flag_module_409() {
    let x = set(|d| vec![Found::Ok(Installed { source: Source::Flag, ..put(d, "aa", "exit 0", |_| {}) })]).await;
    for (s, v) in [x.apply(&["aa"], &[]).await, x.apply(&["dd"], &[("aa", "keep")]).await] {
        assert_eq!((s, &v["code"]), (409, &json!("conflict")), "{v}");
    }
    assert!(x.has("mods/aa/current/run.sh") && x.inst.view().operation.is_none());
    x.fin().await;
}

// П3. Мутация: порядок запроса → `aa` первым, красный.
#[tokio::test]
async fn apply_removes_dependent_before_needed() {
    let mut x = set(|d| vec![logged(d, "aa", &[]), logged(d, "bb", &["aa"])]).await;
    x.applied(&[], &[("aa", "keep"), ("bb", "keep")]).await;
    assert_eq!((x.log(), x.inst.view().errors.len()), (vec!["снят bb".to_owned(), "снят aa".into()], 0));
    assert!(!x.has("mods/aa") && !x.has("mods/bb"));
    x.fin().await;
}

// Q6 посреди набора: зависящий не снялся — нужный ему остаётся. Мутация: снимать дальше → `aa` удалён,
// красный.
#[tokio::test]
async fn apply_keeps_what_unremoved_needs() {
    let mut x = set(|d| {
        let stuck = put(d, "bb", &with_hook("exit 0", "exit 1"), |m| m.requires.modules = vec![name("aa")]);
        vec![logged(d, "aa", &[]), Found::Ok(stuck), logged(d, "cc", &[])]
    })
    .await;
    x.applied(&[], &[("aa", "keep"), ("bb", "keep"), ("cc", "keep")]).await;
    let e = x.inst.view().errors;
    assert_eq!(e.iter().map(|(n, f)| (n.as_str(), f.error.code)).collect::<Vec<_>>(), [("aa", Code::Conflict), ("bb", Code::HookFailed)]);
    assert_eq!(x.kinds().await, json!({"aa": "uninstall", "bb": "uninstall"}));
    assert_eq!(e[&name("aa")].error.details, Some(json!({"dependents": ["bb"]})));
    assert_eq!((x.log(), x.has("mods/aa/current"), x.has("mods/bb/current")), (vec!["снят cc".to_owned()], true, true));
    x.fin().await;
}

// П4, П8. Мутации: каждый сам по себе → 202 без места; снимаемое не считается → 409 со снятием; сумма
// архивов вместо большего; без правила ubifs → красный.
#[tokio::test]
async fn apply_space_counts_sum_and_freed() {
    // Место освобождается, когда `cc` снят.
    let mut x = set(|d| vec![asleep(d, "cc", "mv \"$D/space.after\" \"$D/space\"")]).await;
    let set = |f: &str, n: u64| std::fs::write(x.d.join(f), n.to_string()).unwrap();
    let (need, freed) = (7 + 9 + 9 + disk::SPACE_RESERVE, bytes(x.d.join("mods/cc/0.9")));
    let refused = |need: u64, have: u64| (409, json!("no_space"), json!({"need": need, "have": have}));
    let short = |(s, v): (u16, Value)| (s, v["code"].clone(), v["details"].clone());
    // Каждому по отдельности хватило бы.
    assert!(need > 16 + disk::SPACE_RESERVE);
    set("space", need - 1);
    assert_eq!(short(x.apply(&["aa", "dd"], &[]).await), refused(need, need - 1));
    set("space", need - freed - 1);
    assert_eq!(short(x.apply(&["aa", "dd"], &[("cc", "keep")]).await), refused(need, need - 1));
    File::create(x.d.join("ubifs")).unwrap();
    assert_eq!(short(x.apply(&["aa", "dd"], &[("cc", "keep")]).await), refused(7 + 4 + 4 + disk::SPACE_RESERVE, need - freed - 1 + freed / 2));
    std::fs::remove_file(x.d.join("ubifs")).unwrap();
    assert!(x.reqs().is_empty() && x.has("mods/cc/current"));
    set("space", need - freed);
    set("space.after", need);
    x.applied(&["aa", "dd"], &[("cc", "keep")]).await;
    assert!(x.inst.view().errors.is_empty() && !x.has("mods/cc"));
    x.fresh("aa");
    x.fresh("dd");
    x.fin().await;
}

// Нужный прежней версии ставится заново: место его файлов, кроме манифеста, освободит замена, как у
// одиночной установки. Мутации: не считать его; считать и манифест; без правила ubifs → красный.
#[tokio::test]
async fn apply_space_counts_replaced() {
    let mut x = set(|d| vec![stale(d, "aa")]).await;
    let set = |n: u64| std::fs::write(x.d.join("space"), n.to_string()).unwrap();
    let old = x.d.join("mods/aa/0.9");
    let freed = bytes(old.clone()) - std::fs::metadata(old.join("manifest.json")).unwrap().len();
    let need = 7 + 9 + 9 + disk::SPACE_RESERVE;
    let refused = |need: u64, have: u64| (409, json!({"need": need, "have": have}));
    let short = |(s, v): (u16, Value)| (s, v["details"].clone());
    assert!(freed > 1);
    set(need - freed - 1);
    assert_eq!(short(x.apply(&["bb"], &[]).await), refused(need, need - 1));
    File::create(x.d.join("ubifs")).unwrap();
    let need_ubifs = 7 + 4 + 4 + disk::SPACE_RESERVE;
    set(need_ubifs - freed / 2 - 1);
    assert_eq!(short(x.apply(&["bb"], &[]).await), refused(need_ubifs, need_ubifs - 1));
    std::fs::remove_file(x.d.join("ubifs")).unwrap();
    assert!(x.reqs().is_empty() && x.has("mods/aa/0.9/run.sh"));
    set(need - freed);
    x.fetch(&format!("printf {need} > \"$D/space\"\n{GOT}"));
    x.applied(&["bb"], &[]).await;
    assert!(x.inst.view().errors.is_empty());
    x.fresh("aa");
    x.fresh("bb");
    x.fin().await;
}

// Снять можно и на полном накопителе. Мутация: запас нужен и без установок → красный.
#[tokio::test]
async fn apply_space_not_summed() {
    let mut x = set(|d| vec![logged(d, "cc", &[])]).await;
    let set = |f: &str, n: u64| std::fs::write(x.d.join(f), n.to_string()).unwrap();
    set("space", 0);
    set("space.staged", disk::SPACE_RESERVE);
    x.applied(&[], &[("cc", "keep")]).await;
    assert!(!x.has("mods/cc") && x.inst.view().errors.is_empty());
    x.fin().await;
}

// Ждущий сторонний удалит установка, которой не хватит места (В2), поэтому его место — в счёт, и ровно
// `pending.diskBytes`; мало и с ним — отказ до удалений. Мутации: не считать ждущего; считать его архив;
// при ждущем не сверять; без правила ubifs; половина от суммы вместо суммы половин → красный.
#[tokio::test]
async fn apply_space_counts_pending() {
    let mut x = set(|d| vec![asleep(d, "cc", "echo снят >> \"$D/log\"; mv \"$D/space.after\" \"$D/space.staged\"")]).await;
    let d = x.d.join("");
    let set = |f: &str, n: u64| std::fs::write(d.join(f), n.to_string()).unwrap();
    let conf = x.d.join("data/cc.json");
    std::fs::create_dir_all(x.d.join("data")).unwrap();
    std::fs::write(&conf, "{}").unwrap();
    let (need, freed) = (7 + 9 + 9 + disk::SPACE_RESERVE, bytes(x.d.join("mods/cc/0.9")));
    x.fetch(&third_archive(&x.d, "x-foo", "0.4.1", 'a'));
    assert_eq!(x.probe(URL).await, None);
    let kept = |x: &Ix| x.pending().is_some() && x.has("mods/.staging/tree/manifest.json") && conf.exists() && x.has("mods/cc/current") && x.log().is_empty() && x.reqs().len() == 1;
    assert!(kept(&x));
    let details = |(s, v): (u16, Value)| (s, v["code"].clone(), v["details"].clone());
    // Число ядра и то, что по каталогу сосчитает панель.
    async fn counted(x: &Ix) -> (u64, u64) {
        let v = x.catalog().await;
        let of = |n: &str| v["modules"].as_array().unwrap().iter().find(|m| m["name"] == n).unwrap()["diskBytes"].as_u64().unwrap();
        let at = |v: &Value| v.as_u64().unwrap();
        (7 + of("aa") + of("dd") + at(&v["reserveBytes"]), at(&v["freeBytes"]) + at(&v["installed"]["cc"]["diskBytes"]) + at(&v["pending"]["diskBytes"]))
    }
    for (ubifs, need, plus) in [(false, need, freed + 900), (true, 7 + 4 + 4 + disk::SPACE_RESERVE, freed / 2 + 450)] {
        if ubifs {
            File::create(x.d.join("ubifs")).unwrap();
        }
        set("space.staged", need - plus - 1);
        assert_eq!(counted(&x).await, (need, need - 1));
        assert_eq!(details(x.apply(&["aa", "dd"], &[("cc", "delete")]).await), (409, json!("no_space"), json!({"need": need, "have": need - 1})));
        assert!(kept(&x) && x.inst.view().operation.is_none());
    }
    std::fs::remove_file(x.d.join("ubifs")).unwrap();
    // Ровно хватает: `cc` снят, ждущий удалён первой же установкой.
    set("space.staged", need - freed - 900);
    set("space.after", need - 900);
    set("space", need);
    x.fetch(GOT);
    x.applied(&["aa", "dd"], &[("cc", "delete")]).await;
    assert_eq!((x.inst.view().errors.len(), x.pending(), conf.exists(), x.has("mods/cc")), (0, None, false, false));
    x.fresh("aa");
    x.fresh("dd");
    x.fin().await;
}

// П5. Мутации: остановка на первом отказе → `dd` нет; `bb` ставится без `aa`; `ee` смотрит только на
// несостоявшееся скачивание → `ee` скачан; без `details` → красный.
#[tokio::test]
async fn apply_failure_keeps_going_and_marks_dependents() {
    let mut x = set(|_| Vec::new()).await;
    x.fetch(&traced("dd", "aa"));
    assert_eq!(x.apply(&["ee", "dd"], &[]).await.0, 202);
    x.line("at").await;
    assert_eq!(x.steps().await, ["aa/install/failed", "bb/install/skipped", "ee/install/skipped", "dd/install/running"]);
    x.gate();
    x.finished().await;
    assert_eq!(x.log(), ["ставится aa", "ставится dd"]);
    x.fresh("dd");
    let e = x.inst.view().errors;
    assert_eq!(e.keys().map(ModuleName::as_str).collect::<Vec<_>>(), ["aa", "bb", "ee"]);
    assert!(e.values().all(|f| f.error.code == Code::DownloadFailed));
    let bb = &e[&name("bb")].error;
    assert_eq!((bb.message.as_str(), &bb.details), ("нужный компонент aa не установлен: E сеть", &Some(json!({"dependency": "aa"}))));
    assert_eq!(e[&name("ee")].error.details, Some(json!({"dependency": "bb"})));
    assert!(!x.has("mods/bb") && !x.has("mods/ee"));
    x.fin().await;
}

// П5. Мутация: отказ удаления останавливает набор → `aa` нет, красный.
#[tokio::test]
async fn apply_hook_failure_recorded_rest_proceeds() {
    let mut x = set(|d| vec![Found::Ok(put(d, "cc", &with_hook("exit 0", "exit 1"), |_| {}))]).await;
    x.applied(&["aa"], &[("cc", "delete")]).await;
    assert_eq!((x.code("cc"), x.inst.view().errors.len(), x.has("mods/cc/current/run.sh")), (Some(Code::HookFailed), 1, true));
    x.fresh("aa");
    x.fin().await;
}

// `kind` — вид самого несделанного шага, а не набора и не того, из-за кого шаг не начат. Мутации: `kind` всегда
// `install` или всегда `uninstall`; без `flatten` → красный.
#[tokio::test]
async fn error_kind_is_own_action() {
    let mut x = set(|d| vec![Found::Ok(put(d, "cc", &with_hook("exit 0", "exit 1"), |_| {}))]).await;
    x.fetch(&refuse("aa"));
    x.applied(&["bb"], &[("cc", "keep")]).await;
    assert_eq!(x.catalog().await["errors"], json!({
        "aa": {"kind": "install", "code": "download_failed", "message": "E сеть"},
        "bb": {"kind": "install", "code": "download_failed", "message": "нужный компонент aa не установлен: E сеть", "details": {"dependency": "aa"}},
        "cc": {"kind": "uninstall", "force": true, "settings": "keep", "code": "hook_failed", "message": "код 1"},
    }));
    // Одиночные: последняя операция над тем же компонентом и задаёт `kind`.
    assert!(x.install("cc").await.is_none() && x.install("aa").await.is_some());
    assert_eq!(x.kinds().await, json!({"aa": "install", "bb": "install"}));
    x.fin().await;
}

// B22, B23: `force` — только у отказа, который «Удалить всё равно» обойдёт, а не по коду: `internal` бывает и
// таким, и нет; `settings` — выбор пользователя. Мутации: `force` — по коду `hook_failed`; снятие по меткам
// не отмечено; `settings` — всегда `keep` → красный.
#[tokio::test]
async fn uninstall_failure_tells_force_and_settings() {
    let mut x = ix(|d| vec![Found::Ok(put(d, "aa", &with_hook(RUN, "[ -e \"$D/ok\" ] || exit 1"), |_| {}))]).await;
    let told = async |x: &mut Ix, settings, force| {
        x.uninstall("aa", settings, force).await;
        let e = x.catalog().await["errors"]["aa"].clone();
        (e["code"].as_str().unwrap_or_default().to_owned(), e["force"].clone(), e["settings"].clone())
    };
    assert_eq!(told(&mut x, Settings::Delete, false).await, ("hook_failed".into(), json!(true), json!("delete")));
    File::create(x.d.join("ok")).unwrap();
    // Файлы хуков не прочитать: `internal`.
    std::os::unix::fs::symlink("x.d", x.d.join("ndm/x.d")).unwrap();
    assert_eq!(told(&mut x, Settings::Keep, false).await, ("internal".into(), json!(true), json!("keep")));
    // Настройки не удалить: тоже `internal`, но `force` не поможет.
    std::fs::remove_file(x.d.join("data/aa.json")).unwrap();
    std::fs::create_dir(x.d.join("data/aa.json")).unwrap();
    for force in [true, false] {
        assert_eq!(told(&mut x, Settings::Delete, force).await, ("internal".into(), json!(!force), json!("delete")));
    }
    std::fs::remove_file(x.d.join("ndm/x.d")).unwrap();
    assert_eq!(told(&mut x, Settings::Delete, false).await, ("internal".into(), json!(false), json!("delete")));
    x.fin().await;
}

// Номер прежнего запуска не повторяется, иначе опоздавшая отмена пришлась бы на чужую операцию. Мутация: с
// нуля → красный.
#[tokio::test]
async fn operation_id_differs_between_starts() {
    let (a, b) = (set(|_| Vec::new()).await, set(|_| Vec::new()).await);
    let (i, j) = (a.inst.view().id, b.inst.view().id);
    assert!(i != j && i.max(j) < 1 << 53, "{i} {j}");
    a.fin().await;
    b.fin().await;
}

// B14: хук запустить нечем — удаление идёт без него, а отказ снятия по меткам остаётся отказом, который
// «Удалить всё равно» обойдёт. `aa` повреждён, `x-foo` чужого контракта, от `dd` остался один манифест; `cc` —
// прежней версии с файлами: его хук идёт. Мутации: хук пропускать только при повреждении, у всех прежних версий или
// всегда; `force` сразу → `aa` нет; отказ меток без `force` в ответе — красный.
#[tokio::test]
async fn apply_hookless_skips_only_hook() {
    let mut x = set(|d| {
        std::fs::create_dir_all(d.join("mods/aa/1.0")).unwrap();
        std::os::unix::fs::symlink("1.0", d.join("mods/aa/current")).unwrap();
        let Found::Ok(i) = third_own(d, "0.4.1", "exit 0", 'a') else { unreachable!() };
        let p = i.dir.join("manifest.json");
        let mut m: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
        (m["contract"], m["new"]) = (json!(awgm_proto::CONTRACT + 1), json!(true));
        std::fs::write(&p, m.to_string()).unwrap();
        for n in ["cc", "dd"] {
            put_at(d, n, "0.9", &with_hook("exit 0", "exit 1"), |m| (m.version, m.contract) = ("0.9".into(), None));
        }
        std::fs::remove_file(d.join("mods/dd/0.9/run.sh")).unwrap();
        disk::find(&d.join("mods")).unwrap()
    })
    .await;
    x.f.rule(&forms::remove("Wireguard1").to_string(), Reply::Status("boom"));
    let mut hookless = Vec::new();
    for n in ["aa", "x-foo", "cc", "dd"] {
        hookless.push(x.row(n).await.unwrap()["hookless"].clone());
    }
    assert_eq!(hookless, [json!(true), json!(true), Value::Null, json!(true)]);
    x.applied(&[], &[("aa", "delete"), ("x-foo", "keep"), ("cc", "keep"), ("dd", "keep")]).await;
    let left = ["aa", "x-foo", "cc", "dd"].map(|n| x.has(&format!("mods/{n}/current")));
    assert_eq!((left, x.has("data/aa.json")), ([true, false, true, false], true));
    let v = x.catalog().await["errors"].take();
    assert_eq!(v.as_object().unwrap().len(), 2, "{v}");
    assert_eq!((&v["aa"]["code"], &v["aa"]["force"], &v["cc"]["code"]), (&json!("ndms_rejected"), &json!(true), &json!("hook_failed")), "{v}");
    assert_eq!(x.uninstall("aa", Settings::Keep, false).await.map(|e| e.code), Some(Code::NdmsRejected));
    assert_eq!(x.uninstall("aa", Settings::Keep, true).await, None);
    assert!(!x.has("mods/aa"));
    x.fin().await;
}

// B23. Мутация: одно значение на всех → красный.
#[tokio::test]
async fn apply_settings_delete_removes_only_named() {
    let mut x = set(|d| vec![logged(d, "aa", &[]), logged(d, "bb", &[])]).await;
    x.applied(&[], &[("aa", "delete"), ("bb", "keep")]).await;
    assert_eq!((x.has("mods/aa"), x.has("mods/bb"), x.has("data/aa.json"), x.has("data/bb.json")), (false, false, false, true));
    x.fin().await;
}

// B17. Мутации: шаг не отмечается; `operation` — весь набор первым шагом; шаги остаются после конца →
// красный.
#[tokio::test]
async fn apply_steps_and_operation_visible() {
    let mut x = set(|d| vec![logged(d, "cc", &[])]).await;
    x.fetch(&traced("aa", "-"));
    assert_eq!(x.apply(&["bb"], &[("cc", "keep")]).await.0, 202);
    let v = x.inst.view();
    assert_eq!((v.operation, v.steps.len()), (Some((Some(name("cc")), "uninstall")), 3));
    x.line("at").await;
    assert_eq!(x.steps().await, ["cc/uninstall/done", "aa/install/running", "bb/install/pending"]);
    let op = x.catalog().await["operation"].clone();
    assert_eq!((&op["name"], &op["kind"], &op["cancellable"], &op["steps"][1]), (&json!("aa"), &json!("install"), &json!(true), &json!({"name": "aa", "kind": "install", "state": "running"})));
    x.gate();
    x.finished().await;
    assert_eq!((&x.catalog().await["operation"], x.inst.view().steps.len()), (&Value::Null, 0));
    x.fin().await;
}

// П5: новый набор — новый итог. Мутация: стирать только своё → `dd` остался, красный.
#[tokio::test]
async fn apply_clears_previous_errors() {
    let mut x = set(|_| Vec::new()).await;
    x.fetch(&refuse("dd"));
    assert!(x.install("dd").await.is_some());
    x.applied(&["aa"], &[]).await;
    assert!(x.inst.view().errors.is_empty());
    x.fin().await;
}

// Мутации: прерванное — отказ → `errors`; следующий шаг после остановки → начат; красный.
#[tokio::test]
async fn apply_cut_by_core_stop_is_not_failure() {
    let mut x = set(|_| Vec::new()).await;
    x.fetch(STUCK);
    assert_eq!(x.apply(&["aa", "dd"], &[]).await.0, 202);
    let pid = x.line("at").await.parse().unwrap();
    x.inst.clone().shutdown().await;
    assert_eq!((alive(pid), x.begun(), x.reqs().len()), (false, 1, 1));
    assert_eq!((x.inst.view().errors.len(), x.errors(), x.ls("mods/aa").len()), (0, Vec::new(), 0));
    assert_eq!(x.apply(&["aa"], &[]).await.0, 503);
    x.m.shutdown().await;
    // Остановка застала удаление: оно доходит до конца, установка не начинается.
    let mut x = set(|d| vec![logged(d, "cc", &[])]).await;
    let flight = x.w.ndms.creation_flight().await;
    assert_eq!(x.apply(&["aa"], &[("cc", "keep")]).await.0, 202);
    within(async {
        while x.log().is_empty() {
            tokio::task::yield_now().await;
        }
    })
    .await;
    let i = x.inst.clone().shutdown();
    drop(flight);
    i.await;
    assert_eq!((x.has("mods/cc"), x.begun(), x.reqs().len(), x.inst.view().errors.len()), (false, 0, 0, 0));
    x.m.shutdown().await;
}
