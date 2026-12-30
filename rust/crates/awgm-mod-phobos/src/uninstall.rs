//! Хук удаления (BEHAVIOR.md B63): каталог движка целиком, с `.part`. Процессы к этому времени сняты
//! вместе с группой модуля.

use std::io::ErrorKind;
use std::path::Path;

use awgm_proto::{exit, log};

pub async fn run(dir: &Path) -> u8 {
    match std::fs::remove_dir_all(dir) {
        Err(e) if e.kind() != ErrorKind::NotFound => {
            log::error(format_args!("{}: {e}", dir.display()));
            1
        }
        _ => exit::OK,
    }
}
