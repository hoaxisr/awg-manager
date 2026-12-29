//! Допуск к запуску и сам запуск.

use awgm_devkit::assert_reaped;
use super::*;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::os::unix::process::ExitStatusExt;

// B35: production-запуск разрешён только с релиза 0.11.0 (#89, #90, --release).
#[test]
fn b35_authorize_requires_version_with_external_lifecycle() {
    let dir = TmpDir::new("firc");
    for (version, allowed) in [
        ("0.9.2-1", false),
        ("0.9.3-1", false),
        ("0.11.0~git20261224120000.abcdef1-1", false),
        ("0.11.0-1", true),
        ("0.11.1~git20270101000000.abcdef1-1", true),
        ("0.11.0", true),
    ] {
        let result = LaunchSpec::authorize(
            "/opt/bin/fircd",
            "/opt/etc/firc/firc.conf",
            &PackageInfo::Ready {
                version: version.to_owned(),
            },
        );
        assert_eq!(result.is_ok(), allowed, "{version}");
        if !allowed {
            assert!(matches!(
                result.expect_err("должен быть отказ"),
                LaunchRefused::VersionBelowMinimum { .. }
            ));
        }
    }
    for info in [
        PackageInfo::Absent,
        PackageInfo::Unsupported(crate::UnsupportedReason::BinaryWithoutPackage {
            path: PathBuf::from("/opt/bin/fircd"),
        }),
    ] {
        assert!(matches!(
            LaunchSpec::authorize("/opt/bin/fircd", dir.join("firc.conf"), &info),
            Err(LaunchRefused::NotReady(_))
        ));
    }
}

// B35: большой поток stdout/stderr не блокирует процесс и не копится в памяти.
#[test]
fn b35_output_is_discarded_without_blocking() {
    let dir = TmpDir::new("firc");
    let script = script(
        &dir,
        "noisy.sh",
        "dd if=/dev/zero bs=1024 count=256 2>/dev/null\n\
         dd if=/dev/zero bs=1024 count=256 of=/dev/stderr 2>/dev/null\n\
         exit 42",
    );
    let process = spawn_process(&dir, &script).expect("запуск");
    let pid = process.id();
    let (_ctrl, watcher) = process.into_tracked();
    let status = watcher.wait().expect("ожидание");
    assert_eq!(status.code(), Some(42));
    assert_reaped(pid);
}

// B35: ошибка запуска отделена от exit status.
#[test]
fn b35_spawn_error_reports_executable() {
    let dir = TmpDir::new("firc");
    let missing = dir.join("missing-fircd");
    let process = spawn_process(&dir, &missing);
    let error = process.expect_err("запуск должен упасть");
    assert_eq!(error.executable, missing);

    let not_executable = dir.join("not-executable");
    fs::write(&not_executable, "#!/bin/sh\nexit 0\n").expect("файл записывается");
    let mut permissions = fs::metadata(&not_executable)
        .expect("метаданные")
        .permissions();
    permissions.set_mode(0o644);
    fs::set_permissions(&not_executable, permissions).expect("права файла");
    let process = spawn_process(&dir, &not_executable);
    let error = process.expect_err("запуск без execute должен упасть");
    assert_eq!(error.executable, not_executable);
}

// B35: потомки остаются в группе процессов модуля, новая сессия не создаётся.
#[test]
fn b35_child_and_descendant_inherit_module_process_group() {
    let dir = TmpDir::new("firc");
    let pids = dir.join("pids");
    let ready = dir.fifo("ready");
    let script = script(
        &dir,
        "group.sh",
        &format!(
            "echo \"$$\" > '{}'\n/bin/sh -c 'echo $$ >> \"{}\"; printf x > \"{}\"; exec /bin/sleep 30' &\nwait $!",
            pids.display(),
            pids.display(),
            ready.display()
        ),
    );
    let process = spawn_process(&dir, &script).expect("запуск");
    read_byte(&ready);
    let text = fs::read_to_string(&pids).expect("pid-файл");
    let ids: Vec<libc::pid_t> = text
        .split_whitespace()
        .map(|value| value.parse().expect("pid"))
        .collect();
    assert_eq!(ids.len(), 2);
    // SAFETY: getpgid — системный вызов без указателей; 0 означает текущий процесс.
    let own_group = unsafe { libc::getpgid(0) };
    // SAFETY: pid получены от запущенных процессов и не разыменовывают память.
    assert_eq!(unsafe { libc::getpgid(ids[0]) }, own_group);
    // SAFETY: то же для потомка.
    assert_eq!(unsafe { libc::getpgid(ids[1]) }, own_group);

    let (ctrl, watcher) = process.into_tracked();
    ctrl.terminate().expect("SIGTERM");
    assert_eq!(
        watcher.wait().expect("остановка").signal(),
        Some(libc::SIGTERM)
    );
    // SIGTERM ушёл только fircd: потомок остаётся жив в той же группе,
    // групповое завершение принадлежит супервизору ядра.
    // SAFETY: kill с сигналом 0 проверяет существование потомка.
    assert_eq!(0, unsafe { libc::kill(ids[1], 0) });
    // Потомок не входит в teardown фейка; тест обязан убрать его сам.
    // SAFETY: SIGKILL по pid потомка, полученному из /proc-независимого файла.
    let _ = unsafe { libc::kill(ids[1], libc::SIGKILL) };
}
