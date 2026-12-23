#!/usr/bin/env bash
# Архивы модулей выпуска (ADR-0021):
#   pack-modules.sh --arch <arch> --bins <каталог> --out <каталог> [--devkit <бинарь>] <модуль>…
# На каждый модуль в --out: <имя>-<arch>.tar.zst (manifest.json, bin, исполнители, ui/),
# <имя>-<arch>.meta (`size unpackedSize sha256`) и <имя>.manifest.json; из них `awgm-devkit catalog`
# собирает catalog.json. `bin` и исполнители берутся из --bins по путям манифеста. ui/ — из
# frontend/build-modules/<имя>/ui (`npm run build:split`), если есть.
# Нужны GNU tar, zstd, jq. Один вход одной версией zstd даёт один и тот же архив.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

usage() {
    echo "usage: $0 --arch <mipsel|mips|aarch64|x86_64> --bins <dir> --out <dir> [--devkit <file>] <module>..." >&2
    exit 2
}
die() { echo "ERROR: $*" >&2; exit 1; }

arch='' bins='' out='' devkit="$ROOT/rust/target/debug/awgm-devkit"
while (( $# )); do
    case "$1" in
        --arch|--bins|--out|--devkit) (( $# >= 2 )) || usage; declare "${1#--}=$2"; shift 2 ;;
        -*) usage ;;
        *) break ;;
    esac
done
[[ -n "$bins" && -n "$out" ]] && (( $# )) || usage
case "$arch" in mipsel|mips|aarch64|x86_64) ;; *) usage ;; esac
[[ -x "$devkit" ]] || die "no $devkit: cargo build --locked --manifest-path rust/Cargo.toml -p awgm-devkit"
version="$(tr -d '[:space:]' < "$ROOT/VERSION")"

# До любой работы: опубликованный архив не перезаписывается (ADR-0021, R010).
for m in "$@"; do
    [[ ! -e "$out/$m-$arch.tar.zst" ]] || die "$out/$m-$arch.tar.zst already exists, archives are never overwritten"
done

mkdir -p "$HOME/.cache" "$out"
work="$(mktemp -d "$HOME/.cache/awgm-pack.XXXXXX")"
trap 'rm -rf "$work"' EXIT

for m in "$@"; do
    tree="$work/$m" archive="$work/$m-$arch.tar.zst"
    mkdir "$tree"
    # `stamp` разбирает манифест целиком: пути в нём относительные, без `..`.
    "$devkit" stamp "$ROOT/rust/crates/awgm-mod-$m/manifest.json" "$version" > "$tree/manifest.json"
    files="$(jq -r '.bin, .executors[].path' "$tree/manifest.json")"
    while IFS= read -r f; do
        install -D -m755 -- "$bins/$f" "$tree/$f"
    done <<< "$files"
    ui="$ROOT/frontend/build-modules/$m/ui"
    # -L: ссылку в архиве установщик отвергнет (installer.md B8).
    [[ ! -d "$ui" ]] || cp -rL -- "$ui" "$tree/ui"

    # Как считает awgm-fetch: сумма размеров файлов.
    sizes="$(find "$tree" -type f -printf '%s\n')"
    unpacked=0
    for n in $sizes; do unpacked=$((unpacked + n)); done
    # --mode: права каталогов и ui/ иначе зависели бы от umask.
    tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode='u=rwX,go=rX' --format=ustar -C "$tree" -cf - . |
        zstd -q -19 --zstd=wlog=21 > "$archive"
    size="$(stat -c %s "$archive")"
    sha="$(sha256sum < "$archive")"

    # Архив — последним: есть он — модуль готов.
    cp "$tree/manifest.json" "$out/$m.manifest.json"
    echo "$size $unpacked ${sha%% *}" > "$out/$m-$arch.meta"
    mv "$archive" "$out/"
    echo "$m-$arch.tar.zst: $size bytes, unpacked $unpacked"
    rm -rf "$tree"
done
