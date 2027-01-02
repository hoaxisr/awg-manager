#!/usr/bin/env bash
# Сверка вложений выпуска ядра до публикации: verify-release.sh <каталог> <версия>
# В каталоге ровно три IPK этой версии, VERSION, CHANGELOG.md, install.sh и SHA256SUMS, называющий каждый.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/release-names.sh"
. "$ROOT/scripts/lib/verify-archives.sh"
die() { echo "ERROR: $*" >&2; exit 1; }
(( $# == 2 )) || die "usage: $0 <dir> <version>"
version="$2"
cd "$1"

want=(VERSION CHANGELOG.md install.sh SHA256SUMS)
for pair in "${ARCHES[@]}"; do
    want+=("$(ipk_name "$version" "${pair#*:}")")
done
[[ "$(cat VERSION)" == "$version" ]] || die "VERSION: not $version"
files_ok
echo "release $version: $files files verified"
