#!/usr/bin/env bash
# rust-size-gate.sh <file> [max_bytes]: exit 1, если бинарь больше бюджета (без числа — ядро mipsel,
# 5 МиБ, владелец 2026-12-24).
set -euo pipefail
(( $# == 1 || $# == 2 )) || { echo "usage: $0 <file> [max_bytes]" >&2; exit 2; }
max="${2:-5242880}"
size="$(stat -c %s "$1")"
echo "$1: $size bytes (budget $max)"
(( size <= max ))
