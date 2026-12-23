#!/bin/sh
# Проверка `prerm remove` (не для CI — нужны user namespaces): entware/control/prerm
# в своих пространствах имён — поверх /opt подложен временный каталог, /tmp пустой,
# чужих процессов не видно. Код 1 — красный: отличия перечислены, 0 — зелёный.
set -u
REPO=${1:-$(cd "$(dirname "$0")/../.." && pwd)}
mkdir -p "$HOME/.cache"
T=$(mktemp -d "$HOME/.cache/awgm-prerm.XXXXXX") || exit 1
trap 'rm -rf "$T"' EXIT
FAKE="$T/opt"
rc=0

# Файлы пакета (scripts/build-ipk.sh).
PKG="/bin/awg-manager /bin/awgm-xhttpd /bin/awgm-fpc
/sbin/awg /sbin/awgm-xhttpd /sbin/awgm-fpc /sbin/awgm-warpscout
/etc/init.d/S99awg-manager /lib/awg-manager/panel-terminal.sh
/etc/awg-manager/modules/awg_proxy.ko /etc/awg-manager/modules/awg_proxy-en7512.ko
/etc/awg-manager/modules/awgm_relay.ko /etc/awg-manager/modules/awgm_relay-en7512.ko
/etc/awg-manager/modules/bundled/amneziawg-mt7621.ko /etc/awg-manager/modules/bundled/version
/etc/ndm/iflayerchanged.d/50-awg-manager.sh /etc/ndm/ifcreated.d/50-awg-manager.sh
/etc/ndm/ifdestroyed.d/50-awg-manager.sh /etc/ndm/ifipchanged.d/50-awg-manager.sh"
# Следы работы: снимаются при любом удалении (#854).
TRACES="/etc/ndm/netfilter.d/50-awgm-tproxy.sh /etc/ndm/netfilter.d/51-awgm-tunnel-fw.sh
/etc/ndm/netfilter.d/52-awgm-policytun-dns.sh /etc/ndm/netfilter.d/53-awgm-tproxy6.sh
/etc/ndm/netfilter.d/62-awgm-listen-ports.sh /etc/awg-manager/tunnel-fw.list
/tmp/awg-manager-upgrade.log /tmp/awg-manager-stderr.log /tmp/awg-manager_9.9.9_mipsel-3.4-kn.ipk
/var/run/awg-manager/x /var/lock/awg-manager/x"
# Чужое и данные: остаются всегда.
KEEP="/etc/awg-manager/settings.json /etc/awg-manager/tunnels/t1.json /etc/awg-manager/modules/amneziawg.ko
/bin/busybox /etc/init.d/S99other /etc/ndm/ifcreated.d/50-other.sh /lib/awg-manager/modules/terminal/x"

run() { # $1 = список opkg: full | empty | short | none; $2 = заглушка проверки терминала: 0 | 1
    rm -rf "$FAKE"
    for p in $PKG $TRACES $KEEP; do
        mkdir -p "$FAKE${p%/*}"
        : > "$FAKE$p"
    done
    echo "awgm_from_panel_terminal() { return $2; }" > "$FAKE/lib/awg-manager/panel-terminal.sh"
    mkdir -p "$FAKE/lib/opkg/info"
    LIST="$FAKE/lib/opkg/info/awg-manager.list"
    case "$1" in
        full) printf '/opt%s\n' $PKG > "$LIST" ;;
        empty) : > "$LIST" ;;
        short) printf '/opt%s\n' $PKG | head -n 3 > "$LIST" ;;
    esac
    unshare -Urmpf --mount-proc sh -c '
        mount --bind "$1" /opt && mount -t tmpfs tmpfs /tmp || exit 99
        exec sh "$2" remove' sh "$FAKE" "$REPO/entware/control/prerm" > "$T/out" 2>&1
    code=$?
}
left() { for p in $2; do [ -e "$FAKE$p" ] || { echo "$1: удалён $p"; rc=1; }; done; }
gone() { for p in $2; do [ ! -e "$FAKE$p" ] || { echo "$1: остался $p"; rc=1; }; done; }
code() { [ "$code" = "$2" ] || { echo "$1: код $code, нужно $2"; cat "$T/out"; rc=1; }; }

run full 1
code "полный список" 0
gone "полный список" "$TRACES"
left "полный список (файлы снимет opkg)" "$PKG"
left "полный список" "$KEEP"

for l in empty short none; do
    run $l 1
    code "список $l" 0
    gone "список $l" "$TRACES $PKG"
    left "список $l" "$KEEP"
done

run full 0
code "из терминала панели" 1
grep -q "из терминала панели" "$T/out" || { echo "из терминала панели: нет текста отказа"; rc=1; }
left "из терминала панели" "$PKG $TRACES $KEEP"

[ $rc = 0 ] && echo ok
exit $rc
