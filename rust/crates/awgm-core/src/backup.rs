//! Резервная копия настроек (docs/rust/behavior/backup.md): архив, проверка и восстановление.

mod archive;

pub use archive::{ARCHIVE_MAX, Archive, parse};
