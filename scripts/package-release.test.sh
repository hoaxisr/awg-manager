#!/usr/bin/env bash
# Проверка package-release.sh и verify-release.sh на репозитории-заготовке с подставными ELF. Нужны GNU tar, jq,
# readelf. Архивы компонентов — package-component.test.sh.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/assert.sh"
. "$ROOT/scripts/lib/fake-elf.sh"
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-assets-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" LC_ALL=C AWGM_VERSION='3.0.0~beta1'
R="$T/repo" LOG="$T/log"

mkdir -p "$R/scripts/lib" "$R/prebuilt/bin" "$R/prebuilt/kmod" "$R/frontend/build" "$T/qemu"
cp "$ROOT/scripts/"{package-release.sh,verify-release.sh,build-ipk.sh,ipk-pack.sh,install.sh,version.sh,rust-dev-gate.sh,rust-size-gate.sh} "$R/scripts/"
cp "$ROOT/scripts/lib/"{elf.sh,ipk-tree.sh,release-names.sh,verify-archives.sh} "$R/scripts/lib/"
cp -r "$ROOT/entware" "$R/"
echo notes >"$R/CHANGELOG.md"
echo page >"$R/frontend/build/index.html.gz"
for a in mipsel mips aarch64; do
    printf '#!/bin/sh\necho "$AWGM_VERSION"\n' >"$T/qemu/qemu-$a-static"
    mkdir -p "$T/rust/$a"
    # Компонент в каталоге сборки выпуску ядра не мешает и во вложения не идёт.
    for f in awgm-core awgm-fetch awgm-mod-firc; do fake_elf "$a" "$T/rust/$a/$f"; done
    fake_elf "$a" "$R/prebuilt/kmod/amneziawg-$a.ko"
    printf "$([[ $a == mips ]] && echo '\0\x01' || echo '\x01\0')" |
        dd of="$R/prebuilt/kmod/amneziawg-$a.ko" bs=1 seek=16 conv=notrunc status=none
done
chmod 755 "$T/qemu"/*
export PATH="$T/qemu:$PATH"
fake_elf mipsel "$R/prebuilt/bin/awg-mipsle"
fake_elf mips "$R/prebuilt/bin/awg-mips"
fake_elf aarch64 "$R/prebuilt/bin/awg-arm64"

package() { bash "$R/scripts/package-release.sh" --rust "$T/rust" --out "$1" >"$LOG" 2>&1; }
D="$T/dist"
package "$D" || { cat "$LOG" >&2; fail "сборка вложений"; exit 1; }

# Ровно эти имена: по ним сервер забирает выпуск. Мутации: `~` в имени IPK; архивы или каталог во вложениях → красный.
eq "вложения" "$(ls "$D" | tr '\n' ' ')" "$(printf '%s\n' CHANGELOG.md SHA256SUMS VERSION install.sh \
    awgm_3.0.0-beta1_{mipsel-3.4,mips-3.4,aarch64-3.10}-kn.ipk | sort | tr '\n' ' ')"
eq "VERSION" "$(cat "$D/VERSION")" "$AWGM_VERSION"
cmp "$D/install.sh" "$ROOT/scripts/install.sh" || fail "install.sh не тот"

# Сверка: порча любого вложения — отказ. Мутации: снять сверку VERSION, списка файлов, SHA256SUMS по очереди → красный.
refused() { # $1 = имя, $2 = образец отказа, дальше — порча копии в $T/v
    local what="$1" want="$2"
    shift 2
    rm -rf "$T/v"
    cp -r "$D" "$T/v"
    (cd "$T/v" && "$@")
    if bash "$R/scripts/verify-release.sh" "$T/v" "$AWGM_VERSION" >"$LOG" 2>&1; then fail "$what: принято"; fi
    grep -q -- "$want" "$LOG" || fail "$what: нет '$want' в: $(cat "$LOG")"
}
resum() { sha256sum -- $(ls | grep -vx SHA256SUMS) >"$T/sums" && cp "$T/sums" SHA256SUMS; }
extra() { echo x >"$1"; resum; }
refused "лишний файл" 'files differ.*hello-mips' extra hello-mips.tar.zst
refused "имя с ~" 'files differ' extra 'awgm_3.0.0~beta1_mips-3.4-kn.ipk'
refused "нет IPK" 'files differ.*aarch64-3.10' bash -c 'rm *aarch64-3.10-kn.ipk'
refused "нет install.sh" 'files differ.*install.sh' bash -c 'rm install.sh'
refused "IPK после суммы" 'SHA256SUMS differs' bash -c 'echo x >>*mips-3.4-kn.ipk'
refused "не в SHA256SUMS" 'does not name every file' sed -i '/CHANGELOG/d' SHA256SUMS
refused "чужой VERSION" 'VERSION: not' extra VERSION
if bash "$R/scripts/verify-release.sh" "$D" 3.0.0 >"$LOG" 2>&1; then fail "чужая версия принята"; fi

# Существующий каталог не дополняется.
if package "$D"; then fail "повтор в тот же --out принят"; fi
has "$(cat "$LOG")" "$D already exists" "повтор в тот же --out"

[[ "$BAD" == 0 ]] && echo "package-release: ok"
