//! Держатель замков запуска для тестов `stop` и `status`: `sh`, взявший их до `exec`, как берёт
//! замок процесс модуля (`flock::hold`).

use std::io::{BufRead, BufReader};
use std::os::unix::process::{CommandExt, ExitStatusExt};
use std::path::Path;
use std::process::{Child, Command, Stdio};

use crate::sys::flock;

pub struct Stub(Child);

impl Stub {
    /// Держит `locks` в `run`; `trap` выполняется до того, как заглушка готова. Живёт, пока не убьют
    /// или не закроют её stdin.
    pub fn new(run: &Path, locks: &[&str], trap: &str) -> Stub {
        std::fs::create_dir_all(run).unwrap();
        let mut cmd = Command::new("/bin/sh");
        // Прерванный ловушкой `read` — статус выше 128.
        cmd.args(["-c", &format!("{trap}\necho up\nwhile read x || [ $? -gt 128 ]; do :; done")]).stdin(Stdio::piped()).stdout(Stdio::piped());
        for lock in locks {
            let hold = flock::hold(&run.join(lock)).unwrap();
            // SAFETY: `hold` пригоден между `fork` и `exec`.
            unsafe { cmd.pre_exec(hold) };
        }
        let mut child = cmd.spawn().unwrap();
        let mut up = String::new();
        BufReader::new(child.stdout.as_mut().unwrap()).read_line(&mut up).unwrap();
        assert_eq!(up, "up\n");
        Stub(child)
    }

    pub fn pid(&self) -> i32 {
        self.0.id() as i32
    }

    /// SIGKILL и конец.
    pub fn kill(&mut self) {
        self.0.kill().unwrap();
        self.0.wait().unwrap();
    }

    /// Конец заглушки; сигнал, убивший её. Живой закрывается stdin — тогда `None`.
    pub fn end(&mut self) -> Option<i32> {
        self.0.wait().unwrap().signal()
    }
}

impl Drop for Stub {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}
