#!/usr/bin/env bash
# Всё, что уходит во вложения выпуска, из готовых частей (package.md B37, B39):
#   package-release.sh --rust <build/rust> --out <новый каталог> [--devkit <бинарь>]
# Интерфейс — frontend/build и frontend/build-modules (build-frontend.sh). Версия — version.sh.
# Результат в --out: <модуль>-<арх>.tar.zst, у тяжёлых ещё <модуль>.light-<арх>.tar.zst, catalog-<арх>.json, три IPK, VERSION, CHANGELOG.md,
# SHA256SUMS. Плоский набор: по именам GitHub ничего не переименовывает и не затирает.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/release-names.sh"
die() { echo "ERROR: $*" >&2; exit 1; }

rust='' out='' devkit="$ROOT/rust/target/debug/awgm-devkit"
while (( $# )); do
    case "$1" in
        --rust|--out|--devkit) (( $# >= 2 )) || die "$1 needs a value"; declare "${1#--}=$2"; shift 2 ;;
        *) die "usage: $0 --rust <dir> --out <dir> [--devkit <file>]" ;;
    esac
done
[[ -n "$rust" && -n "$out" ]] || die "usage: $0 --rust <dir> --out <dir> [--devkit <file>]"
[[ ! -e "$out" ]] || die "$out already exists"
version="$(bash "$ROOT/scripts/version.sh")"

mkdir -p "$HOME/.cache"
work="$(mktemp -d "$HOME/.cache/awgm-release.XXXXXX")"
trap 'rm -rf "$work"' EXIT
mkdir -p "$out"
first=''
for pair in "${ARCHES[@]}"; do
    arch="${pair%:*}" entware="${pair#*:}"
    # Модули — те, что собрал build-rust.sh; второго списка нет.
    mods=()
    for bin in "$rust/$arch"/awgm-mod-*; do
        [[ -f "$bin" ]] || die "no modules in $rust/$arch"
        mods+=("${bin##*/awgm-mod-}")
    done
    [[ -n "$first" ]] || first="${mods[*]}"
    [[ "${mods[*]}" == "$first" ]] || die "$arch: modules '${mods[*]}', other arches: '$first'"
    "$ROOT/scripts/pack-modules.sh" --arch "$arch" --bins "$rust/$arch" --out "$work/$arch" --devkit "$devkit" "${mods[@]}"
    "$devkit" catalog --version "$version" --base-url "$MODULES_URL/$version/$arch" \
        --external "$ROOT/rust/external.json" "$work/$arch" >"$work/catalog.json"
    # Чей это файл: версию выпуска сверяют build-ipk.sh, verify-release.sh и сервер репозитория; ядру она не нужна.
    jq --arg v "$version" '{version: $v} + .' "$work/catalog.json" >"$out/catalog-$arch.json"
    cp "$work/$arch"/*.tar.zst "$out/"
    "$ROOT/scripts/build-ipk.sh" --arch "$entware" --bins "$rust/$arch" --ui "$ROOT/frontend/build" \
        --catalog "$out/catalog-$arch.json" --out "$out"
done
cp "$ROOT/CHANGELOG.md" "$out/"
echo "$version" >"$out/VERSION"
(cd "$out" && sha256sum -- * >"$work/SHA256SUMS")
cp "$work/SHA256SUMS" "$out/"
bash "$ROOT/scripts/verify-release.sh" "$out" "$version"
