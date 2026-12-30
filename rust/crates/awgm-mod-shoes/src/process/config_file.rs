//! The configuration file of shoes and the files beside it.

use std::fs::{self, OpenOptions};
use std::io::{self, Write};
use std::os::unix::fs::{FileTypeExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::dnsproxy::ask::{FAKE, JUDGE};

/// The shoes configuration file in the module's run directory.
///
/// A new configuration is first staged beside the live file, checked there by
/// the shoes binary, and only then moved over it: the file a running shoes
/// reloads from is always one that passed the check.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigFile {
    path: PathBuf,
}

impl ConfigFile {
    /// `shoes.yaml` in `run_dir` (tmpfs, 0700, created by the core).
    pub fn in_dir(run_dir: &Path) -> Self {
        Self {
            path: run_dir.join("shoes.yaml"),
        }
    }

    /// The file shoes runs with.
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// The staged file that [`LaunchSpec::check`] validates.
    pub fn candidate(&self) -> PathBuf {
        self.path.with_extension("yaml.next")
    }

    /// Writes `yaml` as the candidate, mode 0600. The live file is untouched.
    ///
    /// No fsync: the file is derived, lives on tmpfs and is written again on
    /// every start.
    pub fn stage(&self, yaml: &str) -> io::Result<()> {
        let candidate = self.candidate();
        // A leftover may have another mode; the mode applies on creation only.
        match fs::remove_file(&candidate) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&candidate)?
            .write_all(yaml.as_bytes())
    }

    /// The selector choices shoes keeps across restarts, beside the file.
    pub fn selections(&self) -> PathBuf {
        self.path.with_file_name("selections.json")
    }

    /// The Fake DNS addresses shoes keeps across restarts, beside the file.
    pub fn fake_dns_state(&self) -> PathBuf {
        self.path.with_file_name("fake-ip.json")
    }

    /// Removes the sockets an earlier run of shoes left (B93). shoes retires
    /// one only with an answer of `unix_diag`, which KeeneticOS does not
    /// have, and after a kill would refuse to start. Call it only when no
    /// shoes runs. What is no socket stays, and shoes says what is in its way.
    pub(crate) fn drop_sockets(&self) {
        for name in [JUDGE, FAKE] {
            let path = self.path.with_file_name(name);
            if fs::symlink_metadata(&path).is_ok_and(|found| found.file_type().is_socket()) {
                // A failure shows as the refusal of shoes.
                let _ = fs::remove_file(path);
            }
        }
    }

    /// Deletes the Fake DNS state unless the live file shows that it was made
    /// for the pools of `yaml`: shoes refuses to start with another state.
    pub(crate) fn drop_stale_fake_dns(&self, yaml: &str) -> io::Result<()> {
        // What shoes ties the state to: the device, the ranges and the size.
        fn pools(yaml: &str) -> Vec<&str> {
            const KEYS: [&str; 4] = [
                "- device_name:",
                "ipv4_range:",
                "ipv6_range:",
                "max_entries:",
            ];
            yaml.lines()
                .filter(|line| KEYS.iter().any(|key| line.trim_start().starts_with(key)))
                .collect()
        }
        match fs::read_to_string(&self.path) {
            Ok(live) if pools(&live) == pools(yaml) => return Ok(()),
            Ok(_) => {}
            Err(error) if error.kind() == io::ErrorKind::NotFound => {}
            Err(error) => return Err(error),
        }
        match fs::remove_file(self.fake_dns_state()) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        }
    }

    /// Makes the candidate the live file in one rename.
    pub fn commit(&self) -> io::Result<()> {
        fs::rename(self.candidate(), &self.path)
    }
}
