//! Пакеты opkg: старшинство версий, списки пакетов, строки источников. Нужно ядру (своё обновление) и
//! модулю `firc` (пакет `firc`).

mod blocks;
mod source;
mod version;

pub use blocks::{Blocks, Fields};
pub use source::Source;
pub use version::compare_versions;
