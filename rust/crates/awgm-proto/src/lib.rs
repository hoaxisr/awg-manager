//! Контракт модуля awg-manager 3.0 (`rust/MODULES.md`): имена, коды, окружение, манифест,
//! типы провода между ядром и модулями.

pub mod core;
pub mod env;
pub mod error;
pub mod events;
pub mod exit;
pub mod log;
pub mod manifest;
pub mod name;
pub mod ndms;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod tunnel;

use name::ModuleName;

/// Версия выпуска из файла VERSION (через build.rs или AWGM_VERSION сборщика). Ядро и модули
/// выходят одним выпуском: версия одна.
pub const VERSION: &str = env!("AWGM_VERSION");

/// Имя модуля в каждом запросе на `core.sock`.
pub const HEADER_MODULE: &str = "Awgm-Module";
/// Версия ядра в проксированном запросе к модулю.
pub const HEADER_CORE_VERSION: &str = "Awgm-Core-Version";

/// Каталог сокетов и рабочих каталогов модулей на роутере (tmpfs).
pub const RUN_DIR: &str = "/var/run/awgm-core";
pub const CORE_SOCK_FILE: &str = "core.sock";
/// Каталог spool хуков ndm: создаёт читатель ядра, пишет скрипт хука.
pub const SPOOL_DIR: &str = "/var/run/awgm-core/hooks";
/// Предел `sun_path` (с завершающим нулём): путь в 108 байт и длиннее не привязать.
pub const SUN_PATH_MAX: usize = 108;

/// Имя файла сокета модуля в `RUN_DIR`.
pub fn module_sock_file(name: &ModuleName) -> String {
    format!("mod-{name}.sock")
}

/// Имя рабочего каталога модуля (`AWGM_RUN_DIR`) в `RUN_DIR`.
pub fn module_run_dir(name: &ModuleName) -> String {
    format!("mod-{name}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn module_run_paths() {
        let n: ModuleName = "hello".parse().unwrap();
        assert_eq!((module_sock_file(&n), module_run_dir(&n)), ("mod-hello.sock".into(), "mod-hello".into()));
        assert!(!VERSION.is_empty());
    }
}
