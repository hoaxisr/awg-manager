#!/usr/bin/env bash
# Всё, что уходит во вложения выпуска ядра, из готовых частей (package.md B37, B39):
#   package-release.sh --rust <build/rust> --out <новый каталог>
# Интерфейс — frontend/build (build-frontend.sh). Версия — version.sh. Компоненты выпускаются отдельно
# (package-component.sh).
# Результат в --out: три IPK, VERSION, CHANGELOG.md, install.sh, SHA256SUMS. Плоский набор: по именам GitHub
# ничего не переименовывает и не затирает.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/release-names.sh"
die() { echo "ERROR: $*" >&2; exit 1; }

rust='' out=''
while (( $# )); do
    case "$1" in
        --rust|--out) (( $# >= 2 )) || die "$1 needs a value"; declare "${1#--}=$2"; shift 2 ;;
        *) die "usage: $0 --rust <dir> --out <dir>" ;;
    esac
done
[[ -n "$rust" && -n "$out" ]] || die "usage: $0 --rust <dir> --out <dir>"
[[ ! -e "$out" ]] || die "$out already exists"
version="$(bash "$ROOT/scripts/version.sh")"

mkdir -p "$out"
for pair in "${ARCHES[@]}"; do
    arch="${pair%:*}" entware="${pair#*:}"
    "$ROOT/scripts/build-ipk.sh" --arch "$entware" --bins "$rust/$arch" --ui "$ROOT/frontend/build" --out "$out"
done
cp "$ROOT/CHANGELOG.md" "$ROOT/scripts/install.sh" "$out/"
echo "$version" >"$out/VERSION"
sums="$(cd "$out" && sha256sum -- *)"
echo "$sums" >"$out/SHA256SUMS"
bash "$ROOT/scripts/verify-release.sh" "$out" "$version"
