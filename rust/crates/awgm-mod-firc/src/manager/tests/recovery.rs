//! Восстановление незавершённой смены владельца на старте.

use super::super::*;
use super::fixture::*;
use std::fs;

// B40: после прерванного S99firc stop старый fircd ещё держит сокет; start
// увидит «already running» и выйдет 0, а restart дождётся старого и поднимет
// службу. Мутация: заменить restart на start → маркер службы не появится.
#[tokio::test]
async fn b40_restart_after_interrupted_stop_handles_already_running() {
    let fx = Fx::build_custom("restart-after-stop", None, |t| {
        // За срок `stop` обязан успеть создать `standalone_running`.
        t.stop_standalone = Duration::from_secs(3);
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
        assert!(error.message.contains("маршрутизацией занят shoes"), "{name}: {error:?}");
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

// B40: смену владельца на старте видно в журнале, обычный старт о ней молчит. Мутация: убрать строку;
// писать её и без маркера → красный.
#[tokio::test]
async fn b40_recovery_on_start_is_logged() {
    for (pending, want) in [
        (Some(Pending::Adopt), Some("прерванная передача FIRC отменена")),
        (Some(Pending::Return), Some("прерванный возврат FIRC пользователю доведён до конца")),
        (None, None),
    ] {
        let fx = Fx::build_custom("start-recovery-log", None, |_| {}).await;
        if let Some(pending) = pending {
            fx.prepare_pending(Owner::User, pending, false).await;
        }
        let (result, lines) = fx.block_capture(|m| m.converge_on_start()).await;
        result.unwrap();
        let said: Vec<_> = lines.iter().filter(|l| l.contains("прерванн")).collect();
        assert_eq!(said.len(), usize::from(want.is_some()), "{pending:?}: {lines:?}");
        assert!(want.is_none_or(|w| said[0].starts_with("I ") && said[0].contains(w)), "{lines:?}");
    }
}

// B40: метка disabled стояла до передачи, а после обрыва её нет — её снял человек:
// восстановление метку не возвращает и оставляет службу запущенной.
#[tokio::test]
async fn b40_disabled_removed_by_user_after_crash_is_not_restored() {
    for point in ["adopt:pending", "adopt:stop", "adopt:start"] {
        let mut fx = Fx::new("flag-removed-by-user").await;
        crate::system::set_disabled(&fx.root).unwrap();
        fx.crash_after(point, |m| m.adopt()).await;
        assert_eq!(fx.pending_disabled(), Some(true), "{point}");
        fx.restart_manager().await;
        crate::system::remove_disabled(&fx.root).unwrap();
        fx.converge_ok(point).await;
        fx.assert_user_recovered(point);
    }
}
