#!/usr/bin/env bash
# Исполнитель модуля shoes из выпуска форка: fetch-shoes.sh <mipsel|mips|aarch64> <каталог>
# Результат: <каталог>/bin/shoes и <каталог>/licenses/shoes/. Архив выпуска остаётся в build/shoes и
# с верной суммой второй раз не качается. Новый выпуск — TAG и shoes.SHA256SUMS (его SHA256SUMS) вместе.
# SHOES_URL_BASE — зеркало выпуска.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
TAG=awgm-0.3.8-5
URL_BASE="${SHOES_URL_BASE:-https://github.com/AYastrebov/shoes/releases/download/$TAG}"
die() { echo "ERROR: $*" >&2; exit 1; }

(( $# == 2 )) || { echo "usage: $0 <mipsel|mips|aarch64> <dir>" >&2; exit 2; }
asset="shoes-$1-unknown-linux-musl.tar.gz" dest="$2"
archive="$ROOT/build/shoes/$asset"
want="$(awk -v n="$asset" '$2 == n {print $1}' "$ROOT/scripts/shoes.SHA256SUMS")"
[[ "$want" =~ ^[0-9a-f]{64}$ ]] || die "no sha256 for $asset in scripts/shoes.SHA256SUMS"
sum() { sha256sum < "$archive" | cut -d' ' -f1; }

# Прежний — первым: после отказа не останется исполнителя другого выпуска.
rm -rf -- "$dest/bin/shoes" "$dest/licenses/shoes"
if [[ ! -f "$archive" || "$(sum)" != "$want" ]]; then
    mkdir -p "${archive%/*}"
    rm -f "$archive"
    curl -fsSL -o "$archive" "$URL_BASE/$asset" ||
        { rm -f "$archive"; die "cannot download $URL_BASE/$asset and no valid copy in build/shoes"; }
    got="$(sum)"
    [[ "$got" == "$want" ]] || { rm -f "$archive"; die "$asset: sha256 $got, want $want"; }
fi
mkdir -p "$dest/bin" "$dest/licenses/shoes"
tar -xzf "$archive" --no-same-owner -C "$dest/licenses/shoes"
mv "$dest/licenses/shoes/shoes" "$dest/bin/shoes"
echo "shoes $TAG: $dest/bin/shoes"
