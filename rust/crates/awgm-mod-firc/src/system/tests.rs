use super::*;
use crate::test_script::{read_byte, script};
use awgm_devkit::TmpDir;
use std::fs::{self, File, OpenOptions};
use std::io::{Read, Write};
use std::path::Path;

mod disabled;
mod release;
mod standalone;

/// Срок, который не должен выйти: проверяется событие, а не время.
const NEVER: Duration = Duration::from_secs(3600);

/// Потомок сессии `S99firc` на двух FIFO. `kill(pid, 0)` для проверки «жив» не годится:
/// убитый процесс, пока его не подобрал init, тоже отвечает 0.
struct Descendant {
    ask: File,
    reply: File,
    pid: libc::pid_t,
}

impl Descendant {
    /// Строка для скрипта, запускающая потомка в фоне.
    fn script(root: &TmpDir, name: &str) -> String {
        let (ask, reply) = (root.fifo(&format!("{name}.ask")), root.fifo(&format!("{name}.reply")));
        format!(
            "/bin/sh -c 'exec 3>\"{}\" 4<\"{}\"; echo $$ >&3; read -r _ <&4; echo y >&3; exec /bin/sleep 30' &",
            reply.display(),
            ask.display()
        )
    }

    /// Дождаться запуска потомка.
    fn attach(root: &TmpDir, name: &str) -> Self {
        let mut reply = File::open(root.join(format!("{name}.reply"))).expect("reply");
        let ask = OpenOptions::new()
            .write(true)
            .open(root.join(format!("{name}.ask")))
            .expect("ask");
        let mut line = Vec::new();
        let mut byte = [0u8; 1];
        while reply.read(&mut byte).expect("pid") == 1 && byte[0] != b'\n' {
            line.push(byte[0]);
        }
        let pid = String::from_utf8(line).expect("pid").parse().expect("число");
        Self { ask, reply, pid }
    }

    /// Убитый не ответит: его конец FIFO закроет ядро, и чтение вернёт 0.
    fn assert_alive(&mut self) {
        let _ = self.ask.write_all(b"\n");
        let mut byte = [0u8; 1];
        assert_eq!(self.reply.read(&mut byte).expect("ответ"), 1, "сессия обязана выжить");
    }
}

fn read_lines(path: &Path) -> Vec<String> {
    fs::read_to_string(path)
        .expect("файл аргументов")
        .lines()
        .map(str::to_owned)
        .collect()
}
