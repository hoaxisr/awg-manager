//! `bin release` после конца модуля без перезапуска (MODULES.md §4, B96 модуля shoes).

use super::*;

/// Сколько раз позван `release`.
fn released(x: &Mx, name: &str) -> usize {
    std::fs::read_to_string(x.d.join(name).join("released")).map_or(0, |s| s.lines().count())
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
    let mut x = mx(|d| vec![module(d, "hello", &body)]).await;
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

// Обычная остановка, перезапуск человеком, выход 0, замена занятием с хуком и остановка ядра —
// ни одного вызова. Мутации: вызов после всякого конца; без учёта кода 0 → красный.
#[tokio::test]
async fn clean_ends_call_no_release() {
    let mut x = mx(|d| vec![module(d, "hello", CLEAN), module(d, "aa", "exit 0")]).await;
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
    let mut x = mx(|d| vec![module(d, "hello", &format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#))]).await;
    x.expect("hello", Starting).await;
    x.up("hello").await;
    x.blocked("hello", DepKind::Iface, "Wireguard2").await;
    x.say("hello", "69").await;
    x.expect("hello", Waiting).await;
    x.m.sync().await;
    assert_eq!((x.m.pid("hello"), released(&x, "hello")), (None, 0));
    x.fin().await;
}

// Не поднялся (отказ 78, падение до готовности) — один вызов. Модуль, не знающий слова (код ≠ 0),
// — строка в журнале; ядро и модуль живут, «Запустить» работает. Мутации: вызов только после
// падения готового; отказ `release` не пишется; причина `failed` затёрта — красный.
#[tokio::test]
async fn failed_start_calls_release_and_refusal_is_logged() {
    for code in [78, 1] {
        let body = format!(r#"echo $$ > "$AWGM_MODULE_DIR/up"; {WAIT_CMD}"#);
        let mut x = mx(|d| vec![module(d, "hello", &body)]).await;
        script(&x, "hello", "echo 'E нет такого слова' >&2; exit 2");
        x.expect("hello", Starting).await;
        x.up("hello").await;
        crate::log::take_lines();
        x.say("hello", &code.to_string()).await;
        x.expect("hello", Failed).await;
        let reason = x.reason("hello");
        x.m.sync().await;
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
    let mut x = mx_term(DEAF).await;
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
    let mut x = mx(|d| vec![module(d, "hello", body)]).await;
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
