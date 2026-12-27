//! Тесты менеджера FIRC.

use super::super::*;
use super::fixture::*;
use awgm_devkit::TmpDir;
use serde_json::json;
use serde_json::Value;
use std::fs;

// B13/B32: отсутствие записи о владельце означает пользователя; adopt пишет
// awgm, ставит метку, берёт право группы и запускает существующий fircd с
// точными аргументами (B10, B35).
#[tokio::test]
async fn b32_b35_adopt_stores_owner_flag_right_and_starts_existing_fircd() {
    let fx = Fx::new("adopt-ok").await;
    assert_eq!(fx.manager.owner(), Owner::User);
    assert!(!fx.data_file.exists());

    fx.adopt().await.expect("adopt");
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    let raw: Value = serde_json::from_slice(&fs::read(&fx.data_file).unwrap()).unwrap();
    assert_eq!(raw, json!({"schema": 1, "owner": "awgm"}));
    assert!(fx.flag());
    assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("firc"));
    assert!(fx.manager.snapshot().running());
    let args = fx.args();
    assert_eq!(args.len(), 1, "{args:?}");
    let expected = format!(
        "--config {} --output-floor error --ready-fd 3",
        fx.root.join("opt/etc/firc/firc.conf").display()
    );
    assert!(args[0].ends_with(&expected), "{args:?}");
    let s99 = fx.s99();
    assert_eq!(s99.len(), 1, "{s99:?}");
    assert!(s99[0].ends_with(" stop"), "{s99:?}");
    assert!(fx.wait_for_publish("adopt").await);
    let pid = fx.last_pid();
    signal(pid, libc::SIGTERM);
    fx.manager.shutdown();
    awgm_devkit::assert_reaped(pid);
}

// B4/B9/B32: adopt не трогает систему при отсутствующем или неподдерживаемом
// пакете и при праве группы у другого модуля (B7).
#[tokio::test]
async fn b32_adopt_refuses_bad_package_or_foreign_right_without_changes() {
    let fx = Fx::new("adopt-refuse").await;
    fx.control("0.9.2-1");
    let error = fx.adopt().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "firc.not_ready"), "{error:?}");
    fx.assert_clean_user();
    assert!(!fx.fake.requests().iter().any(|r| r.path == "/exclusive"));

    fx.remove_package();
    let error = fx.adopt().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "firc.not_ready"));
    assert!(fx.s99().is_empty() && fx.args().is_empty());

    let fx = Fx::new("adopt-foreign").await;
    fx.set_holder(Some("shoes"));
    let error = fx.adopt().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "conflict"));
    assert_eq!(error.details, Some(json!({"holder": "shoes"})));
    fx.assert_clean_user();
}

// B32/B40: S99firc stop вернул ошибку — владелец и метка прежние, право группы
// возвращено, managed fircd не запущен (B7), служба поднята снова: SIGTERM ей
// уже послан, и сама она не вернулась бы.
#[tokio::test]
async fn b32_adopt_stop_failure_rolls_back_flag_and_right() {
    let fx = Fx::new("adopt-stop-fail").await;
    fx.s99_mode("stop-fail");
    let error = fx.adopt().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (502, "firc.standalone_failed"));
    assert!(error.message.contains("stop failed [url]"), "{}", error.message);
    fx.assert_user_stopped(None);
    assert!(fx.args().is_empty());
    let s99 = fx.s99();
    assert_eq!(s99.len(), 2, "{s99:?}");
    fx.assert_s99_stop_restart("adopt-stop-fail");
    assert_eq!(fx.manager.snapshot().last_error.as_deref(), Some(error.message.as_str()));
    assert!(fx.wait_for_publish("adopt").await);
}

// B32: сбой после остановки внешнего процесса (fircd не готов) откатывает
// метку, право и возвращает отдельную службу; процесс перехвачен и не живёт.
#[tokio::test]
async fn b32_adopt_start_failure_restores_standalone_and_reaps_child() {
    let fx = Fx::new("adopt-start-fail").await;
    fx.custom_fircd("exit 7");
    let error = fx.adopt().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (502, "firc.launch_failed"));
    assert!(error.message.contains("fircd не готов"), "{}", error.message);
    assert_eq!(fx.manager.owner(), Owner::User);
    let raw: Value = serde_json::from_slice(&fs::read(&fx.data_file).unwrap()).unwrap();
    assert_eq!(raw, json!({"schema": 1, "owner": "user"}));
    assert_eq!(fx.pending(), None);
    assert!(!fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    fx.assert_s99_stop_restart("adopt-start-fail");
    assert_eq!(fx.start_pids().len(), 1);
    awgm_devkit::assert_reaped(fx.last_pid());
}

// B13/B32/B33: ошибка записи файла данных после запуска fircd откатывает
// запуск, метку, право и возвращает отдельную службу (частичный успех).
#[tokio::test]
async fn b32_adopt_owner_write_failure_stops_child_and_rolls_back() {
    let fx = Fx::new("adopt-store-fail").await;
    fx.manager.fail_next_write("owner_clear");
    let error = fx.adopt().await.unwrap_err();
    assert_eq!(error.code, "internal", "{error:?}");
    let pids = fx.start_pids();
    assert_eq!(pids.len(), 1);
    fx.assert_user_stopped(Some(pids[0]));
    assert!(fx.pending().is_none(), "маркер снят после полного отката");
    assert!(fx.pending_disabled().is_none());
    fx.assert_release_arg(1);
    fx.assert_s99_stop_restart("adopt-store-fail");
}

// B40: ошибка записи маркера до побочных эффектов — чистый отказ без
// изменений системы (ни метки, ни права, ни S99firc, ни процесса).
#[tokio::test]
async fn b40_adopt_marker_write_failure_has_no_side_effects() {
    let fx = Fx::new("adopt-marker-fail").await;
    fx.manager.fail_next_write("pending");
    let error = fx.adopt().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (500, "internal"), "{error:?}");
    assert_eq!(fx.manager.owner(), Owner::User);
    assert!(!fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    assert!(fx.args().is_empty() && fx.s99().is_empty());
    assert!(fx.pending().is_none());
}

// B13/B40/B41: ошибка записи владельца после запуска fircd откатывает
// процесс, метку, право и возвращает отдельную службу; маркер не теряется
// до завершения отката.
#[tokio::test]
async fn b36_return_owner_write_failure_rolls_back() {
    let fx = Fx::new("return-owner-fail").await;
    fx.adopt().await.unwrap();
    let old = fx.last_pid();
    fx.manager.fail_next_write("owner");
    let error = fx.return_to_user().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (500, "internal"), "{error:?}");
    fx.assert_awgm_running(old);
    assert!(fx.pending().is_none());
    assert!(fx.pending_disabled().is_none());
}

// B36/B25: возврат пользователю останавливает дочерний fircd, подтверждает
// --release (не --purge), снимает метку, освобождает право, пишет user и
// запускает S99firc; процесс перехвачен.
#[tokio::test]
async fn b36_return_runs_release_frees_right_and_starts_standalone() {
    let mut fx = Fx::new("return-ok").await;
    fx.adopt().await.unwrap();
    let pid = fx.last_pid();
    fx.return_to_user().await.expect("return");
    fx.assert_user_stopped(Some(pid));
    let raw: Value = serde_json::from_slice(&fs::read(&fx.data_file).unwrap()).unwrap();
    assert_eq!(raw, json!({"schema": 1, "owner": "user"}));
    assert_eq!(fx.args().len(), 2);
    fx.assert_release_arg(1);
    fx.assert_s99_stop_restart("return-ok");
    assert!(fx.wait_for_publish("return").await);
    assert!(fx.crash.try_recv().is_err(), "штатная остановка — не авария");
}

// B36: S99firc не запустился — владелец уже пользователь, метка снята,
// право освобождено, модуль процесс не поднимает, причина в ответе.
#[tokio::test]
async fn b36_return_standalone_failure_keeps_owner_user_and_no_managed_process() {
    let fx = Fx::new("return-s99-fail").await;
    fx.adopt().await.unwrap();
    fx.assert_return_start_failure().await;
    assert_eq!(fx.start_pids().len(), 1, "второй fircd не поднят");
    fx.assert_user_stopped(Some(fx.last_pid()));
    assert_eq!(fx.pending(), None, "попытка запуска сделана — маркер снят");
    assert_eq!(fx.pending_disabled(), None);
    assert!(fx.wait_for_publish("return").await);
}

// B25/B36: отказ --release оставляет владельца AWGM, метку и право, а
// работавший fircd восстанавливается (rollback частичного успеха).
#[tokio::test]
async fn b25_b36_return_release_failure_rolls_back_to_running_managed() {
    let fx = Fx::new("return-release-fail").await;
    fx.adopt().await.unwrap();
    let old = fx.last_pid();
    fx.release_mode(1);
    let error = fx.return_to_user().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "firc.not_released"));
    assert!(error.message.contains("release failed [url]"), "{}", error.message);
    assert_eq!(fx.manager.snapshot().last_error.as_deref(), Some(error.message.as_str()));
    assert!(fx.wait_for_publish("return").await);
    fx.assert_awgm_running(old);
    assert_eq!(fx.pending(), None);
}

// B32/B36: возврат при владельце-пользователе отказывает и ничего не трогает.
#[tokio::test]
async fn b32_return_refuses_user_owner_without_changes() {
    let fx = Fx::new("return-user").await;
    let error = fx.return_to_user().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (409, "firc.owner_user"));
    fx.assert_clean_user();
}

// B7/B12/B32/B37: приведение на старте идемпотентно: владелец AWGM и право
// FIRC при готовом пакете ставят метку и запускают fircd; при праве другого
// модуля ничего не запускается; владелец-пользователь не трогается вовсе.
#[tokio::test]
async fn b32_b7_b37_start_convergence_is_idempotent_and_obeys_right() {
    let fx = Fx::owner_awgm("converge").await;
    fx.set_holder(Some("firc"));
    fx.block(|m| m.converge_on_start()).await.expect("converge");
    assert!(fx.flag());
    assert!(fx.manager.snapshot().running());
    assert_eq!(fx.start_pids().len(), 1);
    // Повторное приведение при уже запущенном процессе не поднимает второй.
    fx.block(|m| m.converge_on_start()).await.expect("повтор");
    assert_eq!(fx.start_pids().len(), 1);

    let fx = Fx::owner_awgm("converge-other").await;
    fx.set_holder(Some("shoes"));
    fx.block(|m| m.converge_on_start()).await.expect("converge-other");
    assert!(fx.flag(), "у владельца AWGM метка стоит");
    assert!(fx.args().is_empty());
    assert!(!fx.manager.snapshot().running());

    let fx = Fx::new("converge-user").await;
    fx.set_holder(Some("firc"));
    fx.block(|m| m.converge_on_start()).await.expect("converge-user");
    assert!(!fx.flag());
    assert!(fx.args().is_empty());
    assert!(fx.s99().is_empty());
    assert!(!fx.fake.requests().iter().any(|r| r.path == "/exclusive"));
}

// B32/B13: владелец-пользователь по умолчанию; явная запись user и чужие
// значения поля разбираются как файл данных модуля.
#[tokio::test]
async fn b13_owner_absence_means_user_and_user_record_roundtrips() {
    let fx = Fx::new("owner-absent").await;
    assert_eq!(fx.manager.owner(), Owner::User);
    assert!(!fx.data_file.exists());
    let data: Data = serde_json::from_str(r#"{"schema":1}"#).expect("без owner — пользователь");
    assert_eq!(data.owner, Owner::User);
    let data: Data = serde_json::from_str(r#"{"schema":1,"owner":"user"}"#).unwrap();
    assert_eq!(data.owner, Owner::User);
    let data: Data = serde_json::from_str(r#"{"schema":1,"owner":"awgm"}"#).unwrap();
    assert_eq!(data.owner, Owner::Awgm);
    let old: Data =
        serde_json::from_str(r#"{"schema":1,"owner":"user","pending":"adopt"}"#).unwrap();
    assert_eq!(old.pending, Some(Pending::Adopt));
    assert_eq!(old.pending_disabled, None, "старый маркер без поля — false");
    let new: Data = serde_json::from_str(
        r#"{"schema":1,"owner":"user","pending":"adopt","pending_disabled":false}"#,
    )
    .unwrap();
    assert_eq!(new.pending_disabled, Some(false));

    let d = TmpDir::new("owner-bad");
    let path = d.join("firc.json");
    fs::write(&path, br#"{"schema":1,"owner":"nobody"}"#).unwrap();
    let before = fs::read(&path).unwrap();
    assert!(awgm_store::load::<Data>(path.clone(), crate::FIRC_SCHEMA, |w| log::warn(w)).is_err());
    assert_eq!(fs::read(&path).unwrap(), before);
}

// B36/B25: отказ освобождения права при возврате откатывает метку и
// работавший принадлежащий процесс; владелец остаётся AWGM.
#[tokio::test]
async fn b36_return_free_right_failure_rolls_back_to_running_awgm() {
    let fx = Fx::new("return-free-fail").await;
    fx.adopt().await.unwrap();
    let old = fx.last_pid();
    *fx.delete_fail.lock().unwrap() = Some(500);
    let error = fx.return_to_user().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (500, "internal"), "{error:?}");
    assert!(error.message.contains("delete failed"), "{}", error.message);
    fx.assert_awgm_running(old);
}



// B36: сбой снятия метки при возврате откатывает процесс и оставляет
// владельца AWGM с правом FIRC; S99firc не запускается.
#[tokio::test]
async fn b36_return_flag_removal_failure_rolls_back() {
    let fx = Fx::new("return-flag-fail").await;
    fx.adopt().await.unwrap();
    let old = fx.last_pid();
    let flag = fx.root.join("opt/etc/firc/disabled");
    fs::remove_file(&flag).unwrap();
    fs::create_dir(&flag).unwrap();
    let error = fx.return_to_user().await.unwrap_err();
    assert_eq!((error.status, error.code.as_str()), (500, "internal"), "{error:?}");
    assert!(error.message.contains("снять метку"), "{}", error.message);
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert_eq!(fx.holder.lock().unwrap().as_deref(), Some("firc"));
    assert!(fx.manager.snapshot().running());
    awgm_devkit::assert_reaped(old);
    assert_eq!(fx.start_pids().len(), 2);
    assert!(!fx.s99().iter().any(|l| l.ends_with(" start")));
    assert!(!fx.s99().iter().any(|l| l.ends_with(" restart")));
    assert_eq!(fx.pending(), None);
}

// B40: чистые отказы (владелец-пользователь, нет пакета, чужое право) не
// меняют lastError/состояние и не публикуют инвалидацию firc.status.
#[tokio::test]
async fn b40_clean_refusals_leave_last_error_and_invalidations_untouched() {
    let fx = Fx::new("clean-refusals").await;
    fx.remove_package();
    let before = fx.manager.snapshot();
    for error in [
        fx.adopt().await.unwrap_err(),
        fx.return_to_user().await.unwrap_err(),
        fx.enable().await.unwrap_err(),
        fx.disable().await.unwrap_err(),
        fx.restart().await.unwrap_err(),
    ] {
        assert_eq!(error.status, 409, "{error:?}");
    }
    assert_eq!(fx.manager.snapshot(), before);
    assert!(fx.publish_reasons().is_empty(), "{:?}", fx.publish_reasons());

    let fx = Fx::new("clean-adopt-foreign").await;
    fx.set_holder(Some("shoes"));
    assert_eq!(fx.adopt().await.unwrap_err().code, "conflict");
    assert_eq!(fx.manager.owner(), Owner::User);
    assert_eq!(fx.manager.snapshot().last_error, None);
    assert!(!fx.flag());
    assert!(fx.publish_reasons().is_empty(), "{:?}", fx.publish_reasons());

    let fx = Fx::owner_awgm("clean-foreign").await;
    fx.set_holder(Some("shoes"));
    assert_eq!(fx.enable().await.unwrap_err().code, "conflict");
    assert_eq!(fx.restart().await.unwrap_err().code, "firc.not_enabled");
    assert_eq!(fx.manager.owner(), Owner::Awgm);
    assert_eq!(fx.manager.snapshot().last_error, None);
    assert!(!fx.flag());
    assert!(fx.publish_reasons().is_empty(), "{:?}", fx.publish_reasons());
}

// B36/B40: код 255 S99firc start в окне загрузки — отложенный запуск, не
// ошибка возврата: владелец user, отказ не пишется в lastError/E.
#[tokio::test]
async fn b36_return_boot_255_is_deferred_success() {
    let fx = Fx::new("return-boot-255").await;
    fx.s99_mode("ignored");
    fx.script(
        "opt/etc/init.d/S99firc",
        "case \"$1\" in\n  stop) exit 0 ;;\n  restart) echo 'startup boom http://secret.example/x' >&2; exit 255 ;;\nesac",
    );
    fx.adopt().await.unwrap();
    fs::create_dir_all(fx.root.join("proc")).unwrap();
    fs::write(fx.root.join("proc/uptime"), "100.00 0.00\n").unwrap();
    fx.return_to_user().await.expect("отложенный запуск — успех");
    assert_eq!(fx.manager.owner(), Owner::User);
    assert!(!fx.flag());
    assert_eq!(*fx.holder.lock().unwrap(), None);
    assert_eq!(fx.manager.snapshot().last_error, None);
    assert!(fx.wait_for_publish("return").await);
}
