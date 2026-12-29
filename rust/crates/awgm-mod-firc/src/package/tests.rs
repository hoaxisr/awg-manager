use super::*;
use awgm_devkit::TmpDir;

fn supported_cases() -> Vec<(&'static str, &'static str, bool)> {
    vec![
        ("0.9.0", "0.9.0", true),
        ("0.9.0-2", "0.9.0", true),
        ("0.10.0", "0.9.9", true),
        ("0.8.6~git", "0.8.6", false),
        ("0.8.6~git", "0.8.5", true),
        ("0.8.5", "0.9.0", false),
        ("", "0", false),
        ("", "0.9.0", false),
    ]
}

// B4: TestDetect_Absent.
#[test]
fn b4_absent_without_control_and_binaries() {
    let root = TmpDir::new("firc");
    root.file("opt/lib/opkg/info/curl.list", "/opt/bin/curl\n");

    assert_eq!(
        detect(&root, MINIMUM_VERSION).expect("состояние читается"),
        PackageInfo::Absent
    );
}

// B4: TestDetect_Ready.
#[test]
fn b4_ready_with_supported_control_version() {
    let root = TmpDir::new("firc");
    root.file(
        "opt/lib/opkg/info/firc.control",
        "Package: firc\nVersion: 0.9.0-1\nArchitecture: mipsel-3.4\n",
    );
    root.file("opt/sbin/fircd", "bin");

    assert_eq!(
        detect(&root, "0.9.0").expect("состояние читается"),
        PackageInfo::Ready {
            version: "0.9.0-1".to_owned()
        }
    );
}

// B4: TestDetect_UnsupportedOlder и TestMinVersion_Pinned.
#[test]
fn b4_unsupported_older_names_both_versions() {
    let root = TmpDir::new("firc");
    root.file(
        "opt/lib/opkg/info/firc.control",
        "Package: firc\nVersion: 0.8.5-1\n",
    );
    root.file("opt/sbin/fircd", "bin");

    let info = detect(&root, "0.9.0").expect("состояние читается");
    assert_eq!(
        info,
        PackageInfo::Unsupported(UnsupportedReason::VersionBelowMinimum {
            version: "0.8.5-1".to_owned(),
            minimum: "0.9.0".to_owned(),
        })
    );
    let PackageInfo::Unsupported(reason) = info else {
        unreachable!("проверено выше");
    };
    let text = reason.to_string();
    assert!(text.contains("0.8.5-1"), "{text}");
    assert!(text.contains("0.9.0"), "{text}");
}

// B4/B35: минимальная версия 0.11.0 и граница вокруг неё.
#[test]
fn b4_minimum_version_is_pinned_to_launch_floor() {
    assert_eq!(MINIMUM_VERSION, "0.11.0");
    for (version, expected) in [
        ("0.9.2-1", false),
        ("0.9.3-1", false),
        ("0.11.0~git20261224120000.abcdef1-1", false),
        ("0.11.0", true),
        ("0.11.0-1", true),
        ("0.11.1-1", true),
    ] {
        assert_eq!(
            is_supported(version, MINIMUM_VERSION),
            expected,
            "{version}"
        );
    }
}

// B5: путь к исполняемому файлу пакета строится относительно root.
#[test]
fn b5_binary_path_is_under_opt_bin() {
    let root = TmpDir::new("firc");
    assert_eq!(binary_path(&root), root.join("opt/bin/fircd"));
}

// B3/B4: TestDetect_UnsupportedBinaryWithoutPackage для /opt/sbin/fircd.
#[test]
fn b3_b4_unsupported_binary_without_package() {
    let root = TmpDir::new("firc");
    root.file("opt/bin/fircd", "bin");

    match detect(&root, MINIMUM_VERSION).expect("состояние читается") {
        PackageInfo::Unsupported(UnsupportedReason::BinaryWithoutPackage { path }) => {
            assert!(path.ends_with("opt/bin/fircd"), "{}", path.display());
        }
        other => panic!("неожиданное состояние: {other:?}"),
    }
}

// B3/B4: второй путь бинаря проверяется так же, как первый.
#[test]
fn b3_b4_unsupported_sbin_binary_without_package() {
    let root = TmpDir::new("firc");
    root.file("opt/sbin/fircd", "bin");

    match detect(&root, MINIMUM_VERSION).expect("состояние читается") {
        PackageInfo::Unsupported(UnsupportedReason::BinaryWithoutPackage { path }) => {
            assert!(path.ends_with("opt/sbin/fircd"), "{}", path.display());
        }
        other => panic!("неожиданное состояние: {other:?}"),
    }
}

// B4: TestDetect_UnreadableInfoDirIsError — файл на месте каталога.
#[test]
fn b4_unreadable_info_dir_is_io_error_even_under_root() {
    let root = TmpDir::new("firc");
    root.file("opt/lib/opkg/info", "not a directory");

    let error = detect(&root, MINIMUM_VERSION).expect_err("нужна ошибка I/O");
    assert_eq!(error.path(), root.join(OPKG_INFO_DIR));
}

// B4: ошибка чтения control-файла не превращается в absent.
#[test]
fn b4_unreadable_control_is_io_error() {
    let root = TmpDir::new("firc");
    fs::create_dir_all(root.join("opt/lib/opkg/info/firc.control")).expect("каталог создаётся");

    let error = detect(&root, MINIMUM_VERSION).expect_err("нужна ошибка I/O");
    assert_eq!(error.path(), root.join(PACKAGE_CONTROL));
}

// B4: ошибка Lstat бинаря, отличная от «нет файла», — ошибка I/O.
#[test]
fn b4_binary_metadata_error_is_io_error() {
    let root = TmpDir::new("firc");
    fs::create_dir_all(root.join("opt/lib/opkg/info")).expect("каталог создаётся");
    root.file("opt/sbin", "not a directory");

    let error = detect(&root, MINIMUM_VERSION).expect_err("нужна ошибка I/O");
    assert_eq!(error.path(), root.join(SBIN_FIRCD));
}

// B4: пустая или отсутствующая Version — unsupported, а не ошибка I/O.
#[test]
fn b4_empty_or_missing_version_is_unsupported() {
    for control in [
        "Package: firc\n",
        "Package: firc\nVersion:\n",
        "Version:   \r\n",
    ] {
        let root = TmpDir::new("firc");
        root.file("opt/lib/opkg/info/firc.control", control);

        let info = detect(&root, MINIMUM_VERSION).expect("состояние читается");
        let PackageInfo::Unsupported(reason) = info else {
            panic!("control {control:?}: {info:?}");
        };
        assert!(
            matches!(&reason, UnsupportedReason::VersionBelowMinimum { version, .. } if version.is_empty()),
            "control: {control:?}"
        );
        assert!(reason.to_string().contains("нет версии"), "{reason}");
    }
}

// B4: готовый пакет не требует наличия бинаря — семантика Go сохранена.
#[test]
fn b4_ready_package_does_not_require_binary() {
    let root = TmpDir::new("firc");
    root.file(
        "opt/lib/opkg/info/firc.control",
        "Package: firc\nVersion: 0.11.0-1\n",
    );

    assert_eq!(
        detect(&root, MINIMUM_VERSION).expect("состояние читается"),
        PackageInfo::Ready {
            version: "0.11.0-1".to_owned()
        }
    );
}

// B3: Lstat не следует по сломанной ссылке — это присутствие бинаря.
#[cfg(unix)]
#[test]
fn b3_broken_symlink_binary_counts_as_present() {
    use std::os::unix::fs::symlink;

    let root = TmpDir::new("firc");
    fs::create_dir_all(root.join("opt/sbin")).expect("каталог создаётся");
    symlink(
        root.join("missing-target"),
        root.join("opt/sbin/fircd"),
    )
    .expect("ссылка создаётся");

    assert!(matches!(
        detect(&root, MINIMUM_VERSION).expect("состояние читается"),
        PackageInfo::Unsupported(UnsupportedReason::BinaryWithoutPackage { .. })
    ));
}

// B4: файл Version может быть после других полей и с CRLF.
#[test]
fn b4_control_version_is_read_from_first_version_line() {
    let root = TmpDir::new("firc");
    root.file(
        "opt/lib/opkg/info/firc.control",
        "Package: firc\r\nVersion: 0.11.0-3\r\nVersion: 0.1.0\r\n",
    );

    assert_eq!(
        detect(&root, MINIMUM_VERSION).expect("состояние читается"),
        PackageInfo::Ready {
            version: "0.11.0-3".to_owned()
        }
    );
}

// B4: TestSupported.
#[test]
fn b4_supported_table_matches_go_semantics() {
    for (version, minimum, expected) in supported_cases() {
        assert_eq!(
            is_supported(version, minimum),
            expected,
            "{version:?} против {minimum:?}"
        );
    }
}

// B4: числовые группы сравниваются без переполнения.
#[test]
fn b4_compare_versions_numeric_groups_and_leading_zeroes() {
    assert_eq!(compare_versions("1.001", "1.1"), Ordering::Equal);
    assert_eq!(compare_versions("1.0002", "1.2"), Ordering::Equal);
    assert_eq!(compare_versions("1.10", "1.9"), Ordering::Greater);
    assert_eq!(
        compare_versions("1.9999999999999999999999999999", "1.2"),
        Ordering::Greater
    );
    assert_eq!(compare_versions("000", ""), Ordering::Equal);
}

// B4: ревизия сравнивается только после последнего дефиса.
#[test]
fn b4_compare_versions_revision_semantics() {
    assert_eq!(compare_versions("1.0-2", "1.0-10"), Ordering::Less);
    assert_eq!(compare_versions("1.0", "1.0-0"), Ordering::Equal);
    assert_eq!(compare_versions("1.0-1", "1.0-1"), Ordering::Equal);
    assert_eq!(compare_versions("1.0-1", "1.0"), Ordering::Greater);
}

// B4: тильда младше конца строки, буквы младше прочих знаков.
#[test]
fn b4_compare_versions_tilde_letters_and_punctuation() {
    assert_eq!(compare_versions("1.0~rc1", "1.0"), Ordering::Less);
    assert_eq!(compare_versions("1.0~~", "1.0~"), Ordering::Less);
    assert_eq!(compare_versions("1.0a", "1.0+"), Ordering::Less);
    assert_eq!(compare_versions("1.0a", "1.0A"), Ordering::Greater);
    assert_eq!(compare_versions("1.0", "1.0~rc1"), Ordering::Greater);
}
