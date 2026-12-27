#!/usr/bin/env bash
# Корень Entware mipsel с настоящим opkg для проверок пакета: opkg-root.sh <новый каталог>
# Пакеты — по суммам из entware-opkg.SHA256SUMS (каталог archive/ старые версии не удаляет), скачанное
# лежит в build/entware. Запуск внутри корня — scripts/lib/opkg-box.sh; источник пакетов — /repo.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/fetch-pinned.sh"
(( $# == 1 )) || { echo "usage: $0 <dir>" >&2; exit 2; }
sums="$ROOT/scripts/entware-opkg.SHA256SUMS" cache="$ROOT/build/entware" r="$1"
mkdir "$r"
while read -r _ name; do
    fetch_pinned "$cache/$name" "$sums" https://bin.entware.net/mipselsf-k3.4/archive || exit 1
    tar -xzOf "$cache/$name" ./data.tar.gz | tar -xz --no-same-owner -C "$r"
done <"$sums"

mkdir -p "$r"/{bin,etc,var,repo} "$r"/opt/{tmp,lib/opkg,var/opkg-lists}
# Прошивочного /bin здесь нет: команды и /bin/sh — busybox из Entware.
while read -r applet; do
    ln -s /opt/bin/busybox "$r/bin/${applet##*/}"
done <"$r/opt/share/busybox_applets.lst.dist"
# Как opkg.conf установщика Entware, источник — свой.
cat >"$r/opt/etc/opkg.conf" <<'CONF'
src/gz awgm file:///repo
dest root /
lists_dir ext /opt/var/opkg-lists
arch all 100
arch mipsel-3x 150
arch mipsel-3.4 160
CONF
# Вместо syslog: строки logger — в общую запись вызовов.
rm "$r/bin/logger"
printf '#!/bin/sh\necho "logger $*" >>"$CALLS"\n' >"$r/bin/logger"
chmod 755 "$r/bin/logger"
: >"$r/.awgm-opkg-root"
