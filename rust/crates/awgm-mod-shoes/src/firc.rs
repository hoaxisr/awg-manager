//! What the module has to do with FIRC: `fircd --release` (B55) and whether it
//! runs (B49).

use std::fs;
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process::{Command, ExitStatus, Stdio};
use std::thread;

use awgm_proto::child::for_each_line;
use awgm_proto::log;

/// The name of FIRC for the user, as in `exclusive.locks` of the manifest.
pub const TITLE: &str = "FIRC";

/// Where FIRC is installed.
#[derive(Debug, Clone)]
pub struct Firc {
    pub program: PathBuf,
    pub config: PathBuf,
    /// `flock`ed by a `fircd` that runs, as in `exclusive.locks`.
    pub lock: PathBuf,
}

impl Default for Firc {
    fn default() -> Firc {
        Firc {
            program: "/opt/bin/fircd".into(),
            config: "/opt/etc/firc/firc.conf".into(),
            lock: "/tmp/firc/fircd.lock".into(),
        }
    }
}

impl Firc {
    /// Whether somebody holds the lock now. Read from the kernel's list, not
    /// tried: a `fircd` that starts while the lock is tried would give up.
    ///
    /// Holds for a lock on tmpfs, as `/tmp` of the router is: on btrfs `stat`
    /// gives another device than the list has, and the answer is always no.
    pub fn locked(&self) -> io::Result<bool> {
        let file = match fs::metadata(&self.lock) {
            Ok(file) => file,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(false),
            Err(e) => return Err(e),
        };
        let (dev, inode) = (file.dev(), file.ino());
        let id = format!("{:02x}:{:02x}:{inode}", libc::major(dev), libc::minor(dev));
        let locks = fs::read_to_string("/proc/locks")?;
        Ok(locks
            .lines()
            .any(|lock| lock.split_whitespace().any(|field| field == id)))
    }

    /// Starts `fircd --config <config> --release`; `ended` gets its exit from
    /// another thread. `Ok(false)`: there is no `fircd`, nothing was started.
    ///
    /// Nothing waits for it here and nothing stops it. A module that ends
    /// meanwhile leaves it to the core, which kills the process group
    /// (`MODULES.md` §4); the command can be run again.
    pub fn release(
        &self,
        ended: impl FnOnce(io::Result<ExitStatus>) + Send + 'static,
    ) -> io::Result<bool> {
        if !self.program.try_exists()? {
            return Ok(false);
        }
        let (output, stdout) = io::pipe()?;
        let stderr = stdout.try_clone()?;
        let mut child = Command::new(&self.program)
            .arg("--config")
            .arg(&self.config)
            .arg("--release")
            .stdin(Stdio::null())
            .stdout(stdout)
            .stderr(stderr)
            .spawn()?;
        // Its own thread: something fircd started may hold the pipe longer
        // than fircd lives.
        thread::Builder::new()
            .name("fircd-log".to_owned())
            .spawn(move || {
                let _ = for_each_line(output, |line| log::info(format!("fircd: {line}")));
            })?;
        thread::Builder::new()
            .name("fircd-wait".to_owned())
            .spawn(move || ended(child.wait()))?;
        Ok(true)
    }
}
