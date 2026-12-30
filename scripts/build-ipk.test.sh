#!/usr/bin/env bash
# Проверка build-ipk.sh на репозитории-заготовке с подставными ELF. Нужны GNU tar, jq, readelf.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/assert.sh"
. "$ROOT/scripts/lib/fake-elf.sh"
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-ipk-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" LC_ALL=C AWGM_VERSION='3.0.0~beta1+r5'
R="$T/repo" LOG="$T/log"

fail() { echo "FAIL: $*" >&2; [[ ! -s "$LOG" ]] || cat "$LOG" >&2; exit 1; }

mkdir -p "$R/scripts/lib" "$R/prebuilt/bin" "$R/prebuilt/kmod" "$T/qemu"
cp "$ROOT/scripts/"{build-ipk.sh,ipk-pack.sh,version.sh,rust-dev-gate.sh,rust-size-gate.sh} "$R/scripts/"
cp "$ROOT/scripts/lib/"{elf.sh,ipk-tree.sh,release-names.sh} "$R/scripts/lib/"
cp -r "$ROOT/entware" "$R/"
# qemu — заглушка: «версия бинаря» берётся из QEMU_SAYS. Настоящий qemu на подставном ELF не работает.
for a in mipsel mips aarch64; do
    printf '#!/bin/sh\necho "${QEMU_SAYS:-$AWGM_VERSION}"\n' >"$T/qemu/qemu-$a-static"
done
chmod 755 "$T/qemu"/*
export PATH="$T/qemu:$PATH"

fixture() { # $1 = arch; чистые входы
    rm -rf "$T/in" "$R/prebuilt/kmod"/*
    mkdir -p "$T/in/bins" "$T/in/ui/_app"
    fake_elf "$1" "$T/in/bins/awgm-core"
    fake_elf "$1" "$T/in/bins/awgm-fetch"
    local a
    for a in mipsel mips aarch64; do
        fake_elf "$a" "$R/prebuilt/kmod/amneziawg-$a.ko"
        # e_type ET_REL вместо ET_EXEC.
        printf "$([[ $a == mips ]] && echo '\0\x01' || echo '\x01\0')" |
            dd of="$R/prebuilt/kmod/amneziawg-$a.ko" bs=1 seek=16 conv=notrunc status=none
    done
    fake_elf mipsel "$R/prebuilt/bin/awg-mipsle"
    fake_elf mips "$R/prebuilt/bin/awg-mips"
    fake_elf aarch64 "$R/prebuilt/bin/awg-arm64"
    echo "{\"version\": \"$AWGM_VERSION\"}" >"$T/in/catalog.json"
    echo page >"$T/in/ui/index.html.gz"
    echo js >"$T/in/ui/_app/a.js"
    touch -d '2001-02-03 04:05:06 UTC' "$T/in/ui/_app/a.js"
}
build() { # $1 = arch IPK
    rm -rf "$T/out"
    bash "$R/scripts/build-ipk.sh" --arch "$1" --bins "$T/in/bins" --ui "$T/in/ui" --catalog "$T/in/catalog.json" --out "$T/out" >"$LOG" 2>&1
}
unpack() { # IPK из $T/out → $T/x/{data.tar.gz,control/}
    rm -rf "$T/x"
    mkdir -p "$T/x/control"
    tar -xzf "$T/out"/*.ipk -C "$T/x"
    tar -xzf "$T/x/control.tar.gz" -C "$T/x/control"
}
field() { sed -n "s/^$1: //p" "$T/x/control/control"; }

# Пути ядра — из его констант: разъехались с пакетом — красный.
PATHS="$ROOT/rust/crates/awgm-proto/src/package.rs" LEFT="$ROOT/rust/crates/awgm-core/src/run/leftovers.rs"
const() { sed -n "s/.*const $1: &str = \"\/*\(.*\)\";/\1/p" "$PATHS" "$LEFT"; }
# Список путей: элемент — строка или имя константы.
consts() {
    local i
    for i in $(sed -n "s/^pub const $1: .* = &\[\(.*\)\];/\1/p" "$LEFT" | tr -d ' "' | tr ',' ' '); do
        if [[ "$i" == /* ]]; then echo "${i#/}"; else const "$i"; fi
    done | sort
}
KMOD="$(const KMOD_DIR)" UI="$(const UI_DIR)" CATALOG="$(const CATALOG_FILE)"
[[ -n "$KMOD" && -n "$UI" && -n "$CATALOG" ]] || fail "нет констант путей в package.rs"
PACKAGE_FILES="$(consts PACKAGE_FILES)" PACKAGE_DIRS="$(consts PACKAGE_DIRS)"
[[ -n "$PACKAGE_FILES" && -n "$PACKAGE_DIRS" ]] || fail "нет списков пакета в leftovers.rs"

# layout_matches_b2: ровно эти файлы — ни Go-бинаря, ни хуков NDMS, ни модулей чужой архитектуры.
# Мутации: лишний install в build-ipk.sh; выбор .ko без сверки архитектуры → красный.
for arch in mipsel-3.4 mips-3.4 aarch64-3.10; do
    cpu="${arch%-*}"
    fixture "$cpu"
    build "$arch" || fail "сборка $arch"
    # Имя файла без `~`: GitHub переименовал бы вложение. Мутация: убрать замену → красный.
    eq "имя IPK" "$(ls "$T/out")" "awgm_3.0.0-beta1+r5_${arch}-kn.ipk"
    unpack
    # Мутация: убрать перенос ядра в конец в ipk-pack.sh → красный.
    eq "$arch: последним в data" "$(tar -tzf "$T/x/data.tar.gz" | tail -1)" ./opt/bin/awgm-core
    got="$(tar -tzf "$T/x/data.tar.gz" | grep -v '/$' | sed 's|^\./||' | sort)"
    eq "$arch: файлы" "$got" "$(sort <<LIST
opt/bin/awgm-core
opt/bin/awgm-fetch
opt/etc/init.d/S99awgm
$CATALOG
opt/lib/awgm/panel-terminal.sh
$KMOD/amneziawg-$cpu.ko
opt/sbin/awg
$UI/index.html.gz
$UI/_app/a.js
LIST
)"
    # При сломанном списке opkg файлы пакета удаляет `cleanup` — по своим спискам. Мутации: убрать файл
    # или каталог из leftovers.rs; лишний файл там же → красный.
    rest="$got"
    for d in $PACKAGE_DIRS; do
        grep -q "^$d/" <<<"$got" || fail "$arch: в пакете нет каталога $d из PACKAGE_DIRS"
        rest="$(grep -v "^$d/" <<<"$rest")"
    done
    eq "$arch: PACKAGE_FILES" "$PACKAGE_FILES" "$rest"
done
eq "версия ipk" "$(cat "$T/x/debian-binary")" 2.0

# control_fields. Мутации: другое имя; без Conflicts; версия с заменой `~`; лишняя зависимость → красный.
eq "Package" "$(field Package)" "$(const NAME)"
# Без него opkg снял бы файлы 2.x из-под работающего демона.
eq "Conflicts" "$(field Conflicts)" awg-manager
eq "Version" "$(field Version)" '3.0.0~beta1+r5'
eq "Depends" "$(field Depends)" 'ip-full, wireguard-tools, iptables'
eq "Architecture" "$(field Architecture)" aarch64-3.10
eq "Installed-Size" "$(field Installed-Size)" "$(tar -tvzf "$T/x/data.tar.gz" | awk '/^-/{s += $3} END {print s}')"
eq "conffiles" "$(stat -c %s "$T/x/control/conffiles")" 0
grep -qx "SIZE=$(field Installed-Size)" "$T/x/control/preinst" || fail "preinst: @SIZE@ не подставлен"
grep -q "^VERSION=3.0.0~beta1+r5 " "$T/x/control/postinst" || fail "postinst: @VERSION@ не подставлен"
eq "права control" "$(tar -tvzf "$T/x/control.tar.gz" | awk '{print $1, $2, $6}' | sort -k3 | tr '\n' ' ')" \
    "-rw-r--r-- 0/0 conffiles -rw-r--r-- 0/0 control -rwxr-xr-x 0/0 postinst -rwxr-xr-x 0/0 postrm -rwxr-xr-x 0/0 preinst -rwxr-xr-x 0/0 prerm "

# ui_mtime_kept. Мутации: `--mtime=@0` в ipk-pack.sh; cp без --preserve=timestamps → красный.
eq "время файла ui" "$(tar -tvzf "$T/x/data.tar.gz" --full-time --utc | awk -v f="./$UI/_app/a.js" '$6 == f {print $4, $5}')" \
    "2001-02-03 04:05:06"
eq "рабочие каталоги" "$(ls -A "$HOME/.cache")" ""

# Стражи: каждый на своём входе, IPK не создан. Мутация: снять проверку → принято, красный.
gate() { # $1 = имя, $2 = образец отказа, $3 = arch IPK, дальше — порча входа
    local name="$1" want="$2" arch="$3"
    shift 3
    fixture "${arch%-*}"
    "$@"
    if build "$arch"; then fail "$name: принято"; fi
    grep -q -- "$want" "$LOG" || fail "$name: нет '$want'"
    [[ ! -e "$T/out" ]] || fail "$name: остался --out"
}
M=mipsel-3.4
for f in "$T/in/bins/awgm-core" "$T/in/bins/awgm-fetch" "$R/prebuilt/bin/awg-mipsle"; do
    gate "gate_wrong_arch ${f##*/}" "${f##*/}: not an ELF for mipsel" $M fake_elf mips "$f"
    gate "gate_dynamic_binary ${f##*/}" "${f##*/}: dynamic binary" $M fake_elf mipsel "$f" dynamic
done
append() { echo "$2" >>"$1"; }
gate "gate_dev_marker core" 'awgm-core: dev build' $M append "$T/in/bins/awgm-core" AWGM-DEV-UNSIGNED-MODULES
gate "gate_dev_marker fetch" 'awgm-fetch: dev build' $M append "$T/in/bins/awgm-fetch" AWGM-DEV-UNSIGNED-MODULES
gate "gate_size" 'awgm-core: 5242881 bytes' $M truncate -s 5242881 "$T/in/bins/awgm-core"
gate "gate_catalog_version" 'catalog.json: version 3.0.0, build is' $M \
    bash -c 'echo "{\"version\": \"3.0.0\"}" >"$1"' _ "$T/in/catalog.json"
gate "gate_binary_version" 'is version 9.9.9, build is' $M export QEMU_SAYS=9.9.9
unset QEMU_SAYS
# Без qemu в CI — отказ; настоящий qemu машины прячется подменой `command`, переданной дочернему bash.
no_qemu() {
    command() { if [[ "$*" == "-v qemu-"* ]]; then return 1; fi; builtin command "$@"; }
    export -f command
    export CI=1
}
gate "gate_no_qemu_ci" 'no qemu-mipsel' $M no_qemu
unset CI
build $M || fail "без qemu вне CI — сборка проходит"
unset -f command
gate "gate_no_ui" 'no index.html' $M rm "$T/in/ui/index.html.gz"
gate "gate_no_kmod" 'no kernel modules for mipsel' $M rm "$R/prebuilt/kmod/amneziawg-mipsel.ko"
# Не ET_REL (обычный бинарь под именем модуля) и не ELF.
gate "gate_ko_exec" 'not a kernel module' $M fake_elf mipsel "$R/prebuilt/kmod/amneziawg-x.ko"
gate "gate_ko_garbage" 'not a kernel module' $M append "$R/prebuilt/kmod/amneziawg-x.ko" junk

echo "build-ipk: ok"
