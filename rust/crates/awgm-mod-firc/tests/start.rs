//! B35/B36: код 255 `S99firc start` в окне загрузки — отложенный запуск,
//! вне окна — ошибка; окно определяется по uptime и первому запуску S99firc.

use std::fs;
use std::time::Duration;

use awgm_devkit::TmpDir;
use awgm_mod_firc::{ReadyCancel, StartOutcome, start_standalone};

fn start(root: &awgm_devkit::TmpDir, cancel: &ReadyCancel) -> StartOutcome {
    let tmp = root.join("root/run");
    fs::create_dir_all(&tmp).unwrap();
    start_standalone(&root.join("root"), &tmp, Duration::from_secs(60), cancel).expect("S99firc")
}

fn assert_deferred(outcome: StartOutcome) {
    let StartOutcome::Deferred { reason } = outcome else {
        panic!("ожидался Deferred: {outcome:?}");
    };
    assert_eq!(reason, "startup boom [url]");
}

fn assert_failed(outcome: StartOutcome) {
    let StartOutcome::Failed { exit, reason } = outcome else {
        panic!("ожидался Failed: {outcome:?}");
    };
    assert_eq!(exit.code, Some(255));
    assert_eq!(reason, "startup boom [url]");
}

#[test]
fn b36_start_255_in_boot_window_is_deferred_outside_is_failure() {
    let d = TmpDir::new("firc-start255");
    let root = d.join("root");
    d.script(
        "root/opt/etc/init.d/S99firc",
        "echo 'startup boom http://secret.example/x' >&2\nexit 255",
    );
    let cancel = ReadyCancel::new().expect("cancel");

    // Нет /proc/uptime — окно не подтверждено, код 255 остаётся отказом.
    assert_failed(start(&d, &cancel));

    // uptime <= 300 с — окно загрузки S99firc.
    fs::create_dir_all(root.join("proc")).unwrap();
    fs::write(root.join("proc/uptime"), "100.00 0.00\n").unwrap();
    assert_deferred(start(&d, &cancel));

    // После окна без FIRSTRUN код 255 — настоящий отказ.
    fs::write(root.join("proc/uptime"), "1000.00 0.00\n").unwrap();
    assert_failed(start(&d, &cancel));

    // FIRSTRUN (первый запуск S99firc) не старше 300 с снова открывает окно.
    let initdir = root.join("tmp/firc-init");
    fs::create_dir_all(&initdir).unwrap();
    fs::write(initdir.join(".first-run"), "800\n").unwrap();
    assert_deferred(start(&d, &cancel));

    fs::write(initdir.join(".first-run"), "600\n").unwrap();
    assert_failed(start(&d, &cancel));
}
