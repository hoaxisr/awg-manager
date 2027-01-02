#!/usr/bin/env bash
# Выпуск GitHub одного компонента:
#   publish-component.sh <тег c-<имя>-<версия>> <каталог вложений>
#   publish-component.sh --check <тег>     только отказы по дереву и списку выпусков, до сборки
# Отказы: версия тега не та, что в manifest.json; выпуск с этим тегом есть; requires.core новее выпущенного ядра;
# контракт не тот, что у выпущенного ядра. «Выпущенное ядро» — опубликованный выпуск v3.* с наибольшей версией, его
# контракт — из awgm-proto по его тегу (нужны теги в клоне).
# Смена контракта: компоненты выходят раньше ядра. Разрешает это строка `contract=<номер>` в сообщении самого тега
# (`git tag -a`): она одноразовая, называет номер и годится только вверх.
# Выпуск компонента — всегда пробный (`--prerelease`) и не «Latest»: «последний выпуск» репозитория — это ядро.
# Нужны gh (GH_TOKEN, GITHUB_REPOSITORY), git и jq.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
die() { echo "ERROR: $*" >&2; exit 1; }
. "$ROOT/scripts/lib/gh-release.sh"

check=''
[[ "${1:-}" != --check ]] || { check=1; shift; }
(( $# == (check ? 1 : 2) )) || die "usage: $0 [--check] <tag> [<dir>]"
tag="$1"
[[ "$tag" =~ ^c-([a-z][a-z0-9-]*)-([0-9]+\.[0-9]+\.[0-9]+(-[0-9A-Za-z.]+)?)$ ]] ||
    die "$tag: not a component tag (c-<name>-X.Y.Z or c-<name>-X.Y.Z-suffix)"
name="${BASH_REMATCH[1]}"
version="$(bash "$ROOT/scripts/version.sh" --from-tag "v${BASH_REMATCH[2]}")"
manifest="$ROOT/rust/crates/awgm-mod-$name/manifest.json"
[[ -f "$manifest" ]] || die "no component $name"
got="$(jq -er .version "$manifest")" || die "$manifest: no version"
[[ "$got" == "$version" ]] || die "tag $tag is version $version, $manifest says $got"

all="$(releases)"
release_absent "$tag" "$all"

# ponytail: канал 3.0 один — «выпущенное ядро» общее; с обычным каналом выбирать по нему.
released=''
while read -r t draft; do
    [[ "$draft" == false && "$t" == v3.* ]] || continue
    v="$(bash "$ROOT/scripts/version.sh" --from-tag "$t")"
    # `sort -V` понимает `~` как opkg: 3.0.0~beta9 < 3.0.0~beta10 < 3.0.0.
    released="$(printf '%s\n' ${released:+"$released"} "$v" | sort -V | tail -n1)"
done <<<"$all"
[[ -n "$released" ]] || die "no published core release v3.*"
core_tag="v${released/\~/-}"

need="$(jq -r '.requires.core // empty' "$manifest")"
[[ -z "$need" || "$(printf '%s\n' "$need" "$released" | sort -V | tail -n1)" == "$released" ]] ||
    die "$name requires core $need, released is $released: release the core first"

proto=rust/crates/awgm-proto/src/lib.rs
contract() { sed -n 's/^pub const CONTRACT: u32 = \([0-9]*\);.*/\1/p'; }
ours="$(contract <"$ROOT/$proto")"
theirs="$(git -C "$ROOT" show "refs/tags/$core_tag:$proto" | contract)"
[[ -n "$ours" && -n "$theirs" ]] || die "no CONTRACT in $proto (ours '$ours', $core_tag '$theirs')"
if [[ "$ours" != "$theirs" ]]; then
    marks=''
    # У лёгкого тега «сообщение» — это сообщение коммита: оно не разрешает ничего.
    [[ "$(git -C "$ROOT" cat-file -t "refs/tags/$tag" 2>/dev/null)" != tag ]] ||
        marks="$(git -C "$ROOT" tag -l --format='%(contents)' "$tag")"
    if (( ours <= theirs )) || ! grep -qxF "contract=$ours" <<<"$marks"; then
        die "contract $ours, released core $core_tag has $theirs: to release ahead of the core, tag with -a and a line contract=$ours"
    fi
fi
[[ -z "$check" ]] || exit 0

dir="$2"
bash "$ROOT/scripts/verify-component.sh" "$dir" "$name" "$version"
# Обе части раздела CHANGELOG.md компонента — из записи каталога, второго разбора нет.
notes="$(jq -r '"### ru\n\(.notes.ru)\n\n### en\n\(.notes.en)"' "$dir/entry-mipsel.json")"
create_release "$tag" "$name $version" "$notes" "$dir" --prerelease --latest=false
