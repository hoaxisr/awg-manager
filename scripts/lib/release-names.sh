# Имена файлов выпуска: source. Один источник для сборки IPK, сборки вложений и их сверки.
# Архитектуры: модулей (и Rust) → Entware.
ARCHES=(mipsel:mipsel-3.4 mips:mips-3.4 aarch64:aarch64-3.10)
# Каталог архивов модулей на сервере: <MODULES_URL>/<версия>/<арх>/<файл>.
MODULES_URL=https://repo.hoaxisr.ru/modules
# `~` в имени вложения GitHub переименовывает; в control версия остаётся как есть.
ipk_name() { echo "awg-manager_${1//\~/-}_$2-kn.ipk"; } # $1 = версия, $2 = арх Entware
