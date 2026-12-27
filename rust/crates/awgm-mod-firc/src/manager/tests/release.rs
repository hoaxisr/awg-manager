//! Когда право группы освобождается с `--release` и без него.

use super::super::*;
use super::fixture::*;
use std::fs;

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

// B7/B25: enable при неперехваченном fircd и вновь взятом праве подтверждает
// --release до освобождения права; при отказе --release право остаётся FIRC.
// Мутация: освободить право без --release → красный.
#[tokio::test]
async fn b25_enable_unreaped_process_releases_only_after_confirmed_release() {
    let fx = Fx::new("enable-unreaped-ok").await;
    fx.adopt().await.unwrap();
    fx.block(|m| m.lock_state().snapshot.phase = Phase::Stopped).await;
    fx.set_holder(None);
    let before = fx.args().len();
    let err = fx.enable().await.unwrap_err();
    assert_eq!((err.status, err.code.as_str()), (409, "firc.launch_failed"), "{err:?}");
    let args = fx.args();
    assert_eq!(args.len(), before + 1, "{args:?}");
    assert!(args.last().unwrap().ends_with("--release"), "{args:?}");
    assert_eq!(*fx.holder.lock().unwrap(), None, "право возвращено после --release");

    let fx = Fx::new("enable-unreaped-fail").await;
    fx.adopt().await.unwrap();
    fx.block(|m| m.lock_state().snapshot.phase = Phase::Stopped).await;
    fx.set_holder(None);
    fx.release_mode(1);
    let err = fx.enable().await.unwrap_err();
    assert!(err.message.contains("высвобождение трафика перед отказом"), "{err:?}");
    assert_eq!(*fx.holder.lock().unwrap(), Some("firc".to_owned()), "право не отдано без --release");
    assert!(
        !fx.fake.requests().iter().any(|r| r.method == "DELETE" && r.path == "/exclusive"),
        "DELETE /exclusive не должен вызываться"
    );
}
