#!/usr/bin/env bash
# Джоба CI: инструментарий одной архитектуры, warpscout, build-rust.sh и tar результата (артефакты
# GitHub теряют бит исполнения).   ci-build-rust.sh <mipsel|mips|aarch64> <каталог для rust-<арх>.tar> [компонент|core]
# Нужны rustup, docker (mips, mipsel), curl, make. Компилятор ставится в $HOME/toolchains.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/fetch-pinned.sh"
die() { echo "ERROR: $*" >&2; exit 1; }
(( $# == 2 || $# == 3 )) || die "usage: $0 <mipsel|mips|aarch64> <dir> [component|core]"
arch="$1" out="$2" component="${3:-}"

# Образы musl.cc с gcc 11.2.1 — тот же инструментарий, что у сборки на машине владельца.
case "$arch" in
    mipsel) image=sha256:ef600e089d5b65302f2038c85d74cac260d51529c1cf3fc6620b7f621a191c28 warpscout=mipsle ;;
    mips) image=sha256:5023ed52b1afdaa854f81544c1c6592a7dd6a0ae7b6c59561b1deea706ee86a5 warpscout=mips ;;
    aarch64) image='' warpscout=arm64 ;;
    *) die "unknown arch $arch" ;;
esac

# Версии Rust закреплены в build-rust.sh, здесь они читаются оттуда.
pin() { # $1 = переменная, $2 = вид значения (sed)
    local v
    v="$(sed -n "s/^$1=\"\${$1:-\($2\)}\"\$/\1/p" "$ROOT/scripts/build-rust.sh")"
    [[ -n "$v" ]] || die "no $1 pin in build-rust.sh"
    echo "$v"
}

if [[ -z "$image" ]]; then
    stable="$(pin STABLE '[0-9][0-9.]*')"
    rustup toolchain install "$stable" --profile minimal --target aarch64-unknown-linux-musl
else
    nightly="$(pin NIGHTLY 'nightly-[0-9-]*')"
    rustup toolchain install "$nightly" --profile minimal --component rust-src
    cross="$HOME/toolchains/$arch-linux-muslsf-cross"
    mkdir -p "$cross"
    # Инструментарий в образе лежит в корне файловой системы, бинари — без приставки.
    id="$(docker create "muslcc/x86_64@$image" /bin/true)"
    docker export "$id" | tar -x -C "$cross" --exclude=dev
    docker rm "$id" >/dev/null
    ln -sf gcc "$cross/bin/$arch-linux-muslsf-gcc"
fi

# warpscout — из исходников: собранные файлы в c-core/warpscout/out лежат в git и могли отстать (`-B`).
if [[ -z "$component" || "$component" == freevpn ]]; then
    zig='zig-linux-x86_64-0.13.0'
    fetch_pinned "$ROOT/build/zig/$zig.tar.xz" "$ROOT/scripts/zig.SHA256SUMS" https://ziglang.org/download/0.13.0
    tar -xJf "$ROOT/build/zig/$zig.tar.xz" -C "$ROOT/build/zig"
    make -B -C "$ROOT/c-core/warpscout" "out/awgm-warpscout-$warpscout" ZIG="$ROOT/build/zig/$zig/zig"
fi

bash "$ROOT/scripts/build-rust.sh" "$arch" ${component:+"$component"}
mkdir -p "$out"
tar -cf "$out/rust-$arch.tar" -C "$ROOT/build/rust" "$arch"
