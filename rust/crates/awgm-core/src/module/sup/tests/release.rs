//! `bin release` после конца модуля без перезапуска (MODULES.md §4, B96 модуля shoes).

use super::*;

/// Сколько раз позван `release`.
fn released(x: &Mx, name: &str) -> usize {
    std::fs::read_to_string(x.d.join(name).join("released")).map_or(0, |s| s.lines().count())
}

/// `release` в счётчик запусков не идёт: строка в `released`, затем `release.sh` из каталога
/// модуля, если он есть, и выход 0.
const ON_RELEASE: &str = r#"if [ "$1" = release ]; then
echo release >> "$AWGM_MODULE_DIR/released"
[ -f "$AWGM_MODULE_DIR/release.sh" ] && . "$AWGM_MODULE_DIR/release.sh"
exit 0
fi"#;

/// `module`, объявивший `release` в манифесте и отвечающий на него.
fn rel(d: &Path, name: &str, body: &str) -> Installed {
    let m = module(d, name, body);
    let run = m.dir.join("run.sh");
    let text = std::fs::read_to_string(&run).unwrap().replacen('\n', &format!("\n{ON_RELEASE}\n"), 1);
    executable(&run, &text);
    edit(m, |m| m.release = true)
}

/// Стенд с одним таким `hello`.
async fn mx_rel(body: &str) -> Mx {
    mx(|d| vec![rel(d, "hello", body)]).await
}

/// Скрипт прежнего ядра и модуль, который после него не запустится (`kmod`).
async fn mx_left(leave: impl FnOnce(&Path), kmod: bool) -> Mx {
    mx(|d| {
        let m = edit(rel(d, "hello", UP_SLEEP), |m| m.requires.kmod = kmod);
        leave(d);
        vec![m]
    })
    .await
}

fn script(x: &Mx, name: &str, text: &str) {
    std::fs::write(x.d.join(name).join("release.sh"), text).unwrap();
}

/// Скрипт сообщает свой pid и по SIGTERM выходит сам с кодом 0, как настоящий модуль.
const CLEAN: &str = r#"trap 'exit 0' TERM
echo $$ > "$AWGM_MODULE_DIR/up"
sleep 1000 & wait"#;

// Двойное падение — ровно один вызов: после первого модуль перезапускается. `release` идёт с
// окружением модуля и пустым каталогом прогона, состояния не меняет. Мутации: вызов и при
// перезапуске → два; без вызова → ноль — красный.
#[tokio::test]
async fn crash_twice_calls_release_once() {
    let body = format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#);
    let mut x = mx_rel(&body).await;
    script(
        &x,
        "hello",
        r#"echo "$# $1 $AWGM_RUN_DIR" > "$AWGM_MODULE_DIR/args"
echo $$ > "$AWGM_MODULE_DIR/up"; read c < "$AWGM_MODULE_DIR/cmd""#,
    );
    running(&mut x, "hello").await;
    x.say("hello", "3").await;
    x.expect("hello", Starting).await;
    x.up("hello").await;
    assert_eq!(released(&x, "hello"), 0);
    // Второе подряд — до `ready`: кредит перезапуска потрачен.
    x.say("hello", "3").await;
    x.expect("hello", Failed).await;
    let pid = x.up("hello").await;
    assert_eq!(x.m.pid("hello"), Some(pid));
    x.say("hello", "0").await;
    x.m.sync().await;
    let want = format!("1 release {}\n", x.d.join("run/mod-hello").display());
    assert_eq!(std::fs::read_to_string(x.d.join("hello/args")).unwrap(), want);
    assert_eq!((released(&x, "hello"), x.count("hello")), (1, 2));
    assert_eq!((x.m.state("hello"), x.code("hello").0), (Some(Failed), ReasonCode::Exited));
    assert!(!x.d.join("run/mod-hello").exists() && !x.d.join("run/mod-hello.lock").exists());
    x.fin().await;
}

// Выход 0: обычная остановка с перезапуском человеком, сам вышедший и остановка ядра — ни одного
// вызова. Мутации: вызов после всякого конца; без учёта кода 0 → красный.
#[tokio::test]
async fn clean_ends_call_no_release() {
    let mut x = mx(|d| vec![rel(d, "hello", CLEAN), rel(d, "aa", "exit 0")]).await;
    x.expect("aa", Starting).await;
    x.expect("aa", Stopped).await;
    for _ in 0..2 {
        x.expect("hello", Starting).await;
        x.up("hello").await;
        assert_eq!(x.m.stop("hello").await, Ok(()));
        x.expect("hello", Stopped).await;
        x.m.start("hello").await.unwrap();
    }
    x.expect("hello", Starting).await;
    x.up("hello").await;
    // Каталоги стенда — до `fin`: с ним они пропадают.
    x.m.clone().shutdown().await;
    assert_eq!((released(&x, "hello"), released(&x, "aa")), (0, 0));
    x.fin().await;
}

// Ждущий зависимости (69) снял своё сам: вызова нет.
#[tokio::test]
async fn blocked_exit_calls_no_release() {
    let mut x = mx_rel(&format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#)).await;
    x.expect("hello", Starting).await;
    x.up("hello").await;
    x.blocked("hello", DepKind::Iface, "Wireguard2").await;
    x.say("hello", "69").await;
    x.expect("hello", Waiting).await;
    x.m.sync().await;
    assert_eq!((x.m.pid("hello"), released(&x, "hello")), (None, 0));
    x.fin().await;
}

// Не поднялся (отказ 78, потеря потока 75, падение до готовности) — один вызов. Модуль, не знающий слова (код ≠ 0),
// — строка в журнале; ядро и модуль живут, «Запустить» работает, хвост stderr — только модуля. Мутации: вызов только после
// падения готового; отказ `release` не пишется; причина `failed` затёрта — красный.
#[tokio::test]
async fn failed_start_calls_release_and_refusal_is_logged() {
    for code in [78, 75, 1] {
        let body = format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#);
        let mut x = mx_rel(&body).await;
        script(&x, "hello", "echo 'E нет такого слова' >&2; exit 2");
        x.expect("hello", Starting).await;
        x.up("hello").await;
        crate::log::take_lines();
        x.say("hello", &code.to_string()).await;
        x.expect("hello", Failed).await;
        let reason = x.reason("hello");
        let tail = x.info("hello").stderr_tail;
        x.m.sync().await;
        assert_eq!(x.info("hello").stderr_tail, tail, "{code}");
        assert_eq!(released(&x, "hello"), 1, "{code}");
        assert!(crate::log::take_lines().contains(&"E модуль hello: release: нет такого слова".to_owned()), "{code}");
        assert_eq!((x.m.state("hello"), x.reason("hello")), (Some(Failed), reason));
        x.m.start("hello").await.unwrap();
        x.expect("hello", Starting).await;
        x.up("hello").await;
        x.fin().await;
    }
}

// Не вышедший по SIGTERM убит при остановке: снимает `release`, и «Остановить» отвечает после
// него. Мутации: без вызова при остановке; ответ до конца `release` → красный.
#[tokio::test(start_paused = true)]
async fn killed_on_stop_releases_before_the_answer() {
    // Часы не прыгают сами: иначе срок `release` вышел бы, пока скрипт пишет метку.
    let h = hold();
    let mut x = mx(|d| {
        let m = rel(d, "hello", DEAF);
        fifo(&d.join("hello/term"));
        vec![m]
    })
    .await;
    script(&x, "hello", r#"echo > "$AWGM_MODULE_DIR/done""#);
    x.expect("hello", Starting).await;
    x.up("hello").await;
    let term = read_fifo(x.d.join("hello/term"));
    let m = x.m.clone();
    let stop = tokio::spawn(async move { m.stop("hello").await });
    assert_eq!(term.await, "t\n");
    tokio::time::advance(STOP_BOUND).await;
    assert_eq!(stop.await.unwrap(), Ok(()));
    assert!(x.d.join("hello/done").exists());
    assert_eq!((released(&x, "hello"), x.m.state("hello")), (1, Some(Stopped)));
    drop(h);
    x.fin().await;
}

// «Запустить», пока идёт `release`, не отказывает и не обгоняет его. Мутация: не дожидаться
// `release` в шаге владельца → запуск раньше метки `done`, красный.
#[tokio::test]
async fn start_waits_for_release() {
    let body = r#"[ -f "$AWGM_MODULE_DIR/done" ] && echo after > "$AWGM_MODULE_DIR/order"; exit 3"#;
    let mut x = mx_rel(body).await;
    // Метка — после кода от теста: `release` ещё идёт, пока её нет.
    script(&x, "hello", r#"echo $$ > "$AWGM_MODULE_DIR/up"; read c < "$AWGM_MODULE_DIR/cmd"; echo > "$AWGM_MODULE_DIR/done""#);
    x.expect("hello", Starting).await;
    x.expect("hello", Failed).await;
    x.up("hello").await;
    // Обе команды уже в очереди владельца, когда `release` получает код.
    let m = x.m.clone();
    let (started, ()) = tokio::join!(biased; m.start("hello"), x.say("hello", "0"));
    assert_eq!(started, Ok(()));
    x.expect("hello", Starting).await;
    x.expect("hello", Failed).await;
    assert_eq!(std::fs::read_to_string(x.d.join("hello/order")).unwrap(), "after\n");
    x.up("hello").await;
    x.say("hello", "0").await;
    x.fin().await;
}

// Конец `release` возвращает «Запустить»: пока он идёт, pid в реестре. Мутация: без `released()`
// в его конце → красный.
#[tokio::test]
async fn release_end_returns_start_button() {
    let mut x = mx_rel("exit 78").await;
    script(&x, "hello", r#"echo $$ > "$AWGM_MODULE_DIR/up"; read c < "$AWGM_MODULE_DIR/cmd""#);
    x.expect("hello", Starting).await;
    x.expect("hello", Failed).await;
    x.up("hello").await;
    assert!(!x.info("hello").startable);
    while x.tap.try_recv().is_ok() {}
    x.say("hello", "0").await;
    x.m.sync().await;
    assert!(std::iter::from_fn(|| x.tap.try_recv().ok()).any(|e| *e == crate::module::released()));
    assert!(x.info("hello").startable);
    x.fin().await;
}

// Срок `ready` вышел, модуль по SIGTERM вышел с 0 — всё равно `failed`, значит вызов. Мутация:
// вызов только при коде не 0 → красный.
#[tokio::test(start_paused = true)]
async fn ready_deadline_calls_release() {
    let h = hold();
    let mut x = mx_rel(CLEAN).await;
    x.expect("hello", Starting).await;
    x.up("hello").await;
    tokio::time::advance(READY_BOUND).await;
    x.expect("hello", Failed).await;
    x.m.sync().await;
    assert_eq!((released(&x, "hello"), x.code("hello").0), (1, ReasonCode::NotReady));
    drop(h);
    x.fin().await;
}

// `release` не уложился в срок — SIGTERM и строка об этом, даже если вышел с 0. Мутация: у
// `release` нет срока → `advance` ничего не снимает, красный.
#[tokio::test(start_paused = true)]
async fn release_is_bounded() {
    let h = hold();
    let mut x = mx_rel("exit 78").await;
    script(&x, "hello", CLEAN);
    x.expect("hello", Starting).await;
    x.expect("hello", Failed).await;
    x.up("hello").await;
    crate::log::take_lines();
    let from = tokio::time::Instant::now();
    tokio::time::advance(HOOK_BOUND).await;
    x.m.sync().await;
    // Приостановленные часы: срок длиннее они перепрыгнули бы, когда истечёт `hold`.
    assert!(from.elapsed() < HOOK_BOUND * 2);
    assert!(crate::log::take_lines().contains(&"E модуль hello: release: не закончил за 60 с".to_owned()));
    assert_eq!(x.m.pid("hello"), None);
    drop(h);
    x.fin().await;
}

// `release` запустить нечем — строка в журнале, «Остановить» и прочее не висят. Мутация: отказ
// запуска без строки → красный.
#[tokio::test]
async fn release_that_cannot_start_is_logged() {
    let mut x = mx_rel(r#"rm "$AWGM_MODULE_DIR/run.sh"; exit 78"#).await;
    crate::log::take_lines();
    x.expect("hello", Starting).await;
    x.expect("hello", Failed).await;
    x.m.sync().await;
    assert!(crate::log::take_lines().iter().any(|l| l.starts_with("E модуль hello: release: ") && l.contains("run.sh")));
    assert!(x.info("hello").startable);
    x.fin().await;
}

// Без поля в манифесте — ни одного вызова: незнающий бинарь не запускается вторым экземпляром.
// Мутация: не смотреть на поле → красный.
#[tokio::test]
async fn module_without_release_field_is_not_called() {
    let mut x = mx(|d| vec![edit(rel(d, "hello", "exit 78"), |m| m.release = false)]).await;
    x.expect("hello", Starting).await;
    x.expect("hello", Failed).await;
    x.m.sync().await;
    assert_eq!((released(&x, "hello"), x.m.pid("hello")), (0, None));
    x.fin().await;
}

// Занятый модуль вышел с 69 после `/blocked`: своё снял сам. Мутация: смотреть на `waiting`, а не
// на код → красный.
#[tokio::test]
async fn blocked_exit_of_claimed_module_calls_no_release() {
    let mut x = mx_rel(r#"trap 'exit 69' TERM; echo $$ > "$AWGM_MODULE_DIR/up"; sleep 1000 & wait"#).await;
    x.expect("hello", Starting).await;
    x.up("hello").await;
    x.blocked("hello", DepKind::Iface, "Wireguard2").await;
    let claim = x.m.claim("hello").await.unwrap();
    x.m.sync().await;
    assert_eq!((released(&x, "hello"), x.m.state("hello")), (0, Some(Stopped)));
    drop(claim);
    x.fin().await;
}

// Процесс прежнего ядра снят (или найден мёртвым по следу), а новый не запустился — один вызов;
// следа нет или модуль запустился — ни одного. Мутации: без вызова после `oust`; вызов при всяком
// отказе запуска на старте → красный.
#[tokio::test]
async fn left_behind_process_is_released_when_launch_fails() {
    let dead = |d: &Path| {
        std::fs::create_dir_all(d.join("run")).unwrap();
        std::fs::write(d.join("run/mod-hello.lock"), "").unwrap();
    };
    let mut old = None;
    let alive = |d: &Path| old = Some(stray(d, "echo $$; exec sleep 1000"));
    for (mut x, want) in [(mx_left(alive, true).await, 1), (mx_left(dead, true).await, 1), (mx_left(|_| (), true).await, 0)] {
        // Живой прежний процесс до снятия — `starting`.
        while x.next("hello").await != Failed {}
        x.m.sync().await;
        assert_eq!(released(&x, "hello"), want);
        x.fin().await;
    }
    old.unwrap().0.wait().unwrap();
    let mut x = mx_left(dead, false).await;
    x.expect("hello", Starting).await;
    x.up("hello").await;
    assert_eq!(released(&x, "hello"), 0);
    x.fin().await;
}
