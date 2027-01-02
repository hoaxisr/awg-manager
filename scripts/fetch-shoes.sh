#!/usr/bin/env bash
# Исполнитель модуля shoes из выпуска форка: fetch-shoes.sh <mipsel|mips|aarch64> <каталог>
# Результат: <каталог>/bin/shoes и <каталог>/licenses/shoes/. Архив выпуска остаётся в build/shoes и
# с верной суммой второй раз не качается. Новый выпуск — TAG, shoes.SHA256SUMS (его SHA256SUMS) и запись
# его строк (record-shoes-lines.sh) вместе.
# SHOES_URL_BASE — зеркало выпуска.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TAG=awgm-0.3.8-5
URL_BASE="${SHOES_URL_BASE:-https://github.com/AYastrebov/shoes/releases/download/$TAG}"
. "$ROOT/scripts/lib/fetch-pinned.sh"

(( $# == 2 )) || { echo "usage: $0 <mipsel|mips|aarch64> <dir>" >&2; exit 2; }
asset="shoes-$1-unknown-linux-musl.tar.gz" dest="$2"
archive="$ROOT/build/shoes/$asset"

# Прежний — первым: после отказа не останется исполнителя другого выпуска.
rm -rf -- "$dest/bin/shoes" "$dest/licenses/shoes"
fetch_pinned "$archive" "$ROOT/scripts/shoes.SHA256SUMS" "$URL_BASE" || exit 1
mkdir -p "$dest/bin" "$dest/licenses/shoes"
tar -xzf "$archive" --no-same-owner -C "$dest/licenses/shoes"
mv "$dest/licenses/shoes/shoes" "$dest/bin/shoes"
echo "shoes $TAG: $dest/bin/shoes"
