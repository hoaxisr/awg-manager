//! Бюджеты и сроки: старт, `--release`, `S99firc`.

use awgm_devkit::assert_reaped;
use super::super::*;
use super::fixture::*;
use std::fs::{self, OpenOptions};
use std::time::Duration;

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

// B40/B36: единый стартовый дедлайн ограничивает и восстановление
// standalone-службы; попытка сделана — маркер снят при таймауте. Мутация:
// не передавать deadline в recover_standalone_attempt → тест ждёт до 5 с и падает.
#[tokio::test]
async fn b40_startup_deadline_caps_pending_service_restart() {
    let fx = Fx::build_custom("start-restart-deadline", None, |t| {
        t.start_budget = Duration::from_millis(200);
        t.start_cleanup_reserve = Duration::from_millis(60);
        t.start_standalone = Duration::from_secs(5);
        t.stop_standalone = Duration::from_millis(800);
    })
    .await;
    fx.prepare_pending(Owner::User, Pending::Return, false).await;
    let pid_file = fx.d.join("s99.pid");
    fx.script(
        "opt/etc/init.d/S99firc",
        &format!(
            "printf '%s' $$ > '{}'\ncase \"$1\" in restart) exec /bin/sleep 30 ;; esac\nexit 0",
            pid_file.display()
        ),
    );
    fx.manager.clear_observed_budgets();
    let result = tokio::time::timeout(
        Duration::from_secs(2),
        fx.block(|m| m.converge_on_start()),
    )
    .await
    .expect("восстановление службы обязано уложиться в стартовый дедлайн");
    let error = result.expect_err("restart не успел");
    assert!(
        error.message.contains("S99firc restart не завершился до срока"),
        "{error:?}"
    );
    assert!(error.message.contains("продолжает запуск"), "{error:?}");
    let pid: u32 = fs::read_to_string(&pid_file).unwrap().trim().parse().unwrap();
    signal(pid, libc::SIGKILL);
    awgm_devkit::within("reap S99firc", async {
        while std::path::Path::new(&format!("/proc/{pid}")).exists() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    })
    .await;
    assert_reaped(pid);
    assert_eq!(fx.pending(), None, "попытка restart сделана — маркер снят");
    assert_eq!(fx.pending_disabled(), None);
    assert_eq!(fx.manager.owner(), Owner::User);
    assert!(!fx.flag());
    let budgets = fx.manager.observed_budgets();
    let start = budgets
        .iter()
        .filter_map(|(kind, d)| (*kind == "start_standalone").then_some(*d))
        .next()
        .expect("бюджет start_standalone");
    assert!(
        start > Duration::ZERO && start <= fx.timings.start_budget,
        "{start:?} при стартовом дедлайне {:?}",
        fx.timings.start_budget
    );
    assert!(start < fx.timings.start_standalone, "{start:?}");
}

// B40: S99firc stop дольше срока старта (настоящий ждёт зависший fircd 60 с):
// старт отказывает, сохраняет маркер и право и отсылает в панель, а действие из
// панели доводит смену владельца до конца.
#[tokio::test]
async fn b40_slow_standalone_stop_fails_start_and_completes_from_panel() {
    for (name, owner, pending) in [
        ("slow-stop-return", Owner::Awgm, Pending::Return),
        ("slow-stop-adopt", Owner::User, Pending::AdoptStarted),
    ] {
        let fx = Fx::build_custom(name, None, |t| {
            t.start_budget = Duration::from_millis(300);
            t.ready_operation = Duration::from_secs(10);
            t.release = Duration::from_secs(10);
            t.stop_standalone = Duration::from_secs(10);
            t.start_standalone = Duration::from_secs(10);
        })
        .await;
        fx.prepare_pending(owner, pending, false).await;
        fx.set_holder(Some("firc"));
        fx.script(
            "opt/etc/init.d/S99firc",
            "case \"$1\" in stop) exec /bin/sleep 1 ;; esac\nexit 0",
        );
        let error = fx.block(|m| m.converge_on_start()).await.unwrap_err();
        assert!(error.message.contains("повторите действие с FIRC из панели"), "{name}: {error:?}");
        assert_eq!(fx.pending(), Some(pending), "{name}");
        assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("firc"), "{name}");
        assert!(!fx.released(), "{name}: {:?}", fx.args());

        if owner == Owner::Awgm {
            fx.return_to_user().await.unwrap_or_else(|e| panic!("{name}: {e}"));
            fx.assert_user_marker_cleared(name);
        } else {
            fx.adopt().await.unwrap_or_else(|e| panic!("{name}: {e}"));
            assert_eq!(fx.manager.owner(), Owner::Awgm, "{name}");
            assert_eq!(fx.pending(), None, "{name}");
        }
        assert!(fx.released(), "{name}: {:?}", fx.args());
    }
}

// B40: бюджеты передаются в каждый путь, а не только хранятся в константах.
fn tune_budgets(t: &mut Timings) {
    t.ready_operation = Duration::from_millis(611);
    t.start_budget = Duration::from_millis(511);
    t.start_cleanup_reserve = Duration::from_millis(111);
    t.stop_start_grace = Duration::from_millis(71);
    t.stop_operation = Duration::from_millis(411);
    t.stop_shutdown = Duration::from_millis(311);
    t.shutdown_release_reserve = Duration::from_millis(101);
    t.shutdown_stop_grace = Duration::from_millis(61);
    t.release = Duration::from_millis(211);
    t.stop_standalone = Duration::from_millis(711);
    t.start_standalone = Duration::from_millis(811);
    t.kill_grace = Duration::from_millis(111);
}

#[tokio::test]
async fn b40_budget_paths_pass_selected_values() {
    let fx = Fx::build_custom("budgets", None, tune_budgets).await;
    let check = |kind: &'static str, value: Duration| {
        assert!(
            fx.manager.observed_budgets().contains(&(kind, value)),
            "{kind} {value:?}: {:?}",
            fx.manager.observed_budgets()
        );
    };
    fx.adopt().await.unwrap();
    check("stop_standalone", fx.timings.stop_standalone);
    check("ready", fx.timings.ready_operation);

    fx.manager.clear_observed_budgets();
    fx.disable().await.unwrap();
    check("stop", fx.timings.stop_operation);
    check("release", fx.timings.release);

    fx.manager.clear_observed_budgets();
    fx.enable().await.unwrap();
    check("ready", fx.timings.ready_operation);

    fx.manager.clear_observed_budgets();
    fx.return_to_user().await.unwrap();
    check("stop", fx.timings.stop_operation);
    check("stop_standalone", fx.timings.stop_standalone);
    check("release", fx.timings.release);
    check("start_standalone", fx.timings.start_standalone);

    fx.adopt().await.unwrap();
    fx.manager.clear_observed_budgets();
    fx.restart().await.unwrap();
    check("stop", fx.timings.stop_operation);
    check("ready", fx.timings.ready_operation);

    fx.manager.clear_observed_budgets();
    fx.block(|m| m.shutdown()).await;
    check("stop", fx.timings.shutdown_stop_grace);
    assert!(!fx.manager.observed_budgets().iter().any(|(_, d)| *d == fx.timings.stop_operation));

    let startup = Fx::build_custom("budgets-startup", Some(Owner::Awgm), tune_budgets).await;
    startup.set_holder(Some("firc"));
    startup.manager.clear_observed_budgets();
    startup.block(|m| m.converge_on_start()).await.unwrap();
    let ready = startup
        .manager
        .observed_budgets()
        .into_iter()
        .find(|(kind, _)| *kind == "ready")
        .expect("бюджет готовности на старте");
    let ready_cap = startup.timings.start_budget - startup.timings.start_cleanup_reserve;
    assert!(ready.1 > Duration::ZERO && ready.1 <= ready_cap, "{ready:?} > {ready_cap:?}");
    assert!(!startup
        .manager
        .observed_budgets()
        .contains(&("ready", startup.timings.ready_operation)));
}

// B40: отмена S99firc stop запускает восстановление standalone даже при уже
// взведённой отмене (`LeaveRunning` не подавляется кодовой отменой).
#[tokio::test]
async fn b40_cancelled_standalone_stop_restores_standalone_despite_cancel() {
    let fx = Fx::new("cancel-stop").await;
    let armed = fx.d.fifo("armed");
    let (start_path, start_file) = fx.d.pipe("started");
    fx.script(
        "opt/etc/init.d/S99firc",
        &format!(
            "case \"$1\" in\n\
               stop) printf x > '{}'; exec /bin/sleep 30 ;;\n\
               restart) printf 'ok\\n' > '{}' ;;\n\
             esac",
            armed.display(),
            start_path.display()
        ),
    );
    let m = fx.manager.clone();
    let adopt = tokio::spawn(async move { tokio::task::spawn_blocking(move || m.adopt()).await.unwrap() });
    let armed_path = armed.clone();
    let reader = tokio::task::spawn_blocking(move || {
        use std::io::Read;
        let mut byte = [0u8; 1];
        fs::File::open(&armed_path).unwrap().read_exact(&mut byte).unwrap();
    });
    reader.await.unwrap();
    fx.shutdown().await;
    let error = adopt.await.unwrap().unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (503, "unavailable"), "{error:?}");
    fx.assert_user_unowned("cancel-stop");
    assert_eq!(awgm_devkit::pipe_line(start_file).await, "ok");
}

// B40: просроченный S99firc stop тоже восстанавливает standalone-службу.
#[tokio::test]
async fn b40_timed_out_standalone_stop_restores_standalone() {
    let fx = Fx::build_custom("timeout-stop", None, |t| {
        t.stop_standalone = Duration::from_millis(100);
    })
    .await;
    let (start_path, start_file) = fx.d.pipe("started");
    fx.script(
        "opt/etc/init.d/S99firc",
        &format!(
            "case \"$1\" in\n\
               stop) exec /bin/sleep 30 ;;\n\
               restart) printf 'ok\\n' > '{}' ;;\n\
             esac",
            start_path.display()
        ),
    );
    fx.assert_adopt_stop_timeout().await;
    fx.assert_user_unowned("timeout-stop");
    assert_eq!(awgm_devkit::pipe_line(start_file).await, "ok");
}
