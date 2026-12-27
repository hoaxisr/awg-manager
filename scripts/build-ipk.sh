#!/usr/bin/env bash
# IPK ядра 3.0 (package.md B2–B5, B39) из готовых частей:
#   build-ipk.sh --arch <mipsel-3.4|mips-3.4|aarch64-3.10> --bins <build/rust/арх> --ui <frontend/build>
#                --catalog <catalog.json> --out <каталог>
# Ничего не собирает: --bins — build-rust.sh, --ui — build-frontend.sh, --catalog — `awgm-devkit catalog`.
# Версия — scripts/version.sh, она же должна быть у бинарей и каталога. Все стражи — до упаковки.
# Нужны GNU tar, jq, readelf; qemu-<арх>-static, если есть, проверяет `awgm-core --version`.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/elf.sh"

usage() {
    echo "usage: $0 --arch <mipsel-3.4|mips-3.4|aarch64-3.10> --bins <dir> --ui <dir> --catalog <file> --out <dir>" >&2
    exit 2
}
die() { echo "ERROR: $*" >&2; exit 1; }

arch='' bins='' ui='' catalog='' out=''
while (( $# )); do
    case "$1" in
        --arch|--bins|--ui|--catalog|--out) (( $# >= 2 )) || usage; declare "${1#--}=$2"; shift 2 ;;
        *) usage ;;
    esac
done
[[ -n "$bins" && -n "$ui" && -n "$catalog" && -n "$out" ]] || usage
case "$arch" in
    mipsel-3.4) cpu=mipsel awg="$ROOT/prebuilt/bin/awg-mipsle" ;;
    mips-3.4) cpu=mips awg="$ROOT/prebuilt/bin/awg-mips" ;;
    aarch64-3.10) cpu=aarch64 awg="$ROOT/prebuilt/bin/awg-arm64" ;;
    *) usage ;;
esac
version="$(bash "$ROOT/scripts/version.sh")"

for f in "$bins/awgm-core" "$bins/awgm-fetch" "$awg"; do
    elf_check "$f" "$cpu" || exit 1
    elf_static "$f" || exit 1
done
"$ROOT/scripts/rust-dev-gate.sh" "$bins/awgm-core"
"$ROOT/scripts/rust-dev-gate.sh" "$bins/awgm-fetch"
[[ "$cpu" != mipsel ]] || "$ROOT/scripts/rust-size-gate.sh" "$bins/awgm-core"
got="$(jq -r .version "$catalog")"
[[ "$got" == "$version" ]] || die "$catalog: version $got, build is $version"
[[ -f "$ui/index.html" || -f "$ui/index.html.gz" ]] || die "$ui: no index.html(.gz)"
if command -v "qemu-$cpu-static" >/dev/null; then
    got="$("qemu-$cpu-static" "$bins/awgm-core" --version)" || die "$bins/awgm-core --version failed under qemu"
    [[ "$got" == "$version" ]] || die "$bins/awgm-core is version $got, build is $version"
fi
# Модули ядра своей архитектуры — по ELF, а не по списку имён (группы — kmod_table.rs).
kmods=()
for ko in "$ROOT"/prebuilt/kmod/*.ko; do
    own=''
    for a in mipsel mips aarch64; do
        if elf_ko_check "$ko" "$a" 2>/dev/null; then own="$a"; fi
    done
    [[ -n "$own" ]] || die "$ko: not a kernel module of any package arch"
    [[ "$own" != "$cpu" ]] || kmods+=("$ko")
done
(( ${#kmods[@]} )) || die "no kernel modules for $cpu in prebuilt/kmod"

mkdir -p "$HOME/.cache"
work="$(mktemp -d "$HOME/.cache/awgm-ipk-tree.XXXXXX")"
trap 'rm -rf "$work"' EXIT
data="$work/data" control="$work/control" lib="$work/data/opt/lib/awg-manager"
# Пути — константы ядра (module/disk.rs) и таблица B2.
install -D -m755 "$bins/awgm-core" "$data/opt/bin/awgm-core"
install -m755 "$bins/awgm-fetch" "$data/opt/bin/awgm-fetch"
install -D -m755 "$awg" "$data/opt/sbin/awg"
install -D -m755 "$ROOT/entware/files/etc/init.d/S99awg-manager" "$data/opt/etc/init.d/S99awg-manager"
install -D -m644 "$catalog" "$lib/catalog.json"
install -m755 "$ROOT/entware/files/lib/awg-manager/panel-terminal.sh" "$lib/panel-terminal.sh"
mkdir -p "$lib/kmod" "$data/opt/share/awg-manager/ui" "$control"
cp -- "${kmods[@]}" "$lib/kmod/"
cp -rL --preserve=timestamps -- "$ui/." "$data/opt/share/awg-manager/ui/"

# Installed-Size — в байтах: так его читает opkg.
size=0
for n in $(find "$data" -type f -printf '%s\n'); do size=$((size + n)); done
cat >"$control/control" <<CONTROL
Package: awg-manager
Version: $version
Depends: ip-full, wireguard-tools
Section: net
Architecture: $arch
Installed-Size: $size
Maintainer: hoaxisr
Description: AmneziaWG tunnel manager with web interface
 AmneziaWG VPN tunnels and add-on components for Keenetic routers.
CONTROL
: >"$control/conffiles"
sed "s/@SIZE@/$size/g" "$ROOT/entware/control/preinst" >"$control/preinst"
cp "$ROOT/entware/control/postinst" "$ROOT/entware/control/prerm" "$control/"
chmod 755 "$control/preinst" "$control/postinst" "$control/prerm"

# `~` в имени вложения GitHub переименовывает; в control версия остаётся как есть.
ipk="$out/awg-manager_${version//\~/-}_${arch}-kn.ipk"
"$ROOT/scripts/ipk-pack.sh" "$data" "$control" "$ipk"
echo "$ipk: $(stat -c %s "$ipk") bytes, installed $size"
