# Сверка архивов модуля с его записью каталога и состава каталога вложений: source после release-names.sh, из
# каталога вложений, с архитектурой в `arch`. Нужны `die`, jq, GNU tar и zstd. Проверенные файлы копятся в `want`.
# Выпуску ядра нужен только `files_ok`: архивов в нём нет.

# $1 = строка записи: имя, арх, адрес, размер, sha256; $2 = имя файла; $3 = каталог на сервере; $4 = чей список.
archive_ok() {
    local name a url size sha sum
    read -r name a url size sha <<<"$1"
    [[ "$a" == "$arch" && "$url" == "$3/$2" ]] || die "$4: $name: $a $url"
    [[ -f "$2" ]] || die "$4: no file $2"
    [[ "$(stat -c %s "$2")" == "$size" ]] || die "$2: size differs from $4"
    sum="$(sha256sum <"$2")"
    [[ "${sum%% *}" == "$sha" ]] || die "$2: sha256 differs from $4"
    want+=("$2")
}
# Файлы архива: права, размер, sha256 и путь — строкой на файл.
contents() {
    tar --zstd -xf "$1" --to-command='printf "%s %s %s  %s\n" "$TAR_MODE" "$TAR_SIZE" "$(sha256sum | cut -c1-64)" "${TAR_FILENAME#./}"' | LC_ALL=C sort
}
# $1 = облегчённый архив, $2 = полный, $3 = его запись (JSON), $4 = чей список.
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
        "$(jq -r '"\(.light.unpackedSize) \(.unpackedSize)"' <<<"$3")" ]] || die "$1: unpackedSize differs from $4"
    # Права на исполнение роутер ставит сам, по манифесту: в архиве они обязаны быть у тех же файлов.
    exec="$(tar --zstd -xOf "$1" ./manifest.json | jq -r '.bin, .executors[].path' | LC_ALL=C sort)"
    [[ "$(awk '$1 ~ /755$/' <<<"$full" | cut -d' ' -f5- | LC_ALL=C sort)" == "$exec" ]] || die "$2: executables are not those of the manifest"
}
# Архивы модуля под $arch, полный и облегчённый. $1 = запись архитектуры {name, arch, url, size, sha256, …} (JSON),
# $2 = каталог на сервере, $3 = чей список.
module_ok() {
    local row='"\(.name) \(.arch) \($a.url) \($a.size) \($a.sha256)"' name file light
    name="$(jq -r .name <<<"$1")"
    file="$name-$arch.tar.zst" light="$name.light-$arch.tar.zst"
    archive_ok "$(jq -r ". as \$a | $row" <<<"$1")" "$file" "$2" "$3"
    [[ "$(jq 'has("light")' <<<"$1")" == true ]] || return 0
    archive_ok "$(jq -r ".light as \$a | $row" <<<"$1")" "$light" "$2" "$3"
    light_ok "$light" "$file" "$1" "$3"
}
listing() { printf '%s\n' "$@" | LC_ALL=C sort; }
# В каталоге ровно `want` и SHA256SUMS называет каждый. Число файлов — в `files`.
files_ok() {
    local have=(*)
    files=${#have[@]}
    [[ "$(listing "${have[@]}")" == "$(listing "${want[@]}")" ]] ||
        die "files differ (< present, > expected): $(diff <(listing "${have[@]}") <(listing "${want[@]}") | grep '^[<>]' | tr '\n' ' ')"
    sha256sum --quiet --strict -c SHA256SUMS >&2 || die "SHA256SUMS differs"
    [[ "$(awk '{print $2}' SHA256SUMS | LC_ALL=C sort)" == "$(listing "${have[@]}" | grep -vx SHA256SUMS)" ]] ||
        die "SHA256SUMS does not name every file"
}
