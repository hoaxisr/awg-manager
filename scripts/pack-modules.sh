#!/usr/bin/env bash
# Архивы модулей выпуска (ADR-0021):
#   pack-modules.sh --arch <arch> --bins <каталог> --out <каталог> [--no-ui] [--devkit <бинарь>] <модуль>…
# На каждый модуль в --out: <имя>-<arch>.tar.zst (manifest.json, bin, исполнители, ui/, licenses/),
# <имя>-<arch>.meta (`size unpackedSize sha256`) и <имя>.manifest.json; из них `awgm-devkit entry` собирает запись
# каталога. У кого bin/ и licenses/ распакованными больше 1 МиБ — ещё облегчённый архив без них,
# <имя>.light-<arch>.tar.zst, и его .meta: после первой строки — пропущенное, как у `sha256sum`. Имя — под тем же
# шаблоном `*-<arch>.tar.zst`, по которому архивы раскладывает сервер; точки в имени модуля не бывает.
# `bin` и исполнители берутся из --bins по путям манифеста (бинари модулей под роутер — build/rust/<arch>),
# licenses/ (тексты лицензий исполнителей) — из <bins>/licenses/<имя>, если есть. ui/ — из
# frontend/build-modules/<имя>/ui (`npm run build:components`); --no-ui — упаковать без страниц: разработка и тесты,
# не выпуск.
# Опубликованный архив не исправить (ADR-0021): всё, что можно, проверяется до первой записи в --out.
# Нужны GNU tar, zstd, jq, readelf. Один вход одной версией zstd даёт один и тот же архив.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/elf.sh"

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
case "$arch" in mipsel|mips|aarch64|x86_64) ;; *) usage ;; esac
[[ -x "$devkit" ]] || die "no $devkit: cargo build --locked --manifest-path rust/Cargo.toml -p awgm-devkit"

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
    "$devkit" stamp "$ROOT/rust/crates/awgm-mod-$m/manifest.json" > "$tree/manifest.json"
    # Манифест один на все архитектуры: рядом с архивами он обязан быть тем же. Без архивов — остаток
    # прерванной упаковки, перезаписывается. Архитектуры перечислены: `$m-*` взял бы и `$m-x-mips`.
    for a in mipsel mips aarch64 x86_64; do
        [[ ! -e "$out/$m-$a.tar.zst" ]] || cmp -s "$out/$m.manifest.json" "$tree/manifest.json" ||
            die "$out/$m-$a.tar.zst: $m.manifest.json is missing or differs, the archive is from another build"
    done
    jq -r '.bin, .executors[].path' "$tree/manifest.json" > "$work/$m.files"
    while IFS= read -r f; do
        elf_check "$bins/$f" "$arch" || exit 1
        # x86_64 — машина разработчика (`awgm-devkit up`), там бинари динамические.
        [[ "$arch" == x86_64 ]] || elf_static "$bins/$f" || exit 1
    done < "$work/$m.files"

    [[ -z "$no_ui" ]] || continue
    ui="$ROOT/frontend/build-modules/$m/ui"
    if [[ -d "$ui" ]]; then
        # -L: ссылка в архив ложится файлом. FIFO, сокетов, устройств и битых ссылок в нём не бывает
        # (installer.md B8).
        odd="$(find -L "$ui" ! -type f ! -type d)"
        [[ -z "$odd" ]] || die "$m: not a regular file: $odd"
    fi
    # Страницу открывает вход бандла (MODULES.md §6); упаковка идёт и до сжатия, и после.
    [[ -f "$ui/index.js" || -f "$ui/index.js.gz" || "$(jq '.ui.routes | length' "$tree/manifest.json")" == 0 ]] ||
        die "$m has ui.routes but no index.js in $ui: npm run build:components, or --no-ui"
done

LIGHT_MIN=1048576
total() { find "$@" -type f -printf '%s\n' | awk '{s += $1} END {printf "%d\n", s}'; }
# $1 = дерево, $2 = имя архива: <имя>.tar.zst и <имя>.meta в $stage.
pack() {
    local size unpacked sha
    # Как считает awgm-fetch: сумма размеров файлов.
    unpacked="$(total "$1")"
    # --mode: права каталогов и ui/ иначе зависели бы от umask.
    tar --sort=name --mtime=@0 --owner=0 --group=0 --numeric-owner --mode='u=rwX,go=rX' --format=ustar -C "$1" -cf - . |
        zstd -q -19 --zstd=wlog=21 > "$stage/$2.tar.zst"
    size="$(stat -c %s "$stage/$2.tar.zst")"
    sha="$(sha256sum < "$stage/$2.tar.zst")"
    echo "$size $unpacked ${sha%% *}" > "$stage/$2.meta"
    echo "$2.tar.zst: $size bytes, unpacked $unpacked"
}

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

    pack "$tree" "$name"
    cp "$tree/manifest.json" "$stage/$m.manifest.json"
    heavy=()
    for d in bin licenses; do [[ ! -d "$tree/$d" ]] || heavy+=("$d"); done
    if (( ${#heavy[@]} )) && (( $(cd "$tree" && total "${heavy[@]}") > LIGHT_MIN )); then
        (cd "$tree" && find "${heavy[@]}" -type f -print0 | LC_ALL=C sort -z | xargs -0 sha256sum --) > "$work/$m.reuse"
        rm -rf "$tree/bin" "$tree/licenses"
        pack "$tree" "$m.light-$arch"
        cat "$work/$m.reuse" >> "$stage/$m.light-$arch.meta"
    fi
    rm -rf "$tree"
done

for m in "$@"; do
    name="$m-$arch"
    # Остаток прерванной упаковки: полного архива нет — облегчённый ничей.
    rm -f "$out/$m.light-$arch".{tar.zst,meta}
    for f in "$stage/$m.manifest.json" "$stage/$name.meta" "$stage/$m.light-$arch".*; do [[ ! -e "$f" ]] || mv "$f" "$out/"; done
    # Архив — последним: есть он — модуль готов. `ln`, а не `mv`: готовый архив он не заменит.
    ln "$stage/$name.tar.zst" "$out/$name.tar.zst"
done
