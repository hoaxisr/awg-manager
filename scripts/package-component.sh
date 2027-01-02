#!/usr/bin/env bash
# Вложения отдельного выпуска компонента:
#   package-component.sh <имя> [--rust <build/rust>] [--out <новый каталог>] [--devkit <бинарь>]
# Бинари — из build-rust.sh, страницы — свой бандл (npm run build:component), версия — из manifest.json компонента.
# В --out (по умолчанию build/components/<имя>): <имя>-<арх>.tar.zst, у тяжёлых ещё <имя>.light-<арх>.tar.zst,
# entry-<арх>.json (запись каталога; «что нового» — из CHANGELOG.md компонента) и SHA256SUMS.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/release-names.sh"
die() { echo "ERROR: $*" >&2; exit 1; }
usage() { die "usage: $0 <module> [--rust <dir>] [--out <dir>] [--devkit <file>]"; }

name="${1:-}"
[[ "$name" =~ ^[a-z][a-z0-9-]*$ ]] || usage
shift
rust="$ROOT/build/rust" out="$ROOT/build/components/$name" devkit="$ROOT/rust/target/debug/awgm-devkit"
while (( $# )); do
    case "$1" in
        --rust|--out|--devkit) (( $# >= 2 )) || die "$1 needs a value"; declare "${1#--}=$2"; shift 2 ;;
        *) usage ;;
    esac
done
crate="$ROOT/rust/crates/awgm-mod-$name"
[[ -f "$crate/manifest.json" ]] || die "no component $name"
[[ ! -e "$out" ]] || die "$out already exists, archives are never overwritten"
version="$(jq -er .version "$crate/manifest.json")" || die "$crate/manifest.json: no version"

if [[ "$(jq '.ui.routes | length' "$crate/manifest.json")" != 0 ]]; then
    (cd "$ROOT/frontend" && npm run build:component "$name" && node scripts/precompress.mjs "build-modules/$name")
fi

mkdir -p "$HOME/.cache" "$(dirname "$out")"
work="$(mktemp -d "$HOME/.cache/awgm-component.XXXXXX")" stage="$(mktemp -d "$out.XXXXXX")"
trap 'rm -rf "$work" "$stage"' EXIT
for pair in "${ARCHES[@]}"; do
    arch="${pair%:*}"
    "$ROOT/scripts/pack-modules.sh" --arch "$arch" --bins "$rust/$arch" --out "$work/pack" --devkit "$devkit" "$name"
done
for pair in "${ARCHES[@]}"; do
    arch="${pair%:*}"
    "$devkit" entry --arch "$arch" --base-url "$COMPONENTS_URL/$name/$version/$arch" \
        --changelog "$crate/CHANGELOG.md" "$work/pack" >"$stage/entry-$arch.json"
done
cp "$work/pack"/*.tar.zst "$stage/"
(cd "$stage" && sha256sum -- * >"$work/SHA256SUMS")
cp "$work/SHA256SUMS" "$stage/"
# mktemp создаёт каталог 0700.
chmod 755 "$stage"
mv -T "$stage" "$out"
echo "component $name $version: $out"
