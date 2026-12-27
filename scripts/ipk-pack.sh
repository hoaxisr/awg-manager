#!/usr/bin/env bash
# Сборка IPK из готовых деревьев: ipk-pack.sh <дерево data> <каталог control> <выход.ipk>
# Три tar ustar, владелец 0. Время файлов не трогается: из него складывается ETag панели (B4).
# Ядро в data — последним: на обрыве распаковки его версия у postinst не сойдётся.
set -euo pipefail
(( $# == 3 )) || { echo "usage: $0 <data-dir> <control-dir> <out.ipk>" >&2; exit 2; }
mkdir -p "$HOME/.cache" "$(dirname "$3")"
work="$(mktemp -d "$HOME/.cache/awgm-ipk.XXXXXX")"
trap 'rm -rf "$work"' EXIT
pack() { # $1 = каталог, $2 = архив, дальше — имена
    local dir="$1" out="$2"
    shift 2
    tar --format=ustar --sort=name --numeric-owner --owner=0 --group=0 --mode='u=rwX,go=rX' -C "$dir" -czf "$out" "$@"
}
echo 2.0 >"$work/debian-binary"
last=./opt/bin/awgm-core
(cd "$1" && find . ! -path "$last" | LC_ALL=C sort; [ ! -e "$last" ] || echo "$last") >"$work/names"
pack "$1" "$work/data.tar.gz" --no-recursion -T "$work/names"
(cd "$2" && pack . "$work/control.tar.gz" *)
pack "$work" "$work/pkg.ipk" ./debian-binary ./data.tar.gz ./control.tar.gz
mv "$work/pkg.ipk" "$3"
