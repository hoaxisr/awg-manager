# Имена файлов выпуска: source. Один источник для сборки IPK, сборки вложений и их сверки.
# Архитектуры: Rust → Entware.
ARCHES=(mipsel:mipsel-3.4 mips:mips-3.4 aarch64:aarch64-3.10)
# Архивы отдельного выпуска компонента: <COMPONENTS_URL>/<имя>/<версия>/<арх>/<файл>.
COMPONENTS_URL=https://repo.hoaxisr.ru/components
# `~` в имени вложения GitHub переименовывает; в control версия остаётся как есть.
ipk_name() { echo "awgm_${1//\~/-}_$2-kn.ipk"; } # $1 = версия, $2 = арх Entware
