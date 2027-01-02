#!/usr/bin/env bash
# Сборка Rust-бинарей под роутеры: build-rust.sh <mipsel|mips|aarch64|all> [компонент|core]
# С компонентом (его отдельный выпуск) — только он и его исполнители, без ядра и соседей; с core (выпуск ядра) —
# только awgm-core и awgm-fetch.
# Результат: build/rust/<arch>/<bin> для awgm-core, awgm-fetch и модулей (MODS); исполнители модулей —
# в bin/, тексты их лицензий — в licenses/<модуль>/ (install_executors).
# Рецепт — как в ibbur (scripts/build-keenetic.sh): musl, статика; mips/mipsel
# без готового std (tier 3) — nightly -Z build-std, unwind из libgcc_eh.a.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/elf.sh"
MANIFEST="$ROOT/rust/Cargo.toml"
TARGET_DIR="$ROOT/rust/target"
OUT="$ROOT/build/rust"
BINS=(awgm-core awgm-fetch)
# Список компонентов: по нему сборка без компонента (и проверка PR) и package-component.test.sh.
MODS=(awgm-mod-autolist awgm-mod-awgserver awgm-mod-backup awgm-mod-connections awgm-mod-firc awgm-mod-freevpn awgm-mod-phobos awgm-mod-policies awgm-mod-shoes awgm-mod-terminal)
if [[ "${2:-}" == core ]]; then
    MODS=()
elif [[ -n "${2:-}" ]]; then
    [[ " ${MODS[*]} " == *" awgm-mod-$2 "* ]] || { echo "ERROR: $2: not a release component (MODS)" >&2; exit 2; }
    BINS=() MODS=("awgm-mod-$2")
fi
# Пакеты, а не `--bin`: с одними `--bin` выбраны все члены workspace, и features их
# зависимостей (axum и др. у модулей и devkit) объединяются с ядром. Имя пакета = имя бинаря.
# `--features` не передаётся: dev-сборка отсюда не выходит.
PKGS=("${BINS[@]/#/--package=}")
# Модули — отдельным вызовом cargo, после ядра: в одном features их зависимостей (axum/ws) достались
# бы ядру.
MOD_PKGS=("${MODS[@]/#/--package=}")
# -Z build-std ломается между nightly: дата закреплена.
NIGHTLY="${NIGHTLY:-nightly-2026-12-10}"
# aarch64 — тем же выпуском, что проверки в ci.yml: собранное и проверенное не расходятся.
STABLE="${STABLE:-1.96.0}"
# Флаги размера для mips/mipsel (build-std). `panic = "abort"` в профиле: таблицы
# раскрутки (force-unwind-tables) и backtrace в std нужны лишь символизированному стеку
# при панике; сообщение паники и место (file:line) остаются. SHA-2 — компактный: развёрнутый
# больше и на MT7621 втрое медленнее (замер 24.12: 107 против 358 мс на `$6$`).
MIPS_BUILD_STD=(-Z build-std=std,panic_abort -Z build-std-features=)
# В сообщениях паник пути исходников крейтов: без замены в бинарь попал бы домашний каталог сборщика.
REMAP_RUSTFLAGS="--remap-path-prefix=$HOME/.cargo/registry/src=crates --remap-path-prefix=$HOME/.rustup/toolchains=rust --remap-path-prefix=$ROOT=awgm"
# Адрес кода постоянный: с плавающим каждое обращение к данным и функции идёт через таблицу адресов, и ядро
# mipsel на 22 % больше (замер 01.01.2027: 5 598 936 против 4 582 180). Куча, стек и mmap рандомизируются как прежде.
MIPS_SIZE_RUSTFLAGS="-C relocation-model=static -C force-unwind-tables=no --cfg sha2_backend_soft=\"compact\""

AWGM_VERSION="$(bash "$ROOT/scripts/version.sh")"
export AWGM_VERSION

need_toolchain() { # $1 = toolchain, $2 = target or "rust-src"
    rustup "+$1" component list --installed 2>/dev/null | grep -q "^$2" ||
        rustup "+$1" target list --installed 2>/dev/null | grep -qx "$2" ||
        { echo "ERROR: toolchain $1 lacks $2 (rustup toolchain install $1 --component rust-src / rustup target add)" >&2; exit 1; }
}

# Проверяем ДО копирования, чтобы негодный файл не попал в build/rust; там же гейт dev.
install_bin() { # $1 = built file, $2 = dest, $3 = arch
    elf_check "$1" "$3"
    elf_static "$1"
    "$ROOT/scripts/rust-dev-gate.sh" "$1"
    ! grep -aqF "$HOME/" "$1" || { echo "ERROR: $1: build host path ($HOME) inside" >&2; exit 1; }
    install -D -m755 "$1" "$2"
}

# Исполнители не собираются здесь: warpscout — `make -C c-core/warpscout cross`, shoes — из его выпуска.
install_executors() { # $1 = arch, $2 = arch in warpscout file names
    if [[ " ${MODS[*]} " == *" awgm-mod-freevpn "* ]]; then
        local warpscout="$ROOT/c-core/warpscout"
        local built="$warpscout/out/awgm-warpscout-$2"
        [[ -f "$built" ]] || { echo "ERROR: no $built: make -C c-core/warpscout cross" >&2; exit 1; }
        install_bin "$built" "$OUT/$1/bin/awgm-warpscout" "$1"
        install -D -m644 "$warpscout/vendor/MONOCYPHER-LICENCE.md" "$OUT/$1/licenses/freevpn/MONOCYPHER-LICENCE.md"
        # Из неё перенесён signature.rs модуля.
        install -m644 "$ROOT/rust/crates/awgm-mod-freevpn/PAYLOADGEN-LICENSE" "$OUT/$1/licenses/freevpn/PAYLOADGEN-LICENSE"
    fi
    [[ " ${MODS[*]} " != *" awgm-mod-shoes "* ]] || "$ROOT/scripts/fetch-shoes.sh" "$1" "$OUT/$1"
}

build_mips_family() { # $1 = mipsel|mips
    local arch="$1" triple="$1-unknown-linux-musl" var c_arch=mipsle bin
    [[ "$arch" == mips ]] && c_arch=mips
    local cc="${HOME}/toolchains/${arch}-linux-muslsf-cross/bin/${arch}-linux-muslsf-gcc"
    [[ -x "$cc" ]] || { echo "ERROR: no compiler $cc" >&2; exit 1; }
    need_toolchain "$NIGHTLY" rust-src
    local shim="$TARGET_DIR/${arch}-unwind-shim"
    mkdir -p "$shim"
    ln -sf "$("$cc" -print-file-name=libgcc_eh.a)" "$shim/libunwind.a"
    var="$(echo "$triple" | tr 'a-z-' 'A-Z_')"
    local build=(env "CARGO_TARGET_${var}_LINKER=$cc"
        "CARGO_TARGET_${var}_RUSTFLAGS=-C target-feature=+crt-static -C link-self-contained=no -L native=$shim $MIPS_SIZE_RUSTFLAGS $REMAP_RUSTFLAGS"
        cargo "+$NIGHTLY" build -q --locked --manifest-path "$MANIFEST" "${MIPS_BUILD_STD[@]}"
        --release --target "$triple")
    (( ${#BINS[@]} == 0 )) || "${build[@]}" "${PKGS[@]}"
    (( ${#MODS[@]} == 0 )) || "${build[@]}" "${MOD_PKGS[@]}"
    for bin in "${BINS[@]}" "${MODS[@]}"; do
        install_bin "$TARGET_DIR/$triple/release/$bin" "$OUT/$arch/$bin" "$arch"
    done
    install_executors "$arch" "$c_arch"
}

build_aarch64() {
    local triple=aarch64-unknown-linux-musl bin
    need_toolchain "$STABLE" "$triple"
    local build=(env CARGO_TARGET_AARCH64_UNKNOWN_LINUX_MUSL_RUSTFLAGS="-C linker=rust-lld -C linker-flavor=ld.lld -C target-feature=+crt-static $REMAP_RUSTFLAGS"
        cargo "+$STABLE" build -q --locked --manifest-path "$MANIFEST" --release --target "$triple")
    (( ${#BINS[@]} == 0 )) || "${build[@]}" "${PKGS[@]}"
    (( ${#MODS[@]} == 0 )) || "${build[@]}" "${MOD_PKGS[@]}"
    for bin in "${BINS[@]}" "${MODS[@]}"; do
        install_bin "$TARGET_DIR/$triple/release/$bin" "$OUT/aarch64/$bin" aarch64
    done
    install_executors aarch64 arm64
}

case "${1:-all}" in
    mipsel|mips) build_mips_family "$1" ;;
    aarch64) build_aarch64 ;;
    all) build_mips_family mipsel; build_mips_family mips; build_aarch64 ;;
    *) echo "usage: $0 <mipsel|mips|aarch64|all> [component|core]" >&2; exit 2 ;;
esac
ls -l "$OUT"/*/
if [[ -f "$OUT/mipsel/awgm-core" ]]; then
    "$ROOT/scripts/rust-size-gate.sh" "$OUT/mipsel/awgm-core"
fi
