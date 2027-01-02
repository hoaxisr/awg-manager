//! Контракт модуля AWG Manager 3.0 (`rust/MODULES.md`): имена, коды, окружение, манифест,
//! типы провода между ядром и модулями.

pub mod asc;
pub mod backup;
#[cfg(feature = "start")]
pub mod body;
pub mod card;
pub mod catalog;
pub mod check;
#[cfg(feature = "child")]
pub mod child;
pub mod clock;
pub mod core;
pub mod env;
pub mod error;
pub mod events;
pub mod exclusive;
pub mod exit;
#[cfg(feature = "start")]
pub mod fail;
pub mod fetch;
pub mod flock;
pub mod guest_tunnel;
pub mod hookfile;
pub mod hop;
pub mod hotspot;
#[cfg(feature = "start")]
pub mod invalidate;
pub mod keys;
mod lenient;
pub mod log;
pub mod manifest;
#[cfg(feature = "start")]
pub mod module;
pub mod name;
pub mod ndms;
pub mod ndns;
pub mod net;
pub mod opkg;
pub mod package;
pub mod policies;
pub mod ports;
pub mod proxy_traffic;
pub mod publications;
#[cfg(feature = "start")]
pub mod routes;
#[cfg(any(feature = "start", feature = "child"))]
pub mod spawn;
pub mod sse;
#[cfg(feature = "start")]
pub mod start;
#[cfg(feature = "testkit")]
pub mod testkit;
pub mod tunnel;
pub mod uri;
pub mod whole;

use std::path::Path;

use name::ModuleName;

/// Версия ядра, из файла VERSION (через build.rs или AWGM_VERSION сборщика). Модулю она не своя: его версия — в его
/// `manifest.json`, версию ядра он читает из `AWGM_CORE_VERSION`.
pub const VERSION: &str = env!("AWGM_VERSION");

/// Номер контракта (Q11): `core.sock`, манифест и жизненный цикл. Растёт только при несовместимой
/// правке; по нему ядро узнаёт годность модуля.
pub const CONTRACT: u32 = 1;

/// Имя модуля в каждом запросе на `core.sock`.
pub const HEADER_MODULE: &str = "Awgm-Module";
/// Версия ядра в проксированном запросе к модулю.
pub const HEADER_CORE_VERSION: &str = "Awgm-Core-Version";

/// Раздел модуля в отчёте диагностики: зовёт только ядро, прокси панели сюда не ведёт (MODULES.md §6).
pub const DIAGNOSTICS_PATH: &str = "/diagnostics";
/// Туннели модуля: список, а под ним — `/{id}/enabled`; зовёт только ядро (MODULES.md §6).
pub const TUNNELS_PATH: &str = "/tunnels";
/// Трафик прокси модуля; зовёт только ядро (MODULES.md §6).
pub const TRAFFIC_PATH: &str = "/traffic";
/// Открытое соседям: `<SHARED_PATH>/<ключ>` на сокете модуля и на `core.sock` (MODULES.md §1).
pub const SHARED_PATH: &str = "/shared";

/// Каталог сокетов и рабочих каталогов модулей на роутере (tmpfs).
pub const RUN_DIR: &str = "/var/run/awgm-core";
pub const CORE_SOCK_FILE: &str = "core.sock";
/// Каталог spool хуков ndm: создаёт читатель ядра, пишет скрипт хука.
pub const SPOOL_DIR: &str = "/var/run/awgm-core/hooks";
/// Предел `sun_path` (с завершающим нулём): путь в 108 байт и длиннее не привязать.
pub const SUN_PATH_MAX: usize = 108;

/// Путь сокета помещается в `sun_path`; иначе отказ с путём и длиной.
pub fn check_sock_len(path: &Path) -> Result<(), String> {
    let len = path.as_os_str().len();
    if len >= SUN_PATH_MAX {
        return Err(format!("{}: путь сокета {len} байт, предел sun_path — меньше {SUN_PATH_MAX}", path.display()));
    }
    Ok(())
}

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

    // Скрипт хука пишет в `SPOOL_DIR`, права 0700 ставит владелец `RUN_DIR` (`core.sock`): spool
    // обязан лежать в нём. Мутация: другой каталог в любой из констант → красный.
    #[test]
    fn spool_dir_is_inside_run_dir() {
        assert_eq!(SPOOL_DIR, format!("{RUN_DIR}/hooks"));
    }

    // Мутация: `>` вместо `>=` → путь в 108 байт принят, красный.
    #[test]
    fn sock_len_limit() {
        assert_eq!(check_sock_len(Path::new(&"s".repeat(SUN_PATH_MAX - 1))), Ok(()));
        let long = "s".repeat(SUN_PATH_MAX);
        let e = check_sock_len(Path::new(&long)).unwrap_err();
        assert!(e.contains(&long) && e.contains("108 байт"), "{e}");
    }
}
