#!/usr/bin/env bash
# Версия сборки (package.md B1) в stdout:
#   version.sh                    AWGM_VERSION из окружения, иначе файл VERSION
#   version.sh --from-tag <тег>   версия по тегу выпуска: v3.0.0-beta1 → 3.0.0~beta1 (`~` у opkg ниже выпуска)
#   version.sh --tag <тег>        то же; отказ, если она не равна файлу VERSION
set -euo pipefail
file="$(dirname "${BASH_SOURCE[0]}")/../VERSION"
die() { echo "ERROR: $*" >&2; exit 1; }

from_tag() {
    [[ "$1" =~ ^v([0-9]+\.[0-9]+\.[0-9]+)(-([0-9A-Za-z.]+))?$ ]] || die "$1: not a release tag (vX.Y.Z or vX.Y.Z-suffix)"
    v="${BASH_REMATCH[1]}${BASH_REMATCH[3]:+~${BASH_REMATCH[3]}}"
}

case "${1:-}" in
    '') v="${AWGM_VERSION:-$(cat "$file")}" ;;
    --from-tag) from_tag "${2:?tag}" ;;
    --tag)
        from_tag "${2:?tag}"
        want="$(cat "$file")" want="${want//[[:space:]]/}"
        [[ "$v" == "$want" ]] || die "tag $2 is version $v, file VERSION says $want"
        ;;
    *) die "usage: version.sh [--from-tag <tag> | --tag <tag>]" ;;
esac
v="${v//[[:space:]]/}"
[[ -n "$v" ]] || die "VERSION is empty"
echo "$v"
