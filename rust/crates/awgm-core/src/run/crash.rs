//! Последняя авария ядра (B17): `crash.json` в `RUN_DIR`, до перезагрузки роутера. Пишет надзор, читает
//! ядро на старте.

use std::path::Path;

use serde::{Deserialize, Serialize};

use crate::sys::tmpfs;

const FILE: &str = "crash.json";

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Crash {
    /// Секунды Unix.
    pub at: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub signal: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub code: Option<u8>,
    /// Ядро после неё запущено снова.
    pub restarted: bool,
}

pub fn write(run: &Path, c: &Crash) -> std::io::Result<()> {
    tmpfs::write(&run.join(FILE), &serde_json::to_vec(c)?)
}

/// Не прочиталась — ядру не помеха.
pub fn read(run: &Path) -> Option<Crash> {
    tmpfs::read_json(&run.join(FILE))
}
