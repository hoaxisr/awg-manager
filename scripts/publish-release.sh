#!/usr/bin/env bash
# Выпуск GitHub: publish-release.sh <тег> <каталог вложений>
# Атомарно: черновик со всеми вложениями, затем публикация. Выпуск с этим тегом уже есть (и черновик
# тоже) — отказ, ничего не перезаписывается. Отказ на полпути снимает свой черновик. Нужны gh
# (GH_TOKEN, GITHUB_REPOSITORY) и jq.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
die() { echo "ERROR: $*" >&2; exit 1; }
(( $# == 2 )) || die "usage: $0 <tag> <dir>"
tag="$1" dir="$2"
version="$(bash "$ROOT/scripts/version.sh" --tag "$tag")"
bash "$ROOT/scripts/verify-release.sh" "$dir" "$version"
notes="$(bash "$ROOT/scripts/changelog-section.sh" "$version")"

# Список, а не `release view`: отказ сети не должен читаться как «выпуска нет».
tags="$(gh api --paginate "repos/$GITHUB_REPOSITORY/releases" --jq '.[].tag_name')"
! grep -qxF -- "$tag" <<<"$tags" || die "release $tag already exists: versions are never republished"

pre=()
[[ "$version" != *~* ]] || pre=(--prerelease)
# Только черновик: опубликованный выпуск этот скрипт не удаляет никогда.
drop_draft() {
    [[ "$(gh release view "$tag" --json isDraft --jq .isDraft 2>/dev/null)" != true ]] || gh release delete "$tag" --yes
}
trap drop_draft EXIT
gh release create "$tag" --draft --verify-tag --title "$tag" --notes "$notes" "${pre[@]}" "$dir"/*
gh release edit "$tag" --draft=false
trap - EXIT
