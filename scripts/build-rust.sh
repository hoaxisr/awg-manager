#!/usr/bin/env bash
# Сборка Rust-ядра под роутеры: build-rust.sh <mipsel|mips|aarch64|all>
# Рецепт — как в ibbur (scripts/build-keenetic.sh): musl, статика; mips/mipsel
# без готового std (tier 3) — nightly -Z build-std, unwind из libgcc_eh.a.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
MANIFEST="$ROOT/rust/Cargo.toml"
TARGET_DIR="$ROOT/rust/target"
OUT="$ROOT/build/rust"
export AWGM_VERSION="$(tr -d '[:space:]' < "$ROOT/VERSION")"
mkdir -p "$OUT"

# 5-й байт ELF: 01 — little-endian, 02 — big-endian. uname на Keenetic врёт.
check_endian() {
    local got
    got="$(od -An -tx1 -j5 -N1 "$1" | tr -d ' ')"
    [[ "$got" == "$2" ]] || { echo "ERROR: $1: ELF byte 5 = $got, want $2" >&2; exit 1; }
}

build_mips_family() { # $1 = mipsel|mips
    local arch="$1" triple="$1-unknown-linux-musl" var
    local cc="${HOME}/toolchains/${arch}-linux-muslsf-cross/bin/${arch}-linux-muslsf-gcc"
    [[ -x "$cc" ]] || { echo "ERROR: no compiler $cc" >&2; exit 1; }
    local shim="$TARGET_DIR/${arch}-unwind-shim"
    mkdir -p "$shim"
    ln -sf "$("$cc" -print-file-name=libgcc_eh.a)" "$shim/libunwind.a"
    var="$(echo "$triple" | tr 'a-z-' 'A-Z_')"
    env "CARGO_TARGET_${var}_LINKER=$cc" \
        "CARGO_TARGET_${var}_RUSTFLAGS=-C target-feature=+crt-static -C link-self-contained=no -L native=$shim" \
        cargo +nightly build -q --manifest-path "$MANIFEST" -Z build-std=std,panic_abort \
        --release --target "$triple" --bin awgm-core
    cp "$TARGET_DIR/$triple/release/awgm-core" "$OUT/awgm-core-$arch"
    if [[ "$arch" == mips ]]; then check_endian "$OUT/awgm-core-$arch" 02; else check_endian "$OUT/awgm-core-$arch" 01; fi
}

build_aarch64() {
    local triple=aarch64-unknown-linux-musl
    CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C linker=rust-lld -C linker-flavor=ld.lld -C target-feature=+crt-static" \
        cargo build -q --manifest-path "$MANIFEST" --release --target "$triple" --bin awgm-core
    cp "$TARGET_DIR/$triple/release/awgm-core" "$OUT/awgm-core-aarch64"
    check_endian "$OUT/awgm-core-aarch64" 01
}

case "${1:-all}" in
    mipsel|mips) build_mips_family "$1" ;;
    aarch64) build_aarch64 ;;
    all) build_mips_family mipsel; build_mips_family mips; build_aarch64 ;;
    *) echo "usage: $0 <mipsel|mips|aarch64|all>" >&2; exit 2 ;;
esac
ls -l "$OUT"
