//! Остановка модуля: когда зовётся `fircd --release` и сколько ждут `fircd` (B11, B25, B40).

use awgm_devkit::assert_reaped;
use super::super::*;
use super::fixture::*;
use std::time::Duration;
use std::fs;

/// `fircd` с правилами в файле `rules`: запуск ставит, `--release` снимает.
/// Файл `hang` — SIGTERM не действует, `noready` — готовность не сообщается.
async fn with_rules(name: &str, owner: Option<Owner>) -> Fx {
    let fx = Fx::build_custom(name, owner, |t| {
        t.ready_operation = Duration::from_secs(5);
        t.stop_operation = Duration::from_millis(200);
        t.stop_shutdown = Duration::from_secs(5);
        t.shutdown_release_reserve = Duration::from_secs(2);
        t.kill_grace = Duration::from_secs(1);
        t.release = Duration::from_secs(5);
    })
    .await;
    let d = fx.d.display();
    let body = fx.fircd_body(
        &format!(
            ": > '{d}/rules'\n\
             if [ -e '{d}/hang' ]; then trap '' TERM; else trap 'exit 0' TERM; fi\n\
             [ -e '{d}/noready' ] || printf '1' >&3\n\
             exec 3>&-\n\
             while :; do sleep 0.02; done"
        ),
        &format!("[ ! -e '{d}/release_mode' ] || exit 1\nrm -f '{d}/rules'"),
    );
    fx.script("opt/bin/fircd", &body);
    fx
}

impl Fx {
    fn mark(&self, name: &str) {
        fs::write(self.d.join(name), "").unwrap();
    }

    fn rules(&self) -> bool {
        self.d.join("rules").exists()
    }

    fn releases(&self) -> usize {
        self.args().iter().filter(|a| a.ends_with("--release")).count()
    }
}

// B11/B25: `--release` при остановке модуля — только после своего SIGKILL. После
// чистой остановки и после падения `fircd` барьер остаётся.
#[tokio::test]
async fn b11_b25_shutdown_keeps_rules_after_clean_stop_and_crash() {
    let fx = with_rules("stop-clean", None).await;
    fx.adopt().await.unwrap();
    fx.shutdown().await;
    awgm_devkit::assert_reaped(fx.last_pid());
    assert!(fx.rules() && !fx.released(), "чистая остановка: {:?}", fx.args());

    let mut fx = with_rules("stop-crash", None).await;
    fx.adopt().await.unwrap();
    signal(fx.last_pid(), libc::SIGKILL);
    fx.crash.recv().await.expect("сигнал аварии");
    fx.shutdown().await;
    assert!(fx.rules() && !fx.released(), "падение: {:?}", fx.args());
}

// B25/B28: зависший `fircd` снят SIGKILL — его правила снимает `--release`, и при
// остановке модуля, и если снят он раньше: не готов на старте или без потока перехвата.
#[tokio::test]
async fn b25_shutdown_releases_after_sigkill() {
    let fx = with_rules("stop-killed", None).await;
    fx.mark("hang");
    fx.adopt().await.unwrap();
    fx.shutdown().await;
    awgm_devkit::assert_reaped(fx.last_pid());
    assert!(!fx.rules(), "{:?}", fx.args());

    for (name, noready) in [("stop-killed-noready", true), ("stop-killed-noreaper", false)] {
        let fx = with_rules(name, Some(Owner::Awgm)).await;
        fx.set_holder(Some("firc"));
        if noready {
            fx.mark("hang");
            fx.mark("noready");
        } else {
            fx.manager.inner.fail_reaper_spawn.store(true, AtomicOrdering::Release);
        }
        fx.block(|m| m.converge_on_start()).await.expect_err(name);
        awgm_devkit::assert_reaped(fx.last_pid());
        assert!(fx.rules() && !fx.released(), "{name}: {:?}", fx.args());
        fx.shutdown().await;
        assert!(!fx.rules(), "{name}: {:?}", fx.args());
    }
}

// B25/B28: после SIGKILL `--release` при остановке уже не нужен, если его
// подтвердила сама операция или за правила отвечает новый готовый `fircd`.
#[tokio::test]
async fn b25_shutdown_does_not_repeat_settled_release() {
    let fx = with_rules("stop-released", None).await;
    fx.mark("hang");
    fx.adopt().await.unwrap();
    fx.disable().await.unwrap();
    assert_eq!(fx.releases(), 1);
    fx.shutdown().await;
    assert_eq!(fx.releases(), 1, "{:?}", fx.args());

    let fx = with_rules("stop-replaced", None).await;
    fx.mark("hang");
    fx.adopt().await.unwrap();
    fs::remove_file(fx.d.join("hang")).unwrap();
    fx.restart().await.unwrap();
    fx.shutdown().await;
    assert!(fx.rules() && !fx.released(), "{:?}", fx.args());
}

// B7/B32: владелец — пользователь или замок `fircd` у другого движка: остановка
// модуля `fircd` не зовёт и отказов не пишет.
#[tokio::test]
async fn b7_b32_shutdown_leaves_foreign_firc_alone() {
    for (name, owner, holder) in [
        ("stop-user", Owner::User, None),
        ("stop-engine", Owner::Awgm, Some("shoes")),
    ] {
        let fx = with_rules(name, Some(owner)).await;
        fx.set_holder(holder);
        fx.mark("release_mode");
        fx.block(|m| m.converge_on_start()).await.unwrap();
        let ((), lines) = fx.block_capture(|m| m.shutdown()).await;
        assert!(fx.args().is_empty(), "{name}: {:?}", fx.args());
        assert!(lines.is_empty(), "{name}: {lines:?}");
    }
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

// B33/B40: shutdown не завершается, пока идёт активная операция.
// Мутация: убрать ожидание активных операций → тест не получает сигнал ожидания.
#[tokio::test]
async fn b40_shutdown_waits_for_active_operation() {
    let fx = Fx::new("shutdown-active").await;
    let manager = fx.manager.clone();
    let active = manager.enter().unwrap();
    let (tx, rx) = tokio::sync::oneshot::channel();
    manager.set_shutdown_waiting_hook(tx);
    let m = manager.clone();
    let shutdown = tokio::task::spawn_blocking(move || m.shutdown());
    tokio::time::timeout(Duration::from_secs(2), rx)
        .await
        .expect("shutdown дошёл до ожидания активной операции")
        .expect("сигнал ожидания");
    assert!(!shutdown.is_finished(), "shutdown не должен обгонять активную операцию");
    drop(active);
    shutdown.await.unwrap();
}
