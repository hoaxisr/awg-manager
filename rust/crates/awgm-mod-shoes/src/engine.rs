use std::error::Error;
use std::fmt;
use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Mutex, PoisonError};

use crate::lines::for_each_line;

/// Marks a shoes build made for AWG Manager: `X.Y.Z-awgm.N`, N from 1.
const AWGM_MARKER: &str = "-awgm.";

/// Oldest shoes build the module runs.
pub const MINIMUM_VERSION: Version = Version {
    major: 0,
    minor: 3,
    patch: 8,
    awgm: 4,
};

/// A shoes version; build metadata after `+` does not order.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub struct Version {
    pub major: u64,
    pub minor: u64,
    pub patch: u64,
    /// The N of `-awgm.N`; 0 for a build without the marker.
    pub awgm: u64,
}

impl fmt::Display for Version {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}.{}.{}", self.major, self.minor, self.patch)?;
        if self.awgm != 0 {
            write!(f, "{AWGM_MARKER}{}", self.awgm)?;
        }
        Ok(())
    }
}

/// A 2.x feature that not every shoes build has.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Feature {
    /// `/desync`.
    DesyncReset,
    /// `POST /proxies/<tag>/bandwidth`.
    BandwidthTest,
}

/// Every [`Feature`] with the first version that has it; `None` while no build
/// does.
const FEATURES: [(Feature, Option<Version>); 2] =
    [(Feature::DesyncReset, None), (Feature::BandwidthTest, None)];

/// What a shoes of `version` lacks.
pub fn missing_features(version: Version) -> Vec<Feature> {
    FEATURES
        .iter()
        .filter(|(_, since)| since.is_none_or(|since| version < since))
        .map(|(feature, _)| *feature)
        .collect()
}

/// State of the shoes executor shipped with the module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum EngineInfo {
    /// There is no file at the executor path.
    Absent,
    /// The binary runs and reports a version not below the minimum.
    /// `build` is the full first line of `shoes -V`, for display.
    Ready { version: Version, build: String },
    /// The file exists but cannot be used.
    Unsupported(UnsupportedReason),
}

/// Why [`EngineInfo::Unsupported`].
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UnsupportedReason {
    /// The file could not be executed (wrong architecture, no exec bit).
    NotRunnable { kind: io::ErrorKind },
    /// `-V` printed something other than a shoes version.
    UnrecognizedVersion,
    /// A shoes without the `-awgm.N` marker, whatever its number.
    NotAwgmBuild { version: Version },
    /// The reported version is below the minimum.
    VersionBelowMinimum { version: Version, minimum: Version },
}

impl fmt::Display for UnsupportedReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::NotRunnable { kind } => write!(f, "shoes cannot be executed: {kind}"),
            Self::UnrecognizedVersion => write!(f, "shoes -V did not report a version"),
            Self::NotAwgmBuild { version } => {
                write!(f, "shoes {version} is not a build made for AWG Manager")
            }
            Self::VersionBelowMinimum { version, minimum } => {
                write!(f, "shoes {version} is older than the required {minimum}")
            }
        }
    }
}

/// The executor path could not be examined.
#[derive(Debug)]
pub struct DetectError {
    path: PathBuf,
    source: io::Error,
}

impl fmt::Display for DetectError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "cannot determine the state of shoes ({}): {}",
            self.path.display(),
            self.source
        )
    }
}

impl Error for DetectError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}

/// Determines the state of the shoes executor at `executable`.
///
/// shoes has no opkg package, so the version comes from the binary itself:
/// `shoes -V` prints one line and exits without reading any configuration.
/// A missing file is [`EngineInfo::Absent`]; an unreadable path is an error,
/// not "absent". The minimum is passed explicitly, there is no global state.
pub fn detect(executable: &Path, minimum: Version) -> Result<EngineInfo, DetectError> {
    let failed = |source| DetectError {
        path: executable.to_path_buf(),
        source,
    };
    match fs::symlink_metadata(executable) {
        Ok(_) => {}
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(EngineInfo::Absent),
        Err(source) => return Err(failed(source)),
    }

    let mut child = match Command::new(executable)
        .arg("-V")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            return Ok(EngineInfo::Unsupported(UnsupportedReason::NotRunnable {
                kind: error.kind(),
            }));
        }
    };
    let stdout = child.stdout.take().expect("stdout is piped");
    let mut first_line = None;
    let read = for_each_line(stdout, |line| {
        if first_line.is_none() {
            first_line = Some(line.to_owned());
        }
    });
    // The exit status is not a signal here: only the reported line is.
    child.wait().map_err(failed)?;
    read.map_err(failed)?;

    let Some((version, build)) = first_line.as_deref().and_then(parse_version_line) else {
        return Ok(EngineInfo::Unsupported(
            UnsupportedReason::UnrecognizedVersion,
        ));
    };
    if version.awgm == 0 {
        return Ok(EngineInfo::Unsupported(UnsupportedReason::NotAwgmBuild {
            version,
        }));
    }
    if version < minimum {
        return Ok(EngineInfo::Unsupported(
            UnsupportedReason::VersionBelowMinimum { version, minimum },
        ));
    }
    Ok(EngineInfo::Ready { version, build })
}

/// The executor of one path, asked for its version once while its file is the
/// same one: an update of the binary is asked again.
pub struct Engine {
    executable: PathBuf,
    seen: Mutex<Option<(Stamp, EngineInfo)>>,
}

/// What changes when a file is replaced or written over.
type Stamp = (u64, u64, u64, i64, i64, i64, i64);

fn stamp(path: &Path) -> Option<Stamp> {
    let m = fs::metadata(path).ok()?;
    Some((
        m.dev(),
        m.ino(),
        m.size(),
        m.mtime(),
        m.mtime_nsec(),
        m.ctime(),
        m.ctime_nsec(),
    ))
}

impl Engine {
    pub fn new(executable: PathBuf) -> Engine {
        Engine {
            executable,
            seen: Mutex::default(),
        }
    }

    pub fn executable(&self) -> &Path {
        &self.executable
    }

    /// [`detect`] with [`MINIMUM_VERSION`], or what it last said of this file.
    /// Blocks while another caller asks.
    pub fn detect(&self) -> Result<EngineInfo, DetectError> {
        let mut seen = self.seen.lock().unwrap_or_else(PoisonError::into_inner);
        let now = stamp(&self.executable);
        if let Some((then, info)) = seen.as_ref()
            && now == Some(*then)
        {
            return Ok(info.clone());
        }
        let info = detect(&self.executable, MINIMUM_VERSION)?;
        // A file that could not be run may run at the next try.
        let lasting = !matches!(
            info,
            EngineInfo::Unsupported(UnsupportedReason::NotRunnable { .. })
        );
        *seen = now.filter(|_| lasting).map(|s| (s, info.clone()));
        Ok(info)
    }
}

/// Parses `shoes 0.3.8-awgm.1+g6d999799abcd` into the version and the build
/// string after the program name.
pub(crate) fn parse_version_line(line: &str) -> Option<(Version, String)> {
    let build = line.strip_prefix("shoes ")?.trim();
    let numeric = build.split_once('+').map_or(build, |(numeric, _)| numeric);
    let (numeric, awgm) = match numeric.split_once(AWGM_MARKER) {
        Some((numeric, awgm)) => (numeric, awgm.parse::<u64>().ok()?),
        None => (numeric, 0),
    };
    let mut parts = numeric.split('.');
    let mut next = || parts.next()?.parse::<u64>().ok();
    let version = Version {
        major: next()?,
        minor: next()?,
        patch: next()?,
        awgm,
    };
    if parts.next().is_some() {
        return None;
    }
    Some((version, build.to_owned()))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::testdir::TestDir;

    fn ready(version: Version, build: &str) -> EngineInfo {
        EngineInfo::Ready {
            version,
            build: build.to_owned(),
        }
    }

    // B2: no file at the executor path is "absent", not an error.
    #[test]
    fn b2_missing_executor_is_absent() {
        let dir = TestDir::new("engine");
        assert_eq!(
            detect(&dir.path().join("shoes"), MINIMUM_VERSION).expect("state is readable"),
            EngineInfo::Absent
        );
    }

    // B2: the version is the first line of `shoes -V`; the build suffix is kept
    // for display and does not take part in the comparison.
    #[test]
    fn b2_version_comes_from_the_binary() {
        let dir = TestDir::new("engine");
        let script = dir.script(
            "shoes",
            "[ \"$1\" = -V ] || exit 9\necho 'shoes 0.3.8-awgm.4+g6d999799abcd'\necho 'target: x'",
        );
        assert_eq!(
            detect(&script, MINIMUM_VERSION).expect("state is readable"),
            ready(MINIMUM_VERSION, "0.3.8-awgm.4+g6d999799abcd")
        );
    }

    // B2: a version below the minimum is unsupported, with both versions named.
    #[test]
    fn b2_old_version_is_unsupported() {
        let dir = TestDir::new("engine");
        let script = dir.script("shoes", "echo 'shoes 0.3.8-awgm.3'");
        assert_eq!(
            detect(&script, MINIMUM_VERSION).expect("state is readable"),
            EngineInfo::Unsupported(UnsupportedReason::VersionBelowMinimum {
                version: Version {
                    major: 0,
                    minor: 3,
                    patch: 8,
                    awgm: 3
                },
                minimum: MINIMUM_VERSION,
            })
        );
    }

    // B2: versions compare by number, not as text.
    #[test]
    fn b2_versions_compare_numerically() {
        let dir = TestDir::new("engine");
        let script = dir.script("shoes", "echo 'shoes 0.10.0-awgm.1'");
        assert!(matches!(
            detect(&script, MINIMUM_VERSION).expect("state is readable"),
            EngineInfo::Ready { .. }
        ));
    }

    // B2: output that is not a shoes version line is unsupported.
    #[test]
    fn b2_unrecognized_output_is_unsupported() {
        let dir = TestDir::new("engine");
        for body in [
            "echo 'sing-box version 1.14.0'",
            "echo 'shoes 0.3'",
            "echo 'shoes 0.3.8.1'",
            "echo 'shoes x.y.z'",
            "echo 'shoes 0.3.8-awgm.x'",
            "echo 'shoes 0.3.8-rc1'",
            "exit 3",
        ] {
            let script = dir.script("shoes", body);
            assert_eq!(
                detect(&script, MINIMUM_VERSION).expect("state is readable"),
                EngineInfo::Unsupported(UnsupportedReason::UnrecognizedVersion),
                "{body}"
            );
        }
    }

    // B2: a build without the marker is unsupported however high its number.
    #[test]
    fn b2_build_without_the_marker_is_unsupported() {
        let dir = TestDir::new("engine");
        for line in ["9.0.0", "0.3.8+g6d999799abcd", "0.4.0-awgm.0"] {
            let script = dir.script("shoes", &format!("echo 'shoes {line}'"));
            assert!(
                matches!(
                    detect(&script, MINIMUM_VERSION).expect("state is readable"),
                    EngineInfo::Unsupported(UnsupportedReason::NotAwgmBuild { .. })
                ),
                "{line}"
            );
        }
    }

    // B33: what a version lacks.
    #[test]
    fn b33_missing_features() {
        assert_eq!(
            missing_features(MINIMUM_VERSION),
            [Feature::DesyncReset, Feature::BandwidthTest]
        );
    }

    // B2: a file that cannot be executed is unsupported, not absent.
    #[test]
    fn b2_non_executable_file_is_unsupported() {
        let dir = TestDir::new("engine");
        let path = dir.file("shoes", b"not a program");
        assert_eq!(
            detect(&path, MINIMUM_VERSION).expect("state is readable"),
            EngineInfo::Unsupported(UnsupportedReason::NotRunnable {
                kind: io::ErrorKind::PermissionDenied
            })
        );
    }

    // B2: a path that cannot be examined is an error, not "absent".
    #[test]
    fn b2_unreadable_path_is_an_error() {
        let dir = TestDir::new("engine");
        let file = dir.file("plain", b"");
        let error = detect(&file.join("shoes"), MINIMUM_VERSION).expect_err("ENOTDIR");
        assert!(error.to_string().contains("plain"), "{error}");
    }
}
