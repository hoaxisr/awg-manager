#!/usr/bin/env bash
# Проверка ci-build-rust.sh: что ставится и чем собирается, на заглушках rustup, docker, make, curl.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/assert.sh"
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-ci-rust-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" LC_ALL=C CALLS="$T/calls"
R="$T/repo" LOG="$T/log"
mkdir -p "$R/scripts/lib" "$R/c-core/warpscout" "$T/bin" "$T/image/bin" "$T/zig/zig-linux-x86_64-0.13.0"
cp "$ROOT/scripts/ci-build-rust.sh" "$R/scripts/"
cp "$ROOT/scripts/lib/fetch-pinned.sh" "$R/scripts/lib/"
# Настоящие строки закрепления версий, остальной build-rust.sh — заглушка.
{
    grep -E '^(NIGHTLY|STABLE)=' "$ROOT/scripts/build-rust.sh"
    echo 'echo "build-rust $1" >>"$CALLS"; mkdir -p "$(dirname "$0")/../build/rust/$1"; echo x >"$(dirname "$0")/../build/rust/$1/awgm-core"; chmod 755 "$(dirname "$0")/../build/rust/$1/awgm-core"'
} >"$R/scripts/build-rust.sh"
nightly="$(sed -n 's/^NIGHTLY="${NIGHTLY:-\(.*\)}"$/\1/p' "$ROOT/scripts/build-rust.sh")"
# Версия сборки — та же, что у проверок.
stable="$(sed -n 's/.*rustup toolchain install \([0-9.]*\) --profile minimal --component clippy$/\1/p' "$ROOT/.github/workflows/ci.yml" | sort -u)"
[[ -n "$stable" ]] || fail "ci.yml: версия Rust не найдена"
echo gcc >"$T/image/bin/gcc"
echo zig >"$T/zig/zig-linux-x86_64-0.13.0/zig"
tar -cJf "$T/zig.tar.xz" -C "$T/zig" zig-linux-x86_64-0.13.0
echo "$(sha256sum <"$T/zig.tar.xz" | cut -d' ' -f1)  zig-linux-x86_64-0.13.0.tar.xz" >"$R/scripts/zig.SHA256SUMS"
for c in rustup docker make curl; do
    cat >"$T/bin/$c" <<SH
#!/bin/sh
echo "$c \$*" >>"\$CALLS"
case "$c \$1" in
    'docker create') echo cid ;;
    'docker export') tar -cf - -C "$T/image" . ;;
    'curl -fsSL') cp "$T/zig.tar.xz" "\$3" ;;
esac
SH
    chmod 755 "$T/bin/$c"
done
run() { : >"$CALLS"; rm -rf "$R/build"; PATH="$T/bin:$PATH" bash "$R/scripts/ci-build-rust.sh" "$@" >"$LOG" 2>&1; }

for pair in mipsel:mipsle mips:mips; do
    arch="${pair%:*}"
    run "$arch" "$T/out" || fail "$arch: $(cat "$LOG")"
    c="$(cat "$CALLS")"
    has "$c" "rustup toolchain install $nightly --profile minimal --component rust-src" "$arch: nightly"
    # Образ — по дайджесту, не по тегу. Мутация: `muslcc/x86_64:$arch-linux-muslsf` → красный.
    grep -q "^docker create muslcc/x86_64@sha256:[0-9a-f]\{64\} " "$CALLS" || fail "$arch: образ не по дайджесту"
    eq "$arch: компилятор" "$(cat "$HOME/toolchains/$arch-linux-muslsf-cross/bin/$arch-linux-muslsf-gcc")" gcc
    has "$c" "make -B -C $R/c-core/warpscout out/awgm-warpscout-${pair#*:} ZIG=$R/build/zig/zig-linux-x86_64-0.13.0/zig" "$arch: warpscout"
    eq "$arch: порядок" "$(awk '$1 == "make" || $1 == "build-rust" {print $1}' "$CALLS" | tr '\n' ' ')" "make build-rust "
    # Бит исполнения переживает артефакт только в tar.
    has "$(tar -tvf "$T/out/rust-$arch.tar")" "-rwxr-xr-x" "$arch: права в tar"
done
eq "дайджесты разные" "$(grep -o 'sha256:[0-9a-f]*' "$R/scripts/ci-build-rust.sh" | sort -u | wc -l)" 2
run aarch64 "$T/out" || fail "aarch64: $(cat "$LOG")"
has "$(cat "$CALLS")" "rustup toolchain install $stable --profile minimal --target aarch64-unknown-linux-musl" "aarch64"
has "$(cat "$CALLS")" "out/awgm-warpscout-arm64" "aarch64: warpscout"
grep -q '^docker' "$CALLS" && fail "aarch64: docker не нужен"

# Закрепление nightly переписали — отказ, а не сборка неизвестно чем.
sed -i 's/^NIGHTLY=.*/NIGHTLY=nightly/' "$R/scripts/build-rust.sh"
if run mipsel "$T/out"; then fail "без даты nightly принято"; fi
has "$(cat "$LOG")" 'no NIGHTLY pin' "без даты"
eq "без даты: вызовы" "$(cat "$CALLS")" ""
sed -i 's/^STABLE=.*/STABLE=stable/' "$R/scripts/build-rust.sh"
if run aarch64 "$T/out"; then fail "незакреплённый stable принят"; fi
has "$(cat "$LOG")" 'no STABLE pin' "без версии"
eq "без версии: вызовы" "$(cat "$CALLS")" ""

[[ "$BAD" == 0 ]] && echo "ci-build-rust: ok"
