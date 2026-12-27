# Раскладка и control пакета 3.0 (package.md B2, B3, B5): source. Стражей здесь нет — они в build-ipk.sh.

# ipk_tree <data> <control> <арх> <версия> <каталог бинарей> <awg> <ui> <catalog.json> <.ko…>
# Пути — константы ядра (module/disk.rs) и таблица B2. Размер после распаковки — в IPK_SIZE, а не в
# stdout: внутри $(…) bash снимает `set -e`, и отказ install остался бы незамеченным.
ipk_tree() {
    local data="$1" control="$2" arch="$3" version="$4" bins="$5" awg="$6" ui="$7" catalog="$8" src n
    local lib="$data/opt/lib/awg-manager"
    shift 8
    src="$(cd "$(dirname "${BASH_SOURCE[0]}")/../../entware" && pwd)"
    install -D -m755 "$bins/awgm-core" "$data/opt/bin/awgm-core"
    install -m755 "$bins/awgm-fetch" "$data/opt/bin/awgm-fetch"
    install -D -m755 "$awg" "$data/opt/sbin/awg"
    install -D -m755 "$src/files/etc/init.d/S99awg-manager" "$data/opt/etc/init.d/S99awg-manager"
    install -D -m644 "$catalog" "$lib/catalog.json"
    install -m755 "$src/files/lib/awg-manager/panel-terminal.sh" "$lib/panel-terminal.sh"
    mkdir -p "$lib/kmod" "$data/opt/share/awg-manager/ui" "$control"
    cp -- "$@" "$lib/kmod/"
    cp -rL --preserve=timestamps -- "$ui/." "$data/opt/share/awg-manager/ui/"

    # Installed-Size — в байтах: так его читает opkg.
    IPK_SIZE=0
    for n in $(find "$data" -type f -printf '%s\n'); do IPK_SIZE=$((IPK_SIZE + n)); done
    cat >"$control/control" <<CONTROL
Package: awg-manager
Version: $version
Depends: ip-full, wireguard-tools
Section: net
Architecture: $arch
Installed-Size: $IPK_SIZE
Maintainer: hoaxisr
Description: AmneziaWG tunnel manager with web interface
 AmneziaWG VPN tunnels and add-on components for Keenetic routers.
CONTROL
    : >"$control/conffiles"
    sed "s/@SIZE@/$IPK_SIZE/g" "$src/control/preinst" >"$control/preinst"
    sed "s/@VERSION@/$version/g" "$src/control/postinst" >"$control/postinst"
    cp "$src/control/prerm" "$control/"
    chmod 755 "$control/preinst" "$control/postinst" "$control/prerm"
}
