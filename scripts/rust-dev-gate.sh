#!/usr/bin/env bash
# rust-dev-gate.sh <file>: exit 1, если бинарь собран с feature dev (неподписанные модули).
set -euo pipefail
(( $# == 1 )) || { echo "usage: $0 <file>" >&2; exit 2; }
# Без файла grep дал бы код 2, а `if` счёл бы его «маркера нет».
[[ -f "$1" ]] || { echo "ERROR: $1: no such file" >&2; exit 2; }
if grep -aq AWGM-DEV-UNSIGNED-MODULES "$1"; then
    echo "ERROR: $1: dev build (AWGM-DEV-UNSIGNED-MODULES), not for release" >&2
    exit 1
fi
echo "$1: no dev marker"
