//! Общий харнесс тестов: временный каталог, который удаляется вместе с содержимым при выходе
//! из теста — и при панике (Drop на раскрутке). /tmp здесь — RAM: брошенные каталоги копятся.

use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};

pub(crate) struct TmpDir(PathBuf);

impl TmpDir {
    /// Уникальное имя: pid + счётчик процесса, `name` — для узнаваемости при разборе.
    pub(crate) fn new(name: &str) -> Self {
        static SEQ: AtomicUsize = AtomicUsize::new(0);
        let d = std::env::temp_dir().join(format!(
            "awgm-core-{}-{}-{name}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::Relaxed)
        ));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        TmpDir(d)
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
