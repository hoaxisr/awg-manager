//! Пакеты opkg: старшинство версий, списки пакетов, строки источников. Нужно ядру (своё обновление) и
//! модулю `firc` (пакет `firc`).

use std::time::Duration;

mod blocks;
mod source;
mod version;

pub use blocks::{Blocks, Fields};
pub use source::Source;
pub use version::compare_versions;

/// Срок одной команды `opkg`: `install` ещё качает зависимости.
///
/// По сроку — SIGINT, а SIGKILL через [`GRACE`]: базу состояния `opkg install` пишет один раз, в конце, а по SIGINT
/// дописывает её и выходит (opkg-lede, `libopkg/opkg_cmd.c`: `sigint_handler`, `opkg_install_cmd`). Снятый сразу
/// SIGKILL оставил бы файлы поставленных зависимостей без записи в базе, и следующая установка упёрлась бы в «чужие»
/// файлы.
pub const BOUND: Duration = Duration::from_secs(10 * 60);
pub const GRACE: Duration = Duration::from_secs(60);
