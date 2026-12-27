//! Регрессии второго ревью D2: восстановление standalone, маркер, дедлайны,
//! shutdown, логи, отсутствие пакета и публикация без block_on в Drop.

use super::super::*;
use super::fixture::*;
use awgm_devkit::assert_reaped;
use std::fs::{self, OpenOptions};
use std::time::Duration;

// B40: после прерванного S99firc stop старый fircd ещё держит сокет; start
// увидит «already running» и выйдет 0, а restart дождётся старого и поднимет
// службу. Мутация: заменить restart на start → маркер службы не появится.
#[tokio::test]
async fn b40_restart_after_interrupted_stop_handles_already_running() {
    let fx = Fx::build_custom("restart-after-stop", None, |t| {
        t.stop_standalone = Duration::from_millis(100);
        t.start_standalone = Duration::from_secs(2);
    })
    .await;
    let actions = fx.d.join("s99_actions");
    let running = fx.d.join("standalone_running");
    let service = fx.d.join("standalone_service");
    fx.script(
        "opt/etc/init.d/S99firc",
        &format!(
            "printf '%s\\n' \"$*\" >> '{}'\n\
             case \"$1\" in\n\
               stop) : > '{}'; exec /bin/sleep 30 ;;\n\
               start)\n\
                 if [ -e '{}' ]; then printf 'already running\\n' >> '{}'; exit 0; fi\n\
                 : > '{}'; : > '{}'; exit 0 ;;\n\
               restart)\n\
                 rm -f '{}'; : > '{}'; : > '{}'; exit 0 ;;\n\
             esac",
            actions.display(),
            running.display(),
            running.display(),
            actions.display(),
            running.display(),
            service.display(),
            running.display(),
            running.display(),
            service.display()
        ),
    );
    fx.assert_adopt_stop_timeout().await;
    let actions = fs::read_to_string(&actions).unwrap();
    assert!(actions.lines().any(|l| l == "restart"), "{actions}");
    assert!(!actions.lines().any(|l| l == "start"), "{actions}");
    assert!(!actions.lines().any(|l| l == "already running"), "{actions}");
    assert!(service.exists(), "restart поднял новую службу");
    fx.assert_user_unowned("restart-after-stop");
}

// B25/B40: recovery pending return/adopt_started с самостоятельно запущенной
// standalone-службой (или после загрузки без метки disabled) сначала
// останавливает её S99firc stop, затем подтверждает --release и лишь потом
// возвращает право. Без stop --release отказал бы из-за замка.
#[tokio::test]
async fn b40_recovery_stops_standalone_before_release_and_restarts_service() {
    let cases = [
        ("recover-return-standalone", Owner::Awgm, Pending::Return),
        ("recover-adopt-standalone", Owner::User, Pending::AdoptStarted),
    ];
    for (name, owner, pending) in cases {
        let fx = Fx::new(name).await;
        fx.prepare_pending(owner, pending, false).await;
        crate::system::remove_disabled(&fx.root).unwrap();
        let actions = fx.d.join("s99_actions");
        let running = fx.d.join("standalone_running");
        let service = fx.d.join("standalone_service");
        fs::write(&running, b"").unwrap();
        fx.set_holder(Some("firc"));
        fx.script(
            "opt/bin/fircd",
            &format!(
                "printf '%s\\n' \"$$ $*\" >> '{}'\n\
                 case \" $* \" in\n\
                   *\" --release \"*)\n\
                     if [ -e '{}' ]; then echo 'fircd --release: замок занят running fircd' >&2; exit 1; fi\n\
                     exit 0 ;;\n\
                 esac\n\
                 exit 0",
                fx.args_log.display(),
                running.display()
            ),
        );
        fx.script(
            "opt/etc/init.d/S99firc",
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'\n\
                 case \"$1\" in\n\
                   stop) rm -f '{}'; exit 0 ;;\n\
                   start|restart)\n\
                     if [ \"$1\" = start ] && [ -e '{}' ]; then printf 'already running\\n' >> '{}'; exit 0; fi\n\
                     rm -f '{}'; : > '{}'; exit 0 ;;\n\
                 esac",
                actions.display(),
                running.display(),
                running.display(),
                actions.display(),
                running.display(),
                service.display()
            ),
        );
        fx.block(|m| m.converge_on_start())
            .await
            .unwrap_or_else(|e| panic!("{name}: {e}"));
        fx.assert_user_marker_cleared(name);
        assert!(!running.exists(), "{name}");
        assert!(service.exists(), "{name}");
        let actions = fs::read_to_string(&actions).unwrap();
        let actions: Vec<&str> = actions.lines().collect();
        assert_eq!(actions, ["stop", "restart"], "{name}");
        fx.assert_release_arg(0);
    }
}

// B7/B25/B40: recovery pending return/adopt_started не трогает чужое право и
// замок другого движка, не освобождает его и сообщает понятную причину.
#[tokio::test]
async fn b40_recovery_pending_never_touches_foreign_right() {
    let cases = [
        ("recover-foreign-return", Owner::Awgm, Pending::Return),
        ("recover-foreign-adopt", Owner::User, Pending::AdoptStarted),
    ];
    for (name, owner, pending) in cases {
        let fx = Fx::new(name).await;
        fx.prepare_pending(owner, pending, false).await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.set_holder(Some("shoes"));
        let actions = fx.d.join("s99_actions");
        fx.script(
            "opt/etc/init.d/S99firc",
            &format!(
                "printf '%s\\n' \"$*\" >> '{}'\n\
                 case \"$1\" in start|restart) echo 'another fircd holds' >&2; exit 255 ;; esac\n\
                 exit 0",
                actions.display()
            ),
        );
        let error = fx.block(|m| m.converge_on_start()).await.unwrap_err();
        assert!(error.message.contains("другой движок shoes"), "{name}: {error:?}");
        assert_eq!(fx.manager.owner(), Owner::User, "{name}");
        assert_eq!(fx.pending(), None, "{name}");
        assert!(!fx.flag(), "{name}");
        assert_eq!(*fx.holder.lock().unwrap(), Some("shoes".to_owned()), "{name}");
        assert_eq!(fs::read_to_string(&actions).unwrap(), "restart\n", "{name}");
        assert!(!fx.args_log.exists(), "{name}: право не FIRC — --release не зовётся");
        assert!(
            !fx.fake.requests().iter().any(|r| {
                (r.method == "POST" || r.method == "DELETE") && r.path == "/exclusive"
            }),
            "{name}: чужое право не трогается"
        );
    }
}

// B40: попытка запуска службы после owner=user сделана — маркер снимается при
// любом её исходе; ошибка сохраняется, но последующий старт модуля не
// запускает FIRC самовольно. То же для отката adopt.
#[tokio::test]
async fn b40_start_failure_clears_marker_and_later_start_does_not_retry_service() {
    let mut fx = Fx::new("marker-return-fail").await;
    fx.adopt().await.unwrap();
    fx.assert_return_start_failure().await;
    fx.assert_user_marker_cleared("marker-return-fail");
    fx.assert_restart_count(1, "marker-return-fail");
    fx.assert_no_s99_service("marker-return-fail");
    let last_error = fx.manager.snapshot().last_error.clone().expect("ошибка сохранена");
    assert!(last_error.contains("start failed [url]"), "{last_error}");
    fx.assert_service_not_retried("marker-return-fail", &last_error).await;

    let mut fx = Fx::new("marker-adopt-fail").await;
    fx.manager.fail_next_write("owner_clear");
    fx.s99_mode("start-fail");
    let error = fx.adopt().await.unwrap_err();
    assert!(error.message.contains("start failed [url]"), "{}", error.message);
    fx.assert_user_marker_cleared("marker-adopt-fail");
    fx.assert_restart_count(1, "marker-adopt-fail");
    fx.assert_no_s99_service("marker-adopt-fail");
    let last_error = fx.manager.snapshot().last_error.clone().expect("ошибка сохранена");
    assert!(last_error.contains("start failed [url]"), "{last_error}");
    fx.assert_service_not_retried("marker-adopt-fail", &last_error).await;
}

// B40: ошибка запуска службы при восстановлении pending также снимает маркер
// при любом исходе (adopt и return), чтобы последующий старт не повторял запуск.
#[tokio::test]
async fn b40_recovery_start_failure_clears_marker_and_keeps_error() {
    let cases = [
        ("recover-adopt-start-fail", Owner::User, Pending::Adopt),
        ("recover-adopt-started-start-fail", Owner::User, Pending::AdoptStarted),
        ("recover-return-start-fail", Owner::Awgm, Pending::Return),
    ];
    for (name, owner, pending) in cases {
        let mut fx = Fx::new(name).await;
        fx.prepare_pending(owner, pending, false).await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.s99_mode("start-fail");
        let error = fx.block(|m| m.converge_on_start()).await.unwrap_err();
        assert!(error.message.contains("start failed [url]"), "{name}: {error}");
        fx.assert_user_marker_cleared(name);
        fx.assert_restart_count(1, name);
        fx.assert_no_s99_service(name);
        let last_error = fx.manager.snapshot().last_error.clone().expect(name);
        assert!(last_error.contains("start failed [url]"), "{name}: {last_error}");
        fx.assert_service_not_retried(name, &last_error).await;
    }
}

// B13/B40: ошибка персистентной записи при снятии маркера не скрывается и не
// объявляет транзакцию завершённой: маркер остаётся, ошибка в lastError и ответе.
#[tokio::test]
async fn b40_clear_marker_write_failure_is_reported_and_marker_kept() {
    let fx = Fx::new("clear-return-fail").await;
    fx.prepare_pending(Owner::User, Pending::Return, false).await;
    fx.manager.fail_next_write("pending");
    let error = fx.return_to_user().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (500, "internal"), "{error:?}");
    assert!(error.message.contains("снять маркер"), "{}", error.message);
    assert_eq!(fx.manager.owner(), Owner::User);
    assert_eq!(fx.pending(), Some(Pending::Return));
    assert_eq!(fx.pending_disabled(), None);
    assert!(fx.s99_service().iter().any(|l| l == "started"));
    assert_eq!(
        fx.manager.snapshot().last_error.as_deref(),
        Some(error.message.as_str())
    );
    assert!(fx.wait_for_publish("return").await);
    fx.block(|m| m.converge_on_start()).await.unwrap();
    assert_eq!(fx.pending(), None);
    assert_eq!(fx.manager.owner(), Owner::User);
}

// B40: ошибка снятия маркера при откате adopt также сохраняет маркер и видна.
#[tokio::test]
async fn b40_clear_marker_write_failure_on_adopt_rollback_keeps_marker() {
    let mut fx = Fx::new("clear-adopt-fail").await;
    fx.crash_after("adopt:start", |m| m.adopt()).await;
    fx.restart_manager().await;
    fx.manager.fail_next_write("pending");
    let error = fx.block(|m| m.converge_on_start()).await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (500, "internal"), "{error:?}");
    assert!(error.message.contains("снять маркер"), "{}", error.message);
    assert_eq!(fx.manager.owner(), Owner::User);
    assert_eq!(fx.pending(), Some(Pending::AdoptStarted));
    assert_eq!(fx.pending_disabled(), Some(false));
    assert!(!fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    assert!(fx.s99_service().iter().any(|l| l == "started"));
    fx.block(|m| m.converge_on_start()).await.unwrap();
    assert_eq!(fx.pending(), None);
}

// B40: единый абсолютный дедлайн старта покрывает ожидание готовности и
// остановку неготового процесса с SIGKILL/reap; бюджеты операции не меняются.
#[tokio::test]
async fn b40_startup_deadline_covers_readiness_and_nonready_cleanup() {
    let fx = Fx::build_custom("start-deadline", Some(Owner::Awgm), |t| {
        t.start_budget = Duration::from_millis(220);
        t.start_cleanup_reserve = Duration::from_millis(70);
        t.stop_start_grace = Duration::from_millis(40);
        t.kill_grace = Duration::from_millis(30);
        t.stop_operation = Duration::from_secs(5);
        t.release = Duration::from_secs(5);
    })
    .await;
    fx.set_holder(Some("firc"));
    fx.custom_fircd("trap '' TERM\nwhile :; do sleep 0.02; done");
    fx.manager.clear_observed_budgets();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        fx.block(|m| m.converge_on_start()),
    )
    .await
    .expect("старт обязан уложиться в единый дедлайн");
    let error = result.expect_err("неготовый fircd");
    assert!(error.message.contains("fircd не готов"), "{error:?}");
    let pid = fx.last_pid();
    assert_reaped(pid);
    assert!(!fx.block(|m| m.has_process()).await);
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert!(fx.flag());
    let budgets = fx.manager.observed_budgets();
    let ready = budgets
        .iter()
        .filter_map(|(kind, d)| (*kind == "ready").then_some(*d))
        .next()
        .expect("бюджет готовности");
    let cap = fx.timings.start_budget - fx.timings.start_cleanup_reserve;
    assert!(ready > Duration::ZERO && ready <= cap, "{ready:?} > {cap:?}");
    assert!(budgets.contains(&("stop", fx.timings.stop_start_grace)), "{budgets:?}");
    assert!(!budgets.contains(&("stop", fx.timings.stop_operation)), "{budgets:?}");
}

// B25/B40: дедлайн старта передаётся в recovery и ограничивает --release;
// без него recovery ждал бы отдельный 60-секундный срок.
#[tokio::test]
async fn b40_startup_deadline_caps_pending_release() {
    let fx = Fx::build_custom("start-release-deadline", None, |t| {
        t.start_budget = Duration::from_millis(200);
        t.start_cleanup_reserve = Duration::from_millis(60);
        t.release = Duration::from_secs(5);
        t.stop_standalone = Duration::from_millis(800);
        t.kill_grace = Duration::from_millis(30);
    })
    .await;
    fx.prepare_pending(Owner::User, Pending::AdoptStarted, false).await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.set_holder(Some("firc"));
    let (started_path, started_file) = fx.d.pipe("release-started");
    let block = fx.d.fifo("release-block");
    let writer = OpenOptions::new().read(true).write(true).open(&block).unwrap();
    fx.script(
        "opt/bin/fircd",
        &format!(
            "trap '' TERM\n\
             case \" $* \" in\n\
               *\" --release \"*) printf 'started\\n' > '{}'; read _ < '{}'; exit 0 ;;\n\
             esac\n\
             exit 0",
            started_path.display(),
            block.display()
        ),
    );
    fx.manager.clear_observed_budgets();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        fx.block(|m| m.converge_on_start()),
    )
    .await;
    drop(writer);
    let error = result
        .expect("recovery обязан уложиться в стартовый дедлайн")
        .expect_err("release не успел");
    assert!(error.message.contains("fircd --release"), "{error:?}");
    assert_eq!(fw_line(started_file).await, "started");
    assert_eq!(fx.pending(), Some(Pending::AdoptStarted));
    assert_eq!(fx.pending_disabled(), Some(false));
    assert_eq!(fx.manager.owner(), Owner::User);
    assert!(fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    let budgets = fx.manager.observed_budgets();
    let release = budgets
        .iter()
        .filter_map(|(kind, d)| (*kind == "release").then_some(*d))
        .next()
        .expect("бюджет release");
    assert!(
        release > Duration::ZERO && release <= fx.timings.start_budget,
        "{release:?} при стартовом дедлайне {:?}",
        fx.timings.start_budget
    );
    assert!(release < fx.timings.release, "{release:?}");
}

async fn fw_line(file: std::fs::File) -> String {
    awgm_devkit::pipe_line(file).await
}

// B40: если disabled стоял до adopt, crash recovery восстанавливает метку и не
// запускает standalone; исходное состояние хранится в durable-маркере.
#[tokio::test]
async fn b40_adopt_crash_restores_initial_disabled_without_restart() {
    let points = [
        ("adopt:pending", Some(Pending::Adopt)),
        ("adopt:right", Some(Pending::Adopt)),
        ("adopt:flag", Some(Pending::Adopt)),
        ("adopt:stop", Some(Pending::Adopt)),
        ("adopt:launch-marker", Some(Pending::AdoptStarted)),
        ("adopt:start", Some(Pending::AdoptStarted)),
        ("adopt:owner", None),
    ];
    for (i, (point, pending)) in points.into_iter().enumerate() {
        let mut fx = Fx::new(&format!("adopt-disabled-crash-{i}")).await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.crash_after(point, |m| m.adopt()).await;
        let managed = fx.start_pids().last().copied();
        if point == "adopt:owner" {
            assert_eq!(fx.manager.owner(), Owner::Awgm, "{point}");
            assert_eq!(fx.pending(), None, "{point}");
            assert_eq!(fx.pending_disabled(), None, "{point}");
            assert!(fx.flag(), "{point}");
            fx.restart_manager().await;
            assert_reaped(managed.expect("managed fircd запускался"));
            fx.block(|m| m.converge_on_start()).await.unwrap();
            assert_eq!(fx.manager.owner(), Owner::Awgm, "{point}");
            assert!(fx.flag(), "{point}");
            assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()), "{point}");
            assert!(fx.manager.snapshot().running(), "{point}");
            assert!(!fx.released(), "{point}: {:?}", fx.args());
            continue;
        }
        assert_eq!(fx.pending(), pending, "{point}");
        assert_eq!(fx.pending_disabled(), Some(true), "{point}");
        fx.restart_manager().await;
        if let Some(pid) = managed {
            assert_reaped(pid);
        }
        fx.converge_ok(point).await;
        fx.assert_user_disabled_restored(point);
        assert!(!fx.manager.snapshot().running(), "{point}");
        fx.assert_adopt_crash_result(point);
        fx.assert_no_s99_start(point);
    }
}

// B40: повторные падения внутри recovery с исходно установленной disabled
// сохраняют маркер до успешного повторного восстановления и не запускают службу.
#[tokio::test]
async fn b40_adopt_recovery_crash_with_initial_disabled_keeps_flag_and_marker() {
    for (i, point) in [
        "recover-adopt:release",
        "recover-adopt:free",
        "recover-adopt:flag",
        "recover-adopt:clear",
    ]
    .into_iter()
    .enumerate()
    {
        let mut fx = Fx::new(&format!("recover-disabled-crash-{i}")).await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.crash_after("adopt:start", |m| m.adopt()).await;
        let pid = fx.last_pid();
        assert_eq!(fx.pending(), Some(Pending::AdoptStarted));
        assert_eq!(fx.pending_disabled(), Some(true));
        fx.restart_manager().await;
        assert_reaped(pid);
        fx.crash_converge(point).await;
        if point != "recover-adopt:clear" {
            assert_eq!(fx.pending(), Some(Pending::AdoptStarted), "{point}");
        }
        fx.restart_manager().await;
        fx.converge_ok(point).await;
        fx.assert_user_disabled_restored(point);
        assert!(fx.released(), "{point}: {:?}", fx.args());
        fx.assert_no_s99_start(point);
    }
}

// B25/B36/B40: пакета нет — вместе с ним нет ни fircd, ни S99firc: disable и
// return освобождают право без --release, return не зовёт службу и не
// оставляет ошибки.
#[tokio::test]
async fn b40_absent_package_frees_right_without_release_on_disable_and_return() {
    let fx = Fx::owner_awgm("disable-absent").await;
    fx.set_holder(Some("firc"));
    fx.remove_package();
    fx.disable().await.expect("disable без пакета");
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert!(fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    assert!(!fx.args_log.exists(), "подтверждённо отсутствующий пакет — без --release");

    let fx = Fx::owner_awgm("return-absent").await;
    fx.set_holder(Some("firc"));
    fx.remove_package();
    fx.return_to_user().await.expect("return без пакета");
    fx.assert_user_marker_cleared("return-absent");
    assert!(!fx.args_log.exists(), "подтверждённо отсутствующий пакет — без --release");
    assert_eq!(fx.manager.snapshot().last_error, None);
}

// B40/B25: unsupported-версия, ошибка чтения состояния пакета и отсутствие
// бинаря при установленном пакете не считаются подтверждённым отсутствием:
// --release обязателен, при отказе право остаётся FIRC.
#[tokio::test]
async fn b40_unconfirmed_absence_never_skips_release() {
    // Неподдерживаемая версия.
    let fx = Fx::owner_awgm("unsupported-release").await;
    fx.control("0.9.2-1");
    fx.set_holder(Some("firc"));
    fx.release_mode(1);
    let error = fx.disable().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "firc.not_released"), "{error:?}");
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    fx.assert_release_arg(0);

    // Ошибка чтения состояния пакета.
    for (name, return_op) in [("read-error-disable", false), ("read-error-return", true)] {
        let fx = Fx::owner_awgm(name).await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.set_holder(Some("firc"));
        fx.release_mode(1);
        let info = fx.root.join("opt/lib/opkg/info");
        fs::remove_dir_all(&info).unwrap();
        fs::write(&info, b"not a dir").unwrap();
        let error = if return_op {
            fx.return_to_user().await.unwrap_err()
        } else {
            fx.disable().await.unwrap_err()
        };
        assert_eq!((error.status, error.code.as_str()), (409, "firc.not_released"), "{name}: {error:?}");
        assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()), "{name}");
        fx.assert_release_arg(0);
    }

    // Установленный пакет без бинаря.
    let fx = Fx::owner_awgm("missing-bin").await;
    fx.set_holder(Some("firc"));
    fs::remove_file(fx.root.join("opt/bin/fircd")).unwrap();
    let error = fx.disable().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (502, "firc.release_failed"), "{error:?}");
    assert!(error.message.contains("отсутствует"), "{}", error.message);
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    assert!(!fx.args_log.exists());
}

// B36/B40: откат неудачного return снимает маркер return даже если managed
// fircd не удалось восстановить; следующий enable не отдаёт FIRC пользователю.
#[tokio::test]
async fn b36_return_rollback_failed_process_still_clears_marker_and_enable_works() {
    let fx = Fx::new("return-restore-process-fail").await;
    let count = fx.d.join("start-count");
    let start = format!(
        "n=0; [ -f '{}' ] && n=$(cat '{}'); n=$((n+1)); echo \"$n\" > '{}'\n\
         [ \"$n\" -eq 2 ] && exit 7\n\
         printf '1' >&3\n\
         exec 3>&-\n\
         trap 'exit 0' TERM\n\
         while :; do sleep 0.05; done",
        count.display(),
        count.display(),
        count.display()
    );
    fx.custom_fircd(&start);
    fx.adopt().await.unwrap();
    let old = fx.last_pid();
    fx.release_mode(1);
    let (result, logs) = fx.block_capture(|m| m.return_to_user()).await;
    let error = result.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "firc.not_released"), "{error:?}");
    assert!(error.message.contains("восстановить fircd"), "{}", error.message);
    assert_eq!(
        logs.iter().filter(|l| l.starts_with("E ") && l.contains("return")).count(),
        1,
        "реальная ошибка пишется один раз: {logs:?}"
    );
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert_eq!(fx.pending(), None, "метка и право восстановлены — маркер снят");
    assert_eq!(fx.pending_disabled(), None);
    assert!(fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    assert_reaped(old);
    assert!(!fx.manager.snapshot().running());
    assert_eq!(fx.start_pids().len(), 2, "вторая попытка запуска была и провалилась");
    assert_reaped(fx.start_pids()[1]);

    fx.enable().await.expect("enable после отката return не должен возвращать FIRC пользователю");
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert_eq!(fx.pending(), None);
    assert!(fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    assert!(fx.manager.snapshot().running());
    assert_eq!(fx.start_pids().len(), 3);
}

// B25/B40: shutdown укладывается в STOP_BOUND: дожидается активной операции,
// SIGTERM → короткое ожидание → SIGKILL → подтверждённый reap → --release;
// отмена модуля не подавляет release, право routing не освобождается.
#[tokio::test]
async fn b40_shutdown_waits_active_reaps_hung_fircd_then_releases_within_budget() {
    let fx = Fx::build_custom("shutdown-hung", None, |t| {
        t.stop_shutdown = Duration::from_millis(600);
        t.shutdown_release_reserve = Duration::from_millis(200);
        t.shutdown_stop_grace = Duration::from_millis(100);
        t.kill_grace = Duration::from_millis(100);
        t.stop_operation = Duration::from_secs(5);
        t.ready_operation = Duration::from_millis(500);
    })
    .await;
    let pid_file = fx.d.join("hung.pid");
    let signals = fx.d.join("signals.log");
    let release_result = fx.d.join("release-result");
    let (term_path, term_file) = fx.d.pipe("term");
    fx.script(
        "opt/bin/fircd",
        &format!(
            "printf '%s\\n' \"$$ $*\" >> '{}'\n\
             case \" $* \" in\n\
               *\" --release \"*)\n\
                 pid=$(cat '{}' 2>/dev/null || true)\n\
                 if [ -n \"$pid\" ] && [ -e \"/proc/$pid\" ]; then echo before-reap > '{}'; else echo after-reap > '{}'; fi\n\
                 exit 0 ;;\n\
             esac\n\
             echo $$ > '{}'\n\
             trap 'printf \"term\\n\" >> \"{}\"; printf \"x\\n\" > \"{}\"' TERM\n\
             printf '1' >&3\n\
             exec 3>&-\n\
             while :; do sleep 0.02; done",
            fx.args_log.display(),
            pid_file.display(),
            release_result.display(),
            release_result.display(),
            pid_file.display(),
            signals.display(),
            term_path.display()
        ),
    );
    fx.adopt().await.unwrap();
    let pid: u32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    fx.manager.clear_observed_budgets();
    let active = fx.manager.enter().unwrap();
    let (shutdown, rx) = fx.start_shutdown_waiting();
    tokio::time::timeout(Duration::from_secs(2), rx)
        .await
        .expect("shutdown дошёл до ожидания активной операции")
        .unwrap();
    assert!(!shutdown.is_finished(), "shutdown не должен обгонять активную операцию");
    drop(active);
    let term = awgm_devkit::pipe_line(term_file).await;
    assert_eq!(term, "x", "SIGTERM доставлен принадлежащему fircd");
    tokio::time::timeout(Duration::from_secs(2), shutdown)
        .await
        .expect("shutdown обязан уложиться в STOP_BOUND")
        .unwrap();
    assert_reaped(pid);
    assert!(fs::read_to_string(&signals).unwrap_or_default().contains("term"));
    assert_eq!(fs::read_to_string(&release_result).unwrap().trim(), "after-reap");
    fx.assert_release_arg(1);
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()), "право не освобождается");
    assert!(
        !fx.fake
            .requests()
            .iter()
            .any(|r| r.method == "DELETE" && r.path == "/exclusive"),
        "DELETE /exclusive не заменяет --release"
    );
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert!(fx.flag());
    assert_eq!(fx.pending(), None);
    let budgets = fx.manager.observed_budgets();
    assert!(budgets.contains(&("stop", fx.timings.shutdown_stop_grace)), "{budgets:?}");
    assert!(!budgets.contains(&("stop", fx.timings.stop_operation)), "{budgets:?}");
    assert!(
        budgets
            .iter()
            .any(|(kind, d)| *kind == "release" && *d > Duration::ZERO && *d <= fx.timings.stop_shutdown),
        "{budgets:?}"
    );
}

// B40: ожидание активной операции в shutdown тоже ограничено общим бюджетом.
#[tokio::test]
async fn b40_shutdown_active_wait_is_bounded_by_stop_budget() {
    let fx = Fx::build_custom("shutdown-active-bound", None, |t| {
        t.stop_shutdown = Duration::from_millis(300);
        t.shutdown_release_reserve = Duration::from_millis(100);
        t.shutdown_stop_grace = Duration::from_millis(50);
        t.kill_grace = Duration::from_millis(50);
        t.stop_operation = Duration::from_secs(5);
    })
    .await;
    let active = fx.manager.enter().unwrap();
    let (shutdown, rx) = fx.start_shutdown_waiting();
    tokio::time::timeout(Duration::from_secs(2), rx)
        .await
        .expect("shutdown дошёл до ожидания")
        .unwrap();
    tokio::time::timeout(Duration::from_secs(2), shutdown)
        .await
        .expect("ожидание активной операции ограничено STOP_BOUND")
        .unwrap();
    drop(active);
}

// B40/B25: принудительное снятие зависшего fircd пишется как W, а не E.
#[tokio::test]
async fn b40_forced_kill_is_warn_and_successful_disable_has_no_error_log() {
    let fx = Fx::build_custom("forced-kill-warn", Some(Owner::Awgm), |t| {
        t.stop_operation = Duration::from_millis(100);
        t.kill_grace = Duration::from_millis(50);
    })
    .await;
    fx.custom_fircd(
        "printf '1' >&3\nexec 3>&-\ntrap '' TERM\nwhile :; do sleep 0.02; done",
    );
    fx.enable().await.unwrap();
    let pid = fx.last_pid();
    let (result, lines) = fx.block_capture(|m| m.disable()).await;
    result.expect("disable убивает зависший fircd");
    assert_reaped(pid);
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("W ") && l.contains("SIGKILL")).count(),
        1,
        "{lines:?}"
    );
    assert!(!lines.iter().any(|l| l.starts_with("E ")), "{lines:?}");

    let fx = Fx::build_custom("forced-kill-return-warn", Some(Owner::Awgm), |t| {
        t.stop_operation = Duration::from_millis(100);
        t.kill_grace = Duration::from_millis(50);
    })
    .await;
    crate::system::set_disabled(&fx.root).unwrap();
    fx.custom_fircd(
        "printf '1' >&3\nexec 3>&-\ntrap '' TERM\nwhile :; do sleep 0.02; done",
    );
    fx.enable().await.unwrap();
    let pid = fx.last_pid();
    let (result, lines) = fx.block_capture(|m| m.return_to_user()).await;
    result.expect("return убивает зависший fircd");
    assert_reaped(pid);
    fx.assert_user_marker_cleared("forced-kill-return");
    assert_eq!(
        lines.iter().filter(|l| l.starts_with("W ") && l.contains("SIGKILL")).count(),
        1,
        "{lines:?}"
    );
    assert_eq!(lines.iter().filter(|l| l.starts_with("W ")).count(), 1, "{lines:?}");
    assert!(!lines.iter().any(|l| l.starts_with("E ")), "{lines:?}");
}

// B7/B33/B40: штатный отказ firc.not_enabled на запрос пользователя — W, не E.
#[tokio::test]
async fn b40_not_enabled_refusal_is_not_error_log() {
    let fx = Fx::owner_awgm("not-enabled-log").await;
    fx.set_holder(Some("shoes"));
    let (result, lines) = fx.block_capture(|m| m.restart()).await;
    assert_eq!(result.unwrap_err().code, "firc.not_enabled");
    assert!(!lines.iter().any(|l| l.starts_with("E ")), "{lines:?}");
    assert!(
        lines.iter().any(|l| l.starts_with("W ") && l.contains("FIRC не выбран")),
        "{lines:?}"
    );
    assert_eq!(*fx.holder.lock().unwrap(), Some("shoes".to_owned()));
    assert_eq!(fx.manager.snapshot().last_error, None);
    assert!(fx.publish_reasons().is_empty());
}

// B25/B7: сбой освобождения права после подтверждённого --release не
// скрывается; право остаётся FIRC, ошибка ядра приходит в тексте отказа.
#[tokio::test]
async fn b25_enable_release_then_free_failure_is_reported() {
    let fx = Fx::owner_awgm("enable-free-fail").await;
    fx.custom_fircd("exit 7");
    *fx.delete_fail.lock().unwrap() = Some(500);
    let error = fx.enable().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (502, "firc.launch_failed"), "{error:?}");
    assert!(error.message.contains("delete failed"), "{}", error.message);
    let args = fx.args();
    assert_eq!(args.len(), 2, "{args:?}");
    fx.assert_release_arg(1);
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()));
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    awgm_devkit::assert_reaped(fx.last_pid());
}

// B40/B33: OwnedOpGuard можно отпустить в асинхронной задаче: публикация не
// паникует через block_on, все отложенные события доставляются по порядку уже
// с busy=false и сохранённым op.error.
#[tokio::test]
async fn b40_owned_guard_drop_in_async_task_publishes_deferred_events() {
    let fx = Fx::new("async-drop-publish").await;
    let lock = fx.manager.op_lock();
    let (tx, mut rx) =
        tokio::sync::mpsc::unbounded_channel::<(String, bool, Option<String>)>();
    let seen_lock = std::sync::Arc::clone(&lock);
    fx.fake.on("POST", "/events", move |r| {
        if r.body["resource"] == RESOURCE_STATUS {
            let status = seen_lock.status();
            let _ = tx.send((
                r.body["reason"].as_str().unwrap_or_default().to_owned(),
                status.busy,
                status.error,
            ));
        }
    });
    let mut guard = lock.begin_owned(crate::Action::Adopt).expect("замок свободен");
    fx.manager.publish_status("owner");
    fx.manager.publish_status("adopt");
    guard.fail("отказ операции".to_owned());
    tokio::spawn(async move { drop(guard); }).await.unwrap();
    let final_status = crate::OpStatus {
        busy: false,
        action: None,
        error: Some("отказ операции".to_owned()),
    };
    assert_eq!(lock.status(), final_status);
    let first = awgm_devkit::within("первое событие", rx.recv())
        .await
        .expect("событие");
    let second = awgm_devkit::within("второе событие", rx.recv())
        .await
        .expect("событие");
    assert_eq!(
        first,
        ("owner".to_owned(), false, Some("отказ операции".to_owned()))
    );
    assert_eq!(
        second,
        ("adopt".to_owned(), false, Some("отказ операции".to_owned()))
    );
    assert_eq!(lock.status(), final_status);
}
