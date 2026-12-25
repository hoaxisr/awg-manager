#!/usr/bin/env bash
# Архивы модулей выпуска (ADR-0021):
#   pack-modules.sh --arch <arch> --bins <каталог> --out <каталог> [--no-ui] [--devkit <бинарь>] <модуль>…
# На каждый модуль в --out: <имя>-<arch>.tar.zst (manifest.json, bin, исполнители, ui/, licenses/),
# <имя>-<arch>.meta (`size unpackedSize sha256`) и <имя>.manifest.json; из них `awgm-devkit catalog`
# собирает catalog.json. `bin` и исполнители берутся из --bins по путям манифеста (бинари модулей под
# роутер — build/rust/<arch>), licenses/ (тексты лицензий исполнителей) — из <bins>/licenses/<имя>, если
# есть. ui/ — из frontend/build-modules/<имя>/ui (`npm run build:split`); --no-ui — упаковать без страниц:
# разработка и тесты, не выпуск.
# Опубликованный архив не исправить (ADR-0021): всё, что можно, проверяется до первой записи в --out.
# Нужны GNU tar, zstd, jq. Один вход одной версией zstd даёт один и тот же архив.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"

usage() {
    echo "usage: $0 --arch <mipsel|mips|aarch64|x86_64> --bins <dir> --out <dir> [--no-ui] [--devkit <file>] <module>..." >&2
    exit 2
}
die() { echo "ERROR: $*" >&2; exit 1; }

arch='' bins='' out='' no_ui='' devkit="$ROOT/rust/target/debug/awgm-devkit"
while (( $# )); do
    case "$1" in
        --arch|--bins|--out|--devkit) (( $# >= 2 )) || usage; declare "${1#--}=$2"; shift 2 ;;
        --no-ui) no_ui=1; shift ;;
        -*) usage ;;
        *) break ;;
    esac
done
[[ -n "$bins" && -n "$out" ]] && (( $# )) || usage
# Начало ELF (магия, разрядность, порядок байт) и e_machine — правила установщика (`is_elf`,
# awgm-core/src/module/disk.rs).
case "$arch" in
    mipsel) ident=7f454c460101 machine=0800 ;;
    mips) ident=7f454c460102 machine=0008 ;;
    aarch64) ident=7f454c460201 machine=b700 ;;
    x86_64) ident=7f454c460201 machine=3e00 ;;
    *) usage ;;
esac
[[ -x "$devkit" ]] || die "no $devkit: cargo build --locked --manifest-path rust/Cargo.toml -p awgm-devkit"
version="$(tr -d '[:space:]' < "$ROOT/VERSION")"

check_elf() { # $1 = файл
    local head
    [[ -f "$1" ]] || die "no $1"
    head="$(od -An -v -tx1 -N20 -- "$1" | tr -d ' \n')"
    [[ "$head" == "$ident"* && "${head:36}" == "$machine" ]] || die "$1: not an ELF for $arch"
}

mkdir -p "$HOME/.cache"
work="$(mktemp -d "$HOME/.cache/awgm-pack.XXXXXX")" stage=''
trap 'rm -rf "$work" ${stage:+"$stage"}' EXIT

for m in "$@"; do
    tree="$work/$m" name="$m-$arch"
    [[ "$m" != x-* ]] || die "$m: third-party module, not part of a release"
    [[ ! -e "$tree" ]] || die "$m: named twice"
    [[ ! -e "$out/$name.tar.zst" ]] || die "$out/$name.tar.zst already exists, archives are never overwritten"
    mkdir "$tree"
    # `stamp` разбирает манифест целиком: пути в нём относительные, без `..`.
    "$devkit" stamp "$ROOT/rust/crates/awgm-mod-$m/manifest.json" "$version" > "$tree/manifest.json"
    # Манифест один на все архитектуры: рядом с архивами он обязан быть тем же. Без архивов — остаток
    # прерванной упаковки, перезаписывается. Архитектуры перечислены: `$m-*` взял бы и `$m-x-mips`.
    for a in mipsel mips aarch64 x86_64; do
        [[ ! -e "$out/$m-$a.tar.zst" ]] || cmp -s "$out/$m.manifest.json" "$tree/manifest.json" ||
            die "$out/$m-$a.tar.zst: $m.manifest.json is missing or differs, the archive is from another build"
    done
    jq -r '.bin, .executors[].path' "$tree/manifest.json" > "$work/$m.files"
    while IFS= read -r f; do check_elf "$bins/$f"; done < "$work/$m.files"

    [[ -z "$no_ui" ]] || continue
    ui="$ROOT/frontend/build-modules/$m/ui"
    pages=''
    if [[ -d "$ui" ]]; then
        # -L: ссылка в архив ложится файлом. FIFO, сокетов, устройств и битых ссылок в нём не бывает
        # (installer.md B8).
        odd="$(find -L "$ui" ! -type f ! -type d)"
        [[ -z "$odd" ]] || die "$m: not a regular file: $odd"
        pages="$(find -L "$ui" -type f -print -quit)"
    fi
    [[ -n "$pages" || "$(jq '.ui.routes | length' "$tree/manifest.json")" == 0 ]] ||
        die "$m has ui.routes but no files in $ui: npm run build:split, or --no-ui"
done

mkdir -p "$out"
# Временный каталог — внутри --out: файлы переезжают в пределах одной ФС, целиком или никак.
stage="$(mktemp -d "$out/.pack.XXXXXX")"
for m in "$@"; do
    tree="$work/$m" name="$m-$arch" ui="$ROOT/frontend/build-modules/$m/ui"
    while IFS= read -r f; do
        install -D -m755 -- "$bins/$f" "$tree/$f"
    done < "$work/$m.files"
    [[ ! -d "$bins/licenses/$m" ]] || cp -rL -- "$bins/licenses/$m" "$tree/licenses"
    [[ -n "$no_ui" || ! -d "$ui" ]] || cp -rL -- "$ui" "$tree/ui"

    # Как считает awgm-fetch: сумма размеров файлов.
    sizes="$(find "$tree" -type f -printf '%s\n')"
    unpacked=0
    for n in $sizes; do unpacked=$((unpacked + n)); done
    # --mode: права каталогов и ui/ иначе зависели бы от umask.
    tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode='u=rwX,go=rX' --format=ustar -C "$tree" -cf - . |
        zstd -q -19 --zstd=wlog=21 > "$stage/$name.tar.zst"
    size="$(stat -c %s "$stage/$name.tar.zst")"
    sha="$(sha256sum < "$stage/$name.tar.zst")"
    echo "$size $unpacked ${sha%% *}" > "$stage/$name.meta"
    cp "$tree/manifest.json" "$stage/$m.manifest.json"
    rm -rf "$tree"
    echo "$name.tar.zst: $size bytes, unpacked $unpacked"
done

for m in "$@"; do
    name="$m-$arch"
    mv "$stage/$m.manifest.json" "$stage/$name.meta" "$out/"
    # Архив — последним: есть он — модуль готов. `ln`, а не `mv`: готовый архив он не заменит.
    ln "$stage/$name.tar.zst" "$out/$name.tar.zst"
done
