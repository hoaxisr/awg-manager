use std::cmp::Ordering;
use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Минимальная поддерживаемая версия пакета firc — одна на статус и запуск (B4, B35).
///
/// Модулю нужны изменения PR firc #89 (`disabled`), #90 (readiness-FD) и коммита
/// `55a6ad7a` (`fircd --release`). Все три вошли в стабильный релиз `0.10.0`;
/// сборочные `0.10.0~git…` отклоняются: их наличия они не доказывают.
pub const MINIMUM_VERSION: &str = "0.10.0";

const OPKG_INFO_DIR: &str = "opt/lib/opkg/info";
const PACKAGE_CONTROL: &str = "opt/lib/opkg/info/firc.control";
const SBIN_FIRCD: &str = "opt/sbin/fircd";
const BIN_FIRCD: &str = "opt/bin/fircd";

/// Состояние установленного пакета firc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PackageInfo {
    /// Нет ни пакета, ни бинаря fircd.
    Absent,
    /// Пакет установлен, версия не ниже минимальной.
    Ready { version: String },
    /// Пакет или бинарь есть, но работать с ними нельзя.
    Unsupported(UnsupportedReason),
}

/// Причина состояния [`PackageInfo::Unsupported`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// Версия пакета отсутствует или ниже минимальной.
    VersionBelowMinimum { version: String, minimum: String },
    /// Бинарь fircd есть, а пакета firc нет.
    BinaryWithoutPackage { path: PathBuf },
}

impl fmt::Display for UnsupportedReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::VersionBelowMinimum { version, minimum } if version.is_empty() => {
                write!(f, "у пакета firc нет версии, нужна не ниже {minimum}")
            }
            Self::VersionBelowMinimum { version, minimum } => {
                write!(f, "версия firc {version} ниже минимальной {minimum}")
            }
            Self::BinaryWithoutPackage { path } => {
                write!(f, "{} есть, а пакета firc нет", path.display())
            }
        }
    }
}

/// Ошибка чтения состояния установки.
#[derive(Debug)]
pub struct PackageStateError {
    path: PathBuf,
    source: io::Error,
}

impl PackageStateError {
    fn new(path: impl Into<PathBuf>, source: io::Error) -> Self {
        Self {
            path: path.into(),
            source,
        }
    }

    /// Путь, при чтении которого возникла ошибка.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Исходная ошибка ввода-вывода.
    pub fn io_error(&self) -> &io::Error {
        &self.source
    }
}

impl fmt::Display for PackageStateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "не удалось определить состояние пакета firc ({}): {}",
            self.path.display(),
            self.source
        )
    }
}

impl Error for PackageStateError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// Определяет состояние пакета firc под указанным корнем.
///
/// Все пути читаются относительно `root`; сам корень не изменяется и не
/// проверяется отдельно. `minimum_version` передаётся явно, чтобы вызывающий
/// код не зависел от изменяемого глобального состояния.
pub fn detect(root: &Path, minimum_version: &str) -> Result<PackageInfo, PackageStateError> {
    let info_dir = rooted(root, OPKG_INFO_DIR);
    let entries = match fs::read_dir(&info_dir) {
        Ok(entries) => Some(entries),
        Err(error) if error.kind() == io::ErrorKind::NotFound => None,
        Err(source) => return Err(PackageStateError::new(info_dir, source)),
    };

    let mut has_control = false;
    if let Some(entries) = entries {
        for entry in entries {
            let entry = entry.map_err(|source| PackageStateError::new(&info_dir, source))?;
            if entry.file_name() == "firc.control" {
                has_control = true;
            }
        }
    }

    if has_control {
        let control_path = rooted(root, PACKAGE_CONTROL);
        let control = match fs::read_to_string(&control_path) {
            Ok(control) => control,
            // Файл могли удалить между чтением каталога и чтением control.
            Err(error) if error.kind() == io::ErrorKind::NotFound => String::new(),
            Err(source) => return Err(PackageStateError::new(control_path, source)),
        };
        let version = control_version(&control);
        if is_supported(&version, minimum_version) {
            return Ok(PackageInfo::Ready { version });
        }
        return Ok(PackageInfo::Unsupported(
            UnsupportedReason::VersionBelowMinimum {
                version,
                minimum: minimum_version.to_owned(),
            },
        ));
    }

    for relative in [SBIN_FIRCD, BIN_FIRCD] {
        let path = rooted(root, relative);
        // Lstat, как в Go: даже сломанная ссылка означает присутствие бинаря.
        match fs::symlink_metadata(&path) {
            Ok(_) => {
                return Ok(PackageInfo::Unsupported(
                    UnsupportedReason::BinaryWithoutPackage { path },
                ));
            }
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(source) => return Err(PackageStateError::new(path, source)),
        }
    }

    Ok(PackageInfo::Absent)
}

/// Проверяет, не ниже ли версия пакета минимальной.
///
/// Пустая версия не поддерживается.
pub fn is_supported(version: &str, minimum_version: &str) -> bool {
    !version.is_empty() && compare_versions(version, minimum_version) != Ordering::Less
}

/// Сравнивает версии по правилам opkg/dpkg.
///
/// Учитываются ревизия после последнего `-`, `~` младше конца строки, буквы
/// младше прочих нецифровых символов и числовые группы без переполнения.
pub fn compare_versions(left: &str, right: &str) -> Ordering {
    let (left_upstream, left_revision) = split_revision(left);
    let (right_upstream, right_revision) = split_revision(right);

    verrevcmp(left_upstream, right_upstream).then_with(|| verrevcmp(left_revision, right_revision))
}

/// Путь к бинарю `fircd` пакета под указанным корнем (`/opt/bin/fircd`).
pub fn binary_path(root: &Path) -> PathBuf {
    rooted(root, BIN_FIRCD)
}

fn rooted(root: &Path, relative: &str) -> PathBuf {
    root.join(relative)
}

fn control_version(control: &str) -> String {
    for line in control.split('\n') {
        if let Some(version) = line.strip_prefix("Version:") {
            return version.trim().to_owned();
        }
    }
    String::new()
}

fn split_revision(version: &str) -> (&str, &str) {
    match version.rsplit_once('-') {
        Some((upstream, revision)) => (upstream, revision),
        None => (version, ""),
    }
}

fn is_digit(byte: u8) -> bool {
    byte.is_ascii_digit()
}

fn is_letter(byte: u8) -> bool {
    byte.is_ascii_alphabetic()
}

fn order(byte: u8) -> i32 {
    match byte {
        0 => 0,
        b if is_digit(b) => 0,
        b if is_letter(b) => i32::from(b),
        b'~' => -1,
        b => i32::from(b) + 256,
    }
}

fn at(bytes: &[u8], index: usize) -> u8 {
    bytes.get(index).copied().unwrap_or(0)
}

fn verrevcmp(left: &str, right: &str) -> Ordering {
    let left = left.as_bytes();
    let right = right.as_bytes();
    let mut i = 0;
    let mut j = 0;

    while i < left.len() || j < right.len() {
        while (i < left.len() && !is_digit(left[i])) || (j < right.len() && !is_digit(right[j])) {
            match order(at(left, i)).cmp(&order(at(right, j))) {
                Ordering::Equal => {}
                other => return other,
            }
            i += 1;
            j += 1;
        }

        while i < left.len() && left[i] == b'0' {
            i += 1;
        }
        while j < right.len() && right[j] == b'0' {
            j += 1;
        }

        let mut first_difference = 0i32;
        while i < left.len() && j < right.len() && is_digit(left[i]) && is_digit(right[j]) {
            if first_difference == 0 {
                first_difference = i32::from(left[i]) - i32::from(right[j]);
            }
            i += 1;
            j += 1;
        }

        if i < left.len() && is_digit(left[i]) {
            return Ordering::Greater;
        }
        if j < right.len() && is_digit(right[j]) {
            return Ordering::Less;
        }
        if first_difference != 0 {
            return first_difference.cmp(&0);
        }
    }

    Ordering::Equal
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicU32, Ordering as AtomicOrdering};
    use std::time::{SystemTime, UNIX_EPOCH};

    struct TempRoot {
        path: PathBuf,
    }

    impl TempRoot {
        fn new() -> Self {
            static NEXT: AtomicU32 = AtomicU32::new(0);
            let nonce = NEXT.fetch_add(1, AtomicOrdering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .expect("время не должно идти назад")
                .as_nanos();
            let path = std::env::temp_dir().join(format!(
                "awgm-mod-firc-{}-{nanos}-{nonce}",
                std::process::id()
            ));
            fs::create_dir_all(&path).expect("временный корень создаётся");
            Self { path }
        }

        fn path(&self) -> &Path {
            &self.path
        }

        fn write(&self, relative: &str, body: &str) {
            let path = self.path.join(relative);
            if let Some(parent) = path.parent() {
                fs::create_dir_all(parent).expect("родительский каталог создаётся");
            }
            fs::write(path, body).expect("файл записывается");
        }

        fn mkdir(&self, relative: &str) {
            fs::create_dir_all(self.path.join(relative)).expect("каталог создаётся");
        }
    }

    impl Drop for TempRoot {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.path);
        }
    }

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
        let root = TempRoot::new();
        root.write("opt/lib/opkg/info/curl.list", "/opt/bin/curl\n");

        assert_eq!(
            detect(root.path(), MINIMUM_VERSION).expect("состояние читается"),
            PackageInfo::Absent
        );
    }

    // B4: TestDetect_Ready.
    #[test]
    fn b4_ready_with_supported_control_version() {
        let root = TempRoot::new();
        root.write(
            "opt/lib/opkg/info/firc.control",
            "Package: firc\nVersion: 0.9.0-1\nArchitecture: mipsel-3.4\n",
        );
        root.write("opt/sbin/fircd", "bin");

        assert_eq!(
            detect(root.path(), "0.9.0").expect("состояние читается"),
            PackageInfo::Ready {
                version: "0.9.0-1".to_owned()
            }
        );
    }

    // B4: TestDetect_UnsupportedOlder и TestMinVersion_Pinned.
    #[test]
    fn b4_unsupported_older_names_both_versions() {
        let root = TempRoot::new();
        root.write(
            "opt/lib/opkg/info/firc.control",
            "Package: firc\nVersion: 0.8.5-1\n",
        );
        root.write("opt/sbin/fircd", "bin");

        let info = detect(root.path(), "0.9.0").expect("состояние читается");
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

    // B4/B35: минимальная версия 0.10.0 и граница вокруг неё.
    #[test]
    fn b4_minimum_version_is_pinned_to_launch_floor() {
        assert_eq!(MINIMUM_VERSION, "0.10.0");
        for (version, expected) in [
            ("0.9.2-1", false),
            ("0.9.3-1", false),
            ("0.10.0~git20261224120000.abcdef1-1", false),
            ("0.10.0", true),
            ("0.10.0-1", true),
            ("0.10.1-1", true),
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
        let root = TempRoot::new();
        assert_eq!(binary_path(root.path()), root.path().join("opt/bin/fircd"));
    }

    // B3/B4: TestDetect_UnsupportedBinaryWithoutPackage для /opt/sbin/fircd.
    #[test]
    fn b3_b4_unsupported_binary_without_package() {
        let root = TempRoot::new();
        root.write("opt/bin/fircd", "bin");

        match detect(root.path(), MINIMUM_VERSION).expect("состояние читается") {
            PackageInfo::Unsupported(UnsupportedReason::BinaryWithoutPackage { path }) => {
                assert!(path.ends_with("opt/bin/fircd"), "{}", path.display());
            }
            other => panic!("неожиданное состояние: {other:?}"),
        }
    }

    // B3/B4: второй путь бинаря проверяется так же, как первый.
    #[test]
    fn b3_b4_unsupported_sbin_binary_without_package() {
        let root = TempRoot::new();
        root.write("opt/sbin/fircd", "bin");

        match detect(root.path(), MINIMUM_VERSION).expect("состояние читается") {
            PackageInfo::Unsupported(UnsupportedReason::BinaryWithoutPackage { path }) => {
                assert!(path.ends_with("opt/sbin/fircd"), "{}", path.display());
            }
            other => panic!("неожиданное состояние: {other:?}"),
        }
    }

    // B4: TestDetect_UnreadableInfoDirIsError — файл на месте каталога.
    #[test]
    fn b4_unreadable_info_dir_is_io_error_even_under_root() {
        let root = TempRoot::new();
        root.write("opt/lib/opkg/info", "not a directory");

        let error = detect(root.path(), MINIMUM_VERSION).expect_err("нужна ошибка I/O");
        assert_eq!(error.path(), root.path().join(OPKG_INFO_DIR));
    }

    // B4: ошибка чтения control-файла не превращается в absent.
    #[test]
    fn b4_unreadable_control_is_io_error() {
        let root = TempRoot::new();
        root.mkdir("opt/lib/opkg/info/firc.control");

        let error = detect(root.path(), MINIMUM_VERSION).expect_err("нужна ошибка I/O");
        assert_eq!(error.path(), root.path().join(PACKAGE_CONTROL));
    }

    // B4: ошибка Lstat бинаря, отличная от «нет файла», — ошибка I/O.
    #[test]
    fn b4_binary_metadata_error_is_io_error() {
        let root = TempRoot::new();
        root.mkdir("opt/lib/opkg/info");
        root.write("opt/sbin", "not a directory");

        let error = detect(root.path(), MINIMUM_VERSION).expect_err("нужна ошибка I/O");
        assert_eq!(error.path(), root.path().join(SBIN_FIRCD));
    }

    // B4: пустая или отсутствующая Version — unsupported, а не ошибка I/O.
    #[test]
    fn b4_empty_or_missing_version_is_unsupported() {
        for control in [
            "Package: firc\n",
            "Package: firc\nVersion:\n",
            "Version:   \r\n",
        ] {
            let root = TempRoot::new();
            root.write("opt/lib/opkg/info/firc.control", control);

            let info = detect(root.path(), MINIMUM_VERSION).expect("состояние читается");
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
        let root = TempRoot::new();
        root.write(
            "opt/lib/opkg/info/firc.control",
            "Package: firc\nVersion: 0.10.0-1\n",
        );

        assert_eq!(
            detect(root.path(), MINIMUM_VERSION).expect("состояние читается"),
            PackageInfo::Ready {
                version: "0.10.0-1".to_owned()
            }
        );
    }

    // B3: Lstat не следует по сломанной ссылке — это присутствие бинаря.
    #[cfg(unix)]
    #[test]
    fn b3_broken_symlink_binary_counts_as_present() {
        use std::os::unix::fs::symlink;

        let root = TempRoot::new();
        root.mkdir("opt/sbin");
        symlink(
            root.path().join("missing-target"),
            root.path().join("opt/sbin/fircd"),
        )
        .expect("ссылка создаётся");

        assert!(matches!(
            detect(root.path(), MINIMUM_VERSION).expect("состояние читается"),
            PackageInfo::Unsupported(UnsupportedReason::BinaryWithoutPackage { .. })
        ));
    }

    // B4: файл Version может быть после других полей и с CRLF.
    #[test]
    fn b4_control_version_is_read_from_first_version_line() {
        let root = TempRoot::new();
        root.write(
            "opt/lib/opkg/info/firc.control",
            "Package: firc\r\nVersion: 0.10.0-3\r\nVersion: 0.1.0\r\n",
        );

        assert_eq!(
            detect(root.path(), MINIMUM_VERSION).expect("состояние читается"),
            PackageInfo::Ready {
                version: "0.10.0-3".to_owned()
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
}
