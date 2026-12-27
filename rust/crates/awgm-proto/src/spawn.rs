//! Отказ запуска процесса модуля.

use std::error::Error;
use std::fmt;
use std::io;
use std::path::PathBuf;

/// Программа не запустилась: что запускали и почему.
#[derive(Debug)]
pub struct SpawnError {
    pub executable: PathBuf,
    pub source: io::Error,
}

impl fmt::Display for SpawnError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.executable.display(), self.source)
    }
}

impl Error for SpawnError {
    fn source(&self) -> Option<&(dyn Error + 'static)> {
        Some(&self.source)
    }
}
