//! Тесты вывода модуля, его файлов и отказов запуска.

use super::*;

impl Mx {
    /// Код причины и его параметры.
    pub(super) fn code(&self, name: &str) -> (ReasonCode, Value) {
        let r = self.info(name).reason.unwrap();
        (serde_json::from_value(Value::String(r.code)).unwrap(), r.details.unwrap_or_default())
    }
}

// Review Focus 2. Мутация: без проверки длины → процесс запущен, красный.
#[tokio::test]
async fn module_long_sock_path_fails_with_length() {
    let d = TmpDir::new("mod");
    let name = "hellohellohello1";
    let file = awgm_proto::module_sock_file(&name.parse().unwrap());
    let run_len = SUN_PATH_MAX - 1 - file.len();
    let run = d.join("r".repeat(run_len - d.as_os_str().len() - 1));
    let sock = run.join(&file);
    assert_eq!(sock.as_os_str().len(), SUN_PATH_MAX);
    assert!(run.join(CORE_SOCK_FILE).as_os_str().len() < SUN_PATH_MAX);
    let mods = vec![module(&d, name, "exit 0")];
    let p = Paths { run, data: d.join("data"), fetch: d.join("awgm-fetch") };
    let mut x = mx_on(FakeNdms::start(KN1810).await, d, None, p, mods).await;
    x.expect(name, Failed).await;
    let r = x.reason(name);
    assert!(r.contains(&sock.display().to_string()) && r.contains("108"), "{r}");
    assert_eq!(x.count(name), 0);
    x.fin().await;
}

// Мутация: не удалять сокет или рабочий каталог после конца → красный.
#[tokio::test]
async fn module_socket_file_removed_after_crash() {
    let mut x = mx(|d| vec![module(d, "hello", &format!(r#": > "$AWGM_MODULE_SOCK"; : > "$AWGM_RUN_DIR/conf"; {UP_SLEEP}"#))]).await;
    x.expect("hello", Starting).await;
    let pid = x.up("hello").await;
    let sock = x.m.sock("hello").unwrap();
    let run = x.d.join("run/mod-hello");
    assert!(sock.exists() && run.join("conf").exists());
    kill(pid, libc::SIGKILL);
    x.expect("hello", Failed).await;
    // За `release`: каталог прогона он заводит и снимает свой.
    x.m.sync().await;
    assert!(!sock.exists() && !run.exists());
    x.fin().await;
}

// Мутация: отказ отправки владельцу как успех → красный.
#[tokio::test]
async fn module_actions_after_shutdown_closed() {
    let x = mx_stopped("hello", "exit 0").await;
    let f = x.d.join("data/hello.json");
    std::fs::write(&f, "{}").unwrap();
    let m = x.m.clone();
    x.m.clone().shutdown().await;
    assert_eq!(m.start("hello").await, Err(ActionError::Closed));
    assert_eq!(m.reset("hello").await, Err(ActionError::Closed));
    assert_eq!(m.start("nosuch").await, Err(ActionError::NotFound));
    assert!(f.exists());
}

fn journal() -> Vec<String> {
    crate::log::take_lines().into_iter().filter(|l| l.contains("[hello]")).collect()
}

// П9. Мутация: уровень всегда `I` → красный.
#[tokio::test]
async fn module_stderr_levels_tail_and_label() {
    let body = r#"printf 'E a\nW b\nI c\nd\n' >&2
i=0; while [ $i -lt 60 ]; do echo "I n$i" >&2; i=$((i+1)); done"#;
    let mut x = mx(|d| vec![module(d, "hello", body)]).await;
    crate::log::take_lines();
    x.expect("hello", Starting).await;
    x.expect("hello", Stopped).await;
    let lines = journal();
    assert_eq!(lines[..4], ["E [hello] a", "W [hello] b", "I [hello] c", "I [hello] d"]);
    assert_eq!(lines.len(), 64);
    let tail = x.info("hello").stderr_tail;
    assert_eq!(tail.len(), STDERR_TAIL);
    assert_eq!((tail[0].as_str(), tail[49].as_str()), ("I n10", "I n59"));
    x.fin().await;
}

// Мутации: пуск или остановка в журнал не попадает.
#[tokio::test]
async fn module_run_and_stop_are_told() {
    let mut x = mx(|d| vec![module(d, "hello", UP_SLEEP)]).await;
    x.expect("hello", Starting).await;
    x.up("hello").await;
    crate::log::take_lines();
    x.ready("hello").await;
    x.expect("hello", Running).await;
    x.m.stop("hello").await.unwrap();
    x.expect("hello", Stopped).await;
    let told: Vec<_> = crate::log::take_lines().into_iter().filter(|l| l.contains("модуль hello")).collect();
    assert_eq!(told, ["I модуль hello: работает", "I модуль hello: остановлен"]);
    x.fin().await;
}

// Review Focus 3. Мутация: без границы длины строки → первая строка 1 МиБ, красный.
#[tokio::test]
async fn module_stderr_flood_is_bounded() {
    let body = r#"head -c 1048576 /dev/zero | tr '\0' a >&2
printf '\n\377\376\nE конец\n' >&2"#;
    let mut x = mx(|d| vec![module(d, "hello", body)]).await;
    crate::log::take_lines();
    x.expect("hello", Starting).await;
    x.expect("hello", Stopped).await;
    let lines = journal();
    assert_eq!(lines.len(), 3, "{:?}", lines.iter().map(|l| l.len()).collect::<Vec<_>>());
    assert_eq!(lines[0], format!("I [hello] {}", "a".repeat(STDERR_LINE_MAX)));
    assert_eq!(lines[1], "I [hello] \u{FFFD}\u{FFFD}");
    assert_eq!(lines[2], "E [hello] конец");
    assert_eq!(x.info("hello").stderr_tail.len(), 3);
    x.fin().await;
}

// Мутация: причина без пути → красный.
#[tokio::test]
async fn module_missing_binary_fails_with_text() {
    let mut x = mx(|d| vec![edit(module(d, "hello", "exit 0"), |m| m.bin = "nope".into())]).await;
    x.expect("hello", Failed).await;
    let r = x.reason("hello");
    assert!(r.contains(&x.d.join("hello/nope").display().to_string()), "{r}");
    assert_eq!(x.code("hello").0, ReasonCode::StartFailed);
    x.fin().await;
}

// Мутация: не создавать каталог данных → красный.
#[tokio::test]
async fn module_data_dir_created_0700() {
    let mut x = mx(|d| {
        assert!(!d.join("data").exists());
        vec![module(d, "hello", "exit 0")]
    })
    .await;
    x.expect("hello", Starting).await;
    assert_eq!(mode(&x.d.join("data")), 0o700);
    x.fin().await;
}

/// Выход с 69 сразу после 204 на `/blocked`. Владелец удержан (`hold`): если `blocked`
/// вернулся, не дождавшись регистрации, модуль выходит, SIGCHLD доходит до драйвера, и
/// после отпуска команда и SIGCHLD готовы вместе — `select!` берёт их в случайном порядке,
/// за 16 кругов хотя бы один `Failed` «код 69 без /blocked» (пропуск ~2^-16). С
/// подтверждением `blocked` ждёт отпуска, выход — после него. Мутация: `blocked` не ждёт
/// подтверждения → красный.
#[tokio::test]
async fn module_blocked_acked_before_exit() {
    let mut x = mx(|d| vec![module(d, "hello", WAIT_CMD)]).await;
    x.expect("hello", Starting).await;
    for i in 0..16 {
        let dep = format!("Wireguard{i}");
        let pid = x.m.pid("hello").unwrap();
        let release = x.m.hold("hello");
        tokio::task::yield_now().await;
        let (m, d) = (x.m.clone(), Dep { kind: DepKind::Iface, id: dep.clone() });
        let b = tokio::spawn(async move { m.blocked(&"hello".parse().unwrap(), d).await });
        tokio::task::yield_now().await;
        let exit69 = || {
            std::fs::write(x.d.join("hello/cmd"), "69\n").unwrap();
            await_exit(pid);
        };
        let early = b.is_finished();
        if early {
            exit69();
            // Драйвер успевает отметить SIGCHLD до отпуска владельца.
            tokio::task::yield_now().await;
        }
        release.send(()).unwrap();
        b.await.unwrap();
        if !early {
            exit69();
        }
        x.expect("hello", Waiting).await;
        x.publish(CoreEvent::IfaceChanged { id: dep, hook: HookName::IfCreated });
        x.expect("hello", Starting).await;
    }
    x.fin().await;
}

// Упал после `ready`, перезапуск тоже упал: в хвосте оба запуска, между ними разделитель;
// ручной запуск начинает хвост заново. Мутация: чистить хвост и при перезапуске → красный.
#[tokio::test]
async fn module_failed_restart_keeps_previous_tail() {
    let body = format!(r#"echo "E запуск $(cat "$AWGM_MODULE_DIR/count" | wc -l)" >&2; {UP_SLEEP}"#);
    let mut x = mx(|d| vec![module(d, "hello", &body)]).await;
    let p1 = running(&mut x, "hello").await;
    kill(p1, libc::SIGKILL);
    x.expect("hello", Starting).await;
    let p2 = x.up("hello").await;
    kill(p2, libc::SIGKILL);
    x.expect("hello", Failed).await;
    assert_eq!(x.info("hello").stderr_tail, ["E запуск 1", "--- перезапуск после падения (сигнал 9) ---", "E запуск 2"]);
    x.m.start("hello").await.unwrap();
    x.expect("hello", Starting).await;
    let p3 = x.up("hello").await;
    kill(p3, libc::SIGKILL);
    x.expect("hello", Failed).await;
    assert_eq!(x.info("hello").stderr_tail, ["E запуск 3"]);
    x.fin().await;
}

// Мутация: код причины другой → красный.
#[tokio::test]
async fn module_with_kmod_refused() {
    let mut x = mx(|d| vec![edit(module(d, "hello", "exit 0"), |m| m.requires.kmod = true)]).await;
    x.expect("hello", Failed).await;
    assert_eq!((x.reason("hello").as_str(), x.code("hello").0, x.count("hello")), (NO_KMOD, ReasonCode::NoKmod, 0));
    x.fin().await;
}
