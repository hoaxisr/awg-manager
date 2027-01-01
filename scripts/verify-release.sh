#!/usr/bin/env bash
# Сверка вложений выпуска до публикации: verify-release.sh <каталог> <версия>
# Каждый архив совпадает с catalog-<арх>.json по адресу, размеру и sha256; в каталоге ровно ожидаемые
# файлы, и SHA256SUMS называет каждый. Облегчённый архив вместе с файлами его `reuse` — ровно полный, с правами
# на исполнение. Нужны jq, GNU tar и zstd.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/release-names.sh"
die() { echo "ERROR: $*" >&2; exit 1; }
(( $# == 2 )) || die "usage: $0 <dir> <version>"
version="$2"
cd "$1"

# $1 = строка каталога: имя, арх, адрес, размер, sha256; $2 = имя файла.
archive_ok() {
    local name a url size sha sum
    read -r name a url size sha <<<"$1"
    [[ "$a" == "$arch" && "$url" == "$MODULES_URL/$version/$arch/$2" ]] || die "$catalog: $name: $a $url"
    [[ -f "$2" ]] || die "$catalog: no file $2"
    [[ "$(stat -c %s "$2")" == "$size" ]] || die "$2: size differs from $catalog"
    sum="$(sha256sum <"$2")"
    [[ "${sum%% *}" == "$sha" ]] || die "$2: sha256 differs from $catalog"
    want+=("$2")
}
# Файлы архива: права, размер, sha256 и путь — строкой на файл.
contents() {
    tar --zstd -xf "$1" --to-command='printf "%s %s %s  %s\n" "$TAR_MODE" "$TAR_SIZE" "$(sha256sum | cut -c1-64)" "${TAR_FILENAME#./}"' | LC_ALL=C sort
}
# $1 = облегчённый архив, $2 = полный, $3 = его запись каталога (JSON).
light_ok() {
    local light full left exec reuse
    light="$(contents "$1")"
    full="$(contents "$2")"
    [[ -z "$(LC_ALL=C comm -23 <(echo "$light") <(echo "$full"))" ]] || die "$1: files differ from $2"
    left="$(LC_ALL=C comm -13 <(echo "$light") <(echo "$full"))"
    reuse="$(jq -r '.light.reuse | to_entries[] | "\(.value)  \(.key)"' <<<"$3" | LC_ALL=C sort)"
    [[ "$(cut -d' ' -f3- <<<"$left" | LC_ALL=C sort)" == "$reuse" ]] || die "$1: with its reuse is not $2"
    # По разнице этих размеров ядро узнаёт, что у стоящей версии есть всё пропущенное.
    [[ "$(awk '{s += $2} END {print s}' <<<"$light") $(awk '{s += $2} END {print s}' <<<"$full")" == \
        "$(jq -r '"\(.light.unpackedSize) \(.unpackedSize)"' <<<"$3")" ]] || die "$1: unpackedSize differs from $catalog"
    # Права на исполнение роутер ставит сам, по манифесту: в архиве они обязаны быть у тех же файлов.
    exec="$(tar --zstd -xOf "$1" ./manifest.json | jq -r '.bin, .executors[].path' | LC_ALL=C sort)"
    [[ "$(awk '$1 ~ /755$/' <<<"$full" | cut -d' ' -f5- | LC_ALL=C sort)" == "$exec" ]] || die "$2: executables are not those of the manifest"
}

want=(VERSION CHANGELOG.md SHA256SUMS)
for pair in "${ARCHES[@]}"; do
    arch="${pair%:*}" catalog="catalog-${pair%:*}.json"
    got="$(jq -r .version "$catalog")"
    [[ "$got" == "$version" ]] || die "$catalog: version $got, want $version"
    want+=("$catalog" "$(ipk_name "$version" "${pair#*:}")")
    list="$(jq -c '.modules[] | .name as $m | .archives | to_entries[] | {name: $m, arch: .key} + .value' "$catalog")"
    [[ -n "$list" ]] || die "$catalog: no archives"
    while read -r entry; do
        row='"\(.name) \(.arch) \($a.url) \($a.size) \($a.sha256)"'
        name="$(jq -r .name <<<"$entry")" file="$name-$arch.tar.zst" light="$name.light-$arch.tar.zst"
        archive_ok "$(jq -r ". as \$a | $row" <<<"$entry")" "$file"
        [[ "$(jq 'has("light")' <<<"$entry")" == true ]] || continue
        archive_ok "$(jq -r ".light as \$a | $row" <<<"$entry")" "$light"
        light_ok "$light" "$file" "$entry"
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
