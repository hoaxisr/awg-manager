#!/usr/bin/env bash
# Сверка вложений выпуска до публикации: verify-release.sh <каталог> <версия>
# Каждый архив совпадает с catalog-<арх>.json по адресу, размеру и sha256; в каталоге ровно ожидаемые
# файлы, и SHA256SUMS называет каждый. Нужен jq.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/release-names.sh"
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
    list="$(jq -r '.modules[] | .name as $m | .archives | to_entries[] | "\($m) \(.key) \(.value.url) \(.value.size) \(.value.sha256)"' "$catalog")"
    [[ -n "$list" ]] || die "$catalog: no archives"
    while read -r name a url size sha; do
        file="$name-$arch.tar.zst"
        [[ "$a" == "$arch" && "$url" == "$MODULES_URL/$version/$arch/$file" ]] || die "$catalog: $name: $a $url"
        [[ -f "$file" ]] || die "$catalog: no file $file"
        [[ "$(stat -c %s "$file")" == "$size" ]] || die "$file: size differs from $catalog"
        sum="$(sha256sum <"$file")"
        [[ "${sum%% *}" == "$sha" ]] || die "$file: sha256 differs from $catalog"
        want+=("$file")
    done <<<"$list"
done
[[ "$(cat VERSION)" == "$version" ]] || die "VERSION: not $version"
listing() { printf '%s\n' "$@" | LC_ALL=C sort; }
have=(*)
[[ "$(listing "${have[@]}")" == "$(listing "${want[@]}")" ]] ||
    die "files differ (< present, > expected): $(diff <(listing "${have[@]}") <(listing "${want[@]}") | grep '^[<>]' | tr '\n' ' ')"
sha256sum --quiet --strict -c SHA256SUMS >&2 || die "SHA256SUMS differs"
[[ "$(awk '{print $2}' SHA256SUMS | LC_ALL=C sort)" == "$(listing "${have[@]}" | grep -vx SHA256SUMS)" ]] ||
    die "SHA256SUMS does not name every file"
echo "release $version: ${#have[@]} files verified"
