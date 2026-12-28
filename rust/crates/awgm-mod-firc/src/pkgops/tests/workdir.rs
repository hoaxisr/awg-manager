//! Каталог ipk, остановка модуля и `opkg`, который её пережил.

use super::*;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::os::unix::process::CommandExt;
use std::process::Stdio;
use std::thread;

// B31: каталог ipk создаёт слой, доступ к нему — только владельцу; свой прежний годится.
#[test]
fn b31_ipk_dir_is_private() {
    let fx = Fx::new("private");
    fx.install().unwrap();
    assert_eq!(fs::metadata(fx.join(IPK_DIR)).unwrap().permissions().mode() & 0o777, 0o700);
    fs::remove_dir_all(fx.join("root/opt/lib/opkg/info")).unwrap();
    fx.install().unwrap();
}

// B31: `/tmp` общий: каталог, открытый другим, ссылка и файл на его месте — отказ до команд, чужое
// не тронуто.
#[test]
fn b31_foreign_ipk_dir_is_refused_before_commands() {
    let refused = |fx: &Fx| {
        let e = fx.install().unwrap_err();
        assert!(matches!(&e, PackageOpError::State(m) if m.contains("не каталог панели")), "{e}");
        assert!(calls(fx).is_empty(), "{:?}", calls(fx));
    };
    let chmod = |path: &Path, mode| fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    for mode in [0o770, 0o701] {
        let fx = Fx::new("open");
        let dir = fx.join(IPK_DIR);
        fs::create_dir(&dir).unwrap();
        chmod(&dir, mode);
        refused(&fx);
        assert_eq!(fs::metadata(&dir).unwrap().permissions().mode() & 0o777, mode);
    }
    let fx = Fx::new("link");
    fs::create_dir(fx.join("elsewhere")).unwrap();
    chmod(&fx.join("elsewhere"), 0o700);
    symlink(fx.join("elsewhere"), fx.join(IPK_DIR)).unwrap();
    refused(&fx);
    let fx = Fx::new("file");
    chmod(&fx.file(IPK_DIR, ""), 0o600);
    refused(&fx);
}

// B31: каталог другого пользователя — отказ, какими бы ни были права: root в тестах нет, поэтому чужой
// берётся готовый.
#[test]
fn b31_ipk_dir_of_another_user_is_refused() {
    let fx = Fx::new("owner");
    let foreign = Path::new("/proc/1/fd");
    assert_eq!(fs::symlink_metadata(foreign).unwrap().permissions().mode() & 0o077, 0, "закрыт от остальных");
    let ops = PackageOps::new(fx.join("root"), foreign, fx.join("root/opt/bin/opkg"), Some(fx.join("awgm-fetch")), ReadyCancel::new().unwrap());
    let e = install(&ops).unwrap_err().to_string();
    assert!(e.contains("не каталог панели (владелец 0,"), "{e}");
    assert!(calls(&fx).is_empty());
}

// B33: брошенная подготовка удаляет ipk, установки нет.
#[test]
fn b33_dropped_preparation_removes_file() {
    let fx = Fx::new("dropped");
    let (ops, op) = (fx.ops(), op());
    let ready = ops.prepare_install(&op).unwrap();
    assert_eq!(fx.left(), [IPK]);
    drop(ready);
    assert_eq!((fx.left(), calls(&fx)), (vec![], fx.whole()[..3].to_vec()));
}

/// Установка, которую остановка модуля застала, когда скрипт подал знак.
fn stopped(fx: &Fx, seen: &mut File, ours: File) -> Result<(), PackageOpError> {
    let cancel = ReadyCancel::new().unwrap();
    let ops = ops_with(fx, Some(fx.join("awgm-fetch")), cancel.clone());
    thread::scope(|s| {
        let op = s.spawn(|| install(&ops));
        seen.read_exact(&mut [0]).unwrap();
        drop(ours);
        cancel.cancel();
        op.join().unwrap()
    })
}

// B31, B7: модуль останавливается: загрузка снята, `opkg install` не тронут — операция кончается, не
// дождавшись его, а ipk остаётся, пока тот не закончит.
#[test]
fn b31_shutdown_cuts_download_but_not_opkg() {
    let fx = Fx::new("cut");
    let (mut seen, ours) = fifo(&fx.join("seen"));
    hook(&fx, "fetch", "exec 3> \"$D/seen\"; printf x >&3; sleep 30; printf late >&3");
    let result = stopped(&fx, &mut seen, ours);
    assert_eq!((result, rest(seen).as_str()), (Err(PackageOpError::Interrupted), ""));
    assert_eq!(calls(&fx), fx.whole()[..3]);

    let fx = Fx::new("detach");
    let ((mut seen, ours), release) = fx.paused_install();
    let result = stopped(&fx, &mut seen, ours);
    assert_eq!(result, Err(PackageOpError::Interrupted));
    assert_eq!((fx.ops().installing(), fx.left()), (Ok(true), vec![IPK.to_owned()]));
    drop(release);
    assert_eq!(rest(seen), "done");
}

// B31: модуль со всей группой убит посреди `opkg install` — opkg пишет вывод дальше и доделывает
// установку. Следующий запуск модуля видит его, новой операции не начинает, ждёт конца и убирает ipk.
// Модулем служит этот же тест в отдельном процессе.
#[test]
fn b31_opkg_outlives_module() {
    const DIR: &str = "AWGM_FIRC_TEST_MODULE";
    if let Some(d) = std::env::var_os(DIR) {
        let _ = install(&ops_at(Path::new(&d)));
        return;
    }
    let fx = Fx::new("outlives");
    let ((mut seen, ours), release) = fx.paused_install();
    // Пишущий конец — у модуля (stdin): кончится раньше времени — чтение вернёт конец файла.
    let mut module = Command::new(std::env::current_exe().unwrap())
        .args(["--exact", "pkgops::tests::workdir::b31_opkg_outlives_module"])
        .env(DIR, &*fx.d)
        .process_group(0)
        .stdin(ours)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut entered = [0];
    let n = seen.read(&mut entered).unwrap();
    // SAFETY: системный вызов без указателей; процесс ещё не подобран.
    unsafe { libc::kill(-(module.id() as libc::pid_t), libc::SIGKILL) };
    module.wait().unwrap();

    let ops = fx.ops();
    let before = calls(&fx);
    assert_eq!((n, ops.installing()), (1, Ok(true)));
    let e = install(&ops).unwrap_err();
    assert!(matches!(&e, PackageOpError::Refused(m) if m.contains("opkg ещё ставит")), "{e}");
    let mut ended = ops.install_end().unwrap().expect("opkg ещё идёт");
    assert!(ended.try_recv().is_err());
    assert_eq!((calls(&fx), fx.left()), (before, vec![IPK.to_owned()]));

    drop(release);
    assert_eq!(rest(seen), "done");
    ended.blocking_recv().unwrap();
    assert!(ops.install_end().unwrap().is_none());
    assert_eq!((ops.installing(), fx.left()), (Ok(false), vec![]));
    assert!(matches!(detect(&fx.join("root"), MINIMUM_VERSION), Ok(PackageInfo::Ready { .. })));
}

// B31: замок держит сам `opkg`, а не служба, которую он запустил и оставил.
#[test]
fn b31_service_left_by_opkg_does_not_hold_lock() {
    let fx = Fx::new("service");
    let (_seen, stop) = fifo(&fx.join("stop"));
    hook(&fx, "install", &format!("{}; exec 5< \"$D/stop\"; (cat <&5; echo gone > \"$D/gone\") >/dev/null 2>&1 &", installs(VERSION)));
    let ops = fx.ops();
    install(&ops).unwrap();
    assert_eq!(ops.installing(), Ok(false));
    assert!(!fx.join("gone").exists(), "служба ещё работает");
    drop(stop);
}
