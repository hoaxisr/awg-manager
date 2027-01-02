//! Временный каталог теста и то, что в него кладут: файлы, исполняемые скрипты, FIFO.

use std::fs::{File, OpenOptions};
use std::io::{BufRead, BufReader, Write};
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};

use tokio::sync::oneshot;

/// Каталог в `std::env::temp_dir()`, а не в `target/`: под ним как под `--sys-root` лежат
/// сокеты (`var/run/awgm-core/core.sock`, `mod-<имя>.sock`, шина ndm), а путь сокета короче
/// 108 байт `sun_path` (SUN_LEN). Имя `awgm-<pid>-<n>-<name>` в `/tmp` даёт 65 байт до
/// `core.sock` и 81 до `mod-<16 букв>.sock`; в `rust/target/tmp` того же — 137, за пределом.
pub struct TmpDir(PathBuf);

impl TmpDir {
    /// Уникальное имя: pid + счётчик процесса, `name` — для узнаваемости при разборе.
    pub fn new(name: &str) -> Self {
        Self::under(&std::env::temp_dir(), name)
    }

    /// Каталог на tmpfs, как `/tmp` роутера, — где бы ни был `temp_dir()`. Нужен, когда важна сама файловая
    /// система: у btrfs, например, устройство в `/proc/locks` не то, что в `stat`.
    pub fn on_tmpfs(name: &str) -> Self {
        Self::under(Path::new("/dev/shm"), name)
    }

    fn under(base: &Path, name: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let d = base.join(format!(
            "awgm-{}-{}-{name}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        TmpDir(d)
    }

    /// Файл `name` с каталогами до него.
    pub fn file(&self, name: &str, bytes: impl AsRef<[u8]>) -> PathBuf {
        let path = self.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(&path, bytes).unwrap();
        path
    }

    /// Скрипт `/bin/sh` с телом `body`.
    pub fn script(&self, name: &str, body: &str) -> PathBuf {
        let path = self.join(name);
        executable(&path, &format!("#!/bin/sh\n{body}\n"));
        path
    }

    /// Копия ядра `core` и `awgm-fetch` с телом `fetch` рядом с ней: помощника ядро ищет возле себя. Копирует `cp`,
    /// не этот процесс: см. [`executable`].
    pub fn core_with_fetch(&self, core: impl AsRef<Path>, fetch: &str) -> PathBuf {
        let to = self.join("awgm-core");
        assert!(Command::new("cp").arg(core.as_ref()).arg(&to).status().unwrap().success());
        self.script("awgm-fetch", fetch);
        to
    }

    pub fn fifo(&self, name: &str) -> PathBuf {
        let path = self.join(name);
        fifo(&path);
        path
    }

    /// FIFO `name` и открытый файл: см. [`pipe`].
    pub fn pipe(&self, name: &str) -> (PathBuf, File) {
        let path = self.join(name);
        let file = pipe(&path);
        (path, file)
    }
}

impl Deref for TmpDir {
    type Target = Path;
    fn deref(&self) -> &Path {
        &self.0
    }
}

impl Drop for TmpDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Исполняемый файл `path` с каталогами до него. Пишет оболочка, не этот процесс: копия нашего
/// дескриптора записи в чужом `fork` параллельного теста дала бы ETXTBSY при запуске.
pub fn executable(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let write = ["-c", r#"cat > "$0" && chmod 755 "$0""#];
    let mut sh = Command::new("/bin/sh").args(write).arg(path).stdin(Stdio::piped()).spawn().unwrap();
    sh.stdin.take().unwrap().write_all(text.as_bytes()).unwrap();
    assert!(sh.wait().unwrap().success(), "{}", path.display());
}

pub fn fifo(path: &Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success(), "{}", path.display());
}

/// Новый FIFO, открытый на чтение и запись: `open` не ждёт другого конца, а конца файла читатель не увидит.
pub fn pipe(path: &Path) -> File {
    fifo(path);
    OpenOptions::new().read(true).write(true).open(path).unwrap()
}

/// Строка, которую скрипт пишет в `pipe`. Читает свой поток, а не `spawn_blocking`: его рантайм ждал бы и после
/// срока.
pub async fn pipe_line(pipe: File) -> String {
    let (tx, line) = oneshot::channel();
    std::thread::spawn(move || {
        let mut line = String::new();
        let _ = tx.send(BufReader::new(pipe).read_line(&mut line).map(|_| line.trim().to_owned()));
    });
    crate::within("строка из FIFO", line).await.unwrap().unwrap()
}
