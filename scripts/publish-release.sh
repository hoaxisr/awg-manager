#!/usr/bin/env bash
# Выпуск GitHub: publish-release.sh <тег> <каталог вложений>
# Атомарно: черновик со всеми вложениями, затем публикация. Выпуск с этим тегом уже есть (и черновик
# тоже) — отказ, ничего не перезаписывается. Отказ на полпути снимает свой черновик. Нужны gh
# (GH_TOKEN, GITHUB_REPOSITORY) и jq.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
die() { echo "ERROR: $*" >&2; exit 1; }
. "$ROOT/scripts/lib/gh-release.sh"
(( $# == 2 )) || die "usage: $0 <tag> <dir>"
tag="$1" dir="$2"
version="$(bash "$ROOT/scripts/version.sh" --tag "$tag")"
bash "$ROOT/scripts/verify-release.sh" "$dir" "$version"
notes="$(bash "$ROOT/scripts/changelog-section.sh" "$version")"

all="$(releases)"
release_absent "$tag" "$all"

pre=()
[[ "$version" != *~* ]] || pre=(--prerelease)
create_release "$tag" "$tag" "$notes" "$dir" "${pre[@]}"
