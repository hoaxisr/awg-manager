#!/usr/bin/env bash
# Версия сборки (package.md B1): AWGM_VERSION из окружения, иначе файл VERSION. Печатает её в stdout.
set -euo pipefail
v="${AWGM_VERSION:-$(cat "$(dirname "${BASH_SOURCE[0]}")/../VERSION")}"
v="${v//[[:space:]]/}"
[[ -n "$v" ]] || { echo "ERROR: VERSION is empty" >&2; exit 1; }
echo "$v"
