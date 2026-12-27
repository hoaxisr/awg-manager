#!/usr/bin/env bash
# Раздел `## [<версия>] - …` из CHANGELOG.md без заголовка и крайних пустых строк; нет раздела — отказ.
#   changelog-section.sh <версия> [CHANGELOG.md]
set -euo pipefail
(( $# >= 1 )) || { echo "usage: $0 <version> [file]" >&2; exit 2; }
file="${2:-$(dirname "${BASH_SOURCE[0]}")/../CHANGELOG.md}"
text="$(awk -v hdr="## [$1] - " '
    index($0, hdr) == 1 { capture = 1; next }
    capture && index($0, "## [") == 1 { exit }
    capture { if (/^[[:space:]]*$/) gap = gap "\n"; else { if (seen) printf "%s", gap; gap = ""; seen = 1; print } }
' "$file")"
[[ -n "$text" ]] || { echo "ERROR: no '## [$1] - YYYY-MM-DD' section in $file" >&2; exit 1; }
printf '%s\n' "$text"
