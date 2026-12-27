use super::*;
use crate::package::PackageInfo;
use crate::test_script::{read_byte, script};
use awgm_devkit::TmpDir;
use awgm_proto::spawn::SpawnError;
use std::path::{Path, PathBuf};

mod control;
mod launch;
mod ready;
mod ready_abort;

const READY_VERSION: &str = "0.10.0";

const READY_FD_ARG: &str = "ready_fd=
prev=
for arg in \"$@\"; do
  if [ \"$prev\" = \"--ready-fd\" ]; then ready_fd=$arg; fi
  prev=$arg
done
[ -n \"$ready_fd\" ]
";

fn ready_script(dir: &TmpDir, name: &str, body: &str) -> PathBuf {
    script(dir, name, &format!("{READY_FD_ARG}{body}"))
}

struct KillGuard {
    pid: libc::pid_t,
}

impl KillGuard {
    fn new(pid: u32) -> Self {
        Self {
            pid: pid as libc::pid_t,
        }
    }
}

impl Drop for KillGuard {
    fn drop(&mut self) {
        // SAFETY: pid принадлежит запущенному тестом процессу; SIGKILL
        // гарантирует, что фоновый reaper не останется ждать вечно.
        let _ = unsafe { libc::kill(self.pid, libc::SIGKILL) };
    }
}

fn spec(dir: &TmpDir, script: &Path) -> LaunchSpec {
    LaunchSpec::authorize(
        script,
        dir.join("firc.conf"),
        &PackageInfo::Ready {
            version: READY_VERSION.to_owned(),
        },
    )
    .expect("версия разрешена")
}

fn spawn_process(dir: &TmpDir, script: &Path) -> Result<FircdProcess, SpawnError> {
    FircdProcess::spawn(spec(dir, script))
}
