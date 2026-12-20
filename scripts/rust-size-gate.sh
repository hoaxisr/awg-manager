#!/usr/bin/env bash
# rust-size-gate.sh <file> <max_bytes>: exit 1, если бинарь больше бюджета.
set -euo pipefail
size="$(stat -c %s "$1")"
echo "$1: $size bytes (budget $2)"
(( size <= $2 ))
