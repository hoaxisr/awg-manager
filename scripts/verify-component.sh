#!/usr/bin/env bash
# Сверка вложений выпуска компонента (вывод package-component.sh): verify-component.sh <каталог> <имя> <версия>
# На каждую архитектуру — entry-<арх>.json этой версии и её архивы; больше в каталоге ничего, кроме SHA256SUMS.
# Нужны jq, GNU tar и zstd.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/release-names.sh"
. "$ROOT/scripts/lib/verify-archives.sh"
die() { echo "ERROR: $*" >&2; exit 1; }
(( $# == 3 )) || die "usage: $0 <dir> <module> <version>"
name="$2" version="$3"
cd "$1"

want=(SHA256SUMS)
for pair in "${ARCHES[@]}"; do
    arch="${pair%:*}" entry="entry-${pair%:*}.json"
    got="$(jq -r '"\(.name) \(.version) \(.archives | keys | join(","))"' "$entry")"
    [[ "$got" == "$name $version $arch" ]] || die "$entry: '$got', want '$name $version $arch'"
    want+=("$entry")
    one="$(jq -c --arg a "$arch" '{name, arch: $a} + .archives[$a]' "$entry")"
    module_ok "$one" "$COMPONENTS_URL/$name/$version/$arch" "$entry"
done
files_ok
echo "component $name $version: $files files verified"
