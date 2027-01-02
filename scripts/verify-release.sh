#!/usr/bin/env bash
# Сверка вложений выпуска до публикации: verify-release.sh <каталог> <версия>
# Каждый архив совпадает с catalog-<арх>.json по адресу, размеру и sha256; в каталоге ровно ожидаемые
# файлы, и SHA256SUMS называет каждый. Облегчённый архив вместе с файлами его `reuse` — ровно полный, с правами
# на исполнение. Нужны jq, GNU tar и zstd.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/release-names.sh"
. "$ROOT/scripts/lib/verify-archives.sh"
die() { echo "ERROR: $*" >&2; exit 1; }
(( $# == 2 )) || die "usage: $0 <dir> <version>"
version="$2"
cd "$1"

want=(VERSION CHANGELOG.md SHA256SUMS)
for pair in "${ARCHES[@]}"; do
    arch="${pair%:*}" catalog="catalog-${pair%:*}.json"
    got="$(jq -r .version "$catalog")"
    [[ "$got" == "$version" ]] || die "$catalog: version $got, want $version"
    want+=("$catalog" "$(ipk_name "$version" "${pair#*:}")")
    list="$(jq -c '.modules[] | .name as $m | .archives | to_entries[] | {name: $m, arch: .key} + .value' "$catalog")"
    [[ -n "$list" ]] || die "$catalog: no archives"
    while read -r entry; do
        module_ok "$entry" "$MODULES_URL/$version/$arch" "$catalog"
    done <<<"$list"
done
[[ "$(cat VERSION)" == "$version" ]] || die "VERSION: not $version"
files_ok
echo "release $version: $files files verified"
