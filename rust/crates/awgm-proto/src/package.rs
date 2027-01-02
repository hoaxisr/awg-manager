//! Пакет ядра на роутере (package.md B2): имя и пути, общие у ядра и `awgm-devkit`. Состав IPK с ними
//! сверяет `scripts/build-ipk.test.sh`.

/// Имя пакета у opkg.
pub const NAME: &str = "awgm";

/// Настройки, записи туннелей и файлы данных модулей. Пакету не принадлежит: при удалении остаётся.
pub const DATA_DIR: &str = "/opt/etc/awgm";

/// Установленные модули.
pub const MODULES_DIR: &str = "/opt/lib/awgm/modules";

/// Модули ядра Linux (`sys/kmod.rs`).
pub const KMOD_DIR: &str = "/opt/lib/awgm/kmod";

/// Каталог компонентов, который пакет ещё несёт; ядро его не читает — список приходит с сервера (`catalog::FILE`).
pub const CATALOG_FILE: &str = "/opt/lib/awgm/catalog.json";

/// Файлы панели: ядро их только читает.
pub const UI_DIR: &str = "/opt/share/awgm/ui";

/// Метка dev-сборки ядра в строке его журнала: `scripts/rust-dev-gate.sh` не пускает бинарь с ней в выпуск,
/// а `awgm-devkit up` без неё не работает.
pub const DEV_MARKER: &str = "AWGM-DEV-UNSIGNED-MODULES";
