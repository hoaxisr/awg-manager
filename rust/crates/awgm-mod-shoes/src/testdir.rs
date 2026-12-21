//! Temporary directory and stand-in shoes for the tests.

use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

pub(crate) struct TestDir {
    path: PathBuf,
}

impl TestDir {
    pub(crate) fn new(label: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let nonce = NEXT.fetch_add(1, Ordering::Relaxed);
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the clock is past the epoch")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "awgm-mod-shoes-{label}-{}-{nanos}-{nonce}",
            std::process::id()
        ));
        fs::create_dir_all(&path).expect("the temporary directory is created");
        Self { path }
    }

    pub(crate) fn path(&self) -> &Path {
        &self.path
    }

    pub(crate) fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.path.join(name);
        fs::write(&path, bytes).expect("the file is written");
        path
    }

    /// An executable `/bin/sh` script standing in for the shoes binary.
    ///
    /// A shell writes the file: were this process to hold it open for writing,
    /// a child forked by another test thread at that moment would inherit the
    /// descriptor, and running the script would fail with ETXTBSY.
    pub(crate) fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.path.join(name);
        let mut writer = Command::new("/bin/sh")
            .arg("-c")
            .arg("cat > \"$0\" && chmod 755 \"$0\"")
            .arg(&path)
            .stdin(Stdio::piped())
            .spawn()
            .expect("the shell starts");
        writer
            .stdin
            .take()
            .expect("stdin is piped")
            .write_all(format!("#!/bin/sh\n{body}\n").as_bytes())
            .expect("the script is written");
        assert!(writer.wait().expect("the shell exits").success());
        path
    }
}

impl Drop for TestDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.path);
    }
}
