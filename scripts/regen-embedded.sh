#!/usr/bin/env bash
# Регенерирует internal/singbox/installer/embedded.go из РЕЛИЗА ФОРКА
# hoaxisr/awgm-box (форк sing-box: base + AmneziaWG/AWG3 + mieru + xhttp).
# Сборку owns форк (его CI release-entware.yml); awg-manager только ПОТРЕБЛЯЕТ.
# Компиляции здесь нет — только скачивание ассетов, sha256/size, запись embedded.go.
#
# Usage:
#   ./scripts/regen-embedded.sh <release-tag>
#   (release-tag = VERSION = счётчик сборок awgm-box, напр. 41)
# Env:
#   SINGBOX_FORK_REPO   (default hoaxisr/awgm-box)
#   SINGBOX_URL_BASE    базовый URL для embedded.go (default — GitHub-релиз форка).
#                       Для прод-зеркала: http://repo.hoaxisr.ru/singbox/<tag>
#   SINGBOX_FORK_DIR    чекаут форка на теге <release-tag> — для схемы (см. конец).
# Requires: gh CLI authenticated, sha256sum, stat, python3, gofmt,
#           чекаут форка на теге <release-tag>.
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
PROJECT_ROOT="$(dirname "$SCRIPT_DIR")"

VERSION="${1:?usage: regen-embedded.sh <release-tag>}"
FORK_REPO="${SINGBOX_FORK_REPO:-hoaxisr/awgm-box}"
URL_BASE="${SINGBOX_URL_BASE:-https://github.com/${FORK_REPO}/releases/download/${VERSION}}"
EMBEDDED_GO="$PROJECT_ROOT/internal/singbox/installer/embedded.go"
ARCHES=(mipsel-3.4 mips-3.4 aarch64-3.10)
TMP="$(mktemp -d)"
trap 'rm -rf "$TMP"' EXIT

echo "Regenerating embedded.go from fork release $FORK_REPO@$VERSION"

# RequiredVersion = release-тег.
python3 - <<PY
import pathlib, re
p = pathlib.Path("$EMBEDDED_GO")
text = p.read_text()
text = re.sub(r'const RequiredVersion = "[^"]*"',
              f'const RequiredVersion = "$VERSION"', text, count=1)
p.write_text(text)
PY

for arch in "${ARCHES[@]}"; do
    asset="awgm-box-${VERSION}-${arch}"
    dest="$TMP/$asset"

    echo "  Downloading $asset from $FORK_REPO release $VERSION..."
    gh release download "$VERSION" --repo "$FORK_REPO" --pattern "$asset" --dir "$TMP"
    if [[ ! -f "$dest" ]]; then
        echo "ERROR: $asset not present in $FORK_REPO release $VERSION. Run release-entware CI first." >&2
        exit 1
    fi

    sha="$(sha256sum "$dest" | awk '{print $1}')"
    size="$(stat -c '%s' "$dest")"
    url="${URL_BASE}/${asset}"

    URL="$url" SHA="$sha" SIZE="$size" ARCH="$arch" EMBEDDED_GO="$EMBEDDED_GO" python3 - <<'PY'
import os, pathlib, re, sys
p = pathlib.Path(os.environ["EMBEDDED_GO"])
arch = os.environ["ARCH"]
text = p.read_text()
pattern = re.compile(
    rf'(\t"{re.escape(arch)}":\s*)'
    r'\{Version: RequiredVersion, URL: "[^"]*", SHA256: "[^"]*"(?:, Size: \d+)?\},'
)
replacement = (
    rf'\1{{Version: RequiredVersion, URL: "{os.environ["URL"]}", SHA256: "{os.environ["SHA"]}", Size: {os.environ["SIZE"]}}},'
)
text, n = pattern.subn(replacement, text, count=1)
if n != 1:
    sys.stderr.write(f"ERROR: failed to update embedded.go entry for {arch}\n")
    sys.exit(1)
p.write_text(text)
PY

    echo "  Updated $arch (sha=${sha:0:12}..., size=$size)"
done

# RequiredTags: теги сборки читаются из mipsel-ассета под qemu-user.
# Без qemu константа остаётся прежней — предупреждаем, правится руками.
mipsel_bin="$TMP/awgm-box-${VERSION}-mipsel-3.4"
if command -v qemu-mipsel-static >/dev/null 2>&1; then
    chmod +x "$mipsel_bin"
    version_out="$(qemu-mipsel-static "$mipsel_bin" version 2>/dev/null)"
    tags="$(printf '%s\n' "$version_out" | sed -n 's/^Tags: *//p' | head -1)"
    upstream="$(printf '%s\n' "$version_out" | sed -n 's/^based on sing-box *//p' | head -1)"
    if [[ -n "$upstream" ]]; then
        sed -i "s/^const UpstreamVersion = \".*\"/const UpstreamVersion = \"$upstream\"/" "$EMBEDDED_GO"
        echo "  Updated UpstreamVersion: $upstream"
    else
        echo "WARNING: no 'based on sing-box' line — update UpstreamVersion in embedded.go by hand" >&2
    fi
    if [[ -n "$tags" ]]; then
        TAGS="$tags" EMBEDDED_GO="$EMBEDDED_GO" python3 - <<'PY'
import os, pathlib, re, sys
p = pathlib.Path(os.environ["EMBEDDED_GO"])
text = p.read_text()
items = ", ".join(f'"{t.strip()}"' for t in os.environ["TAGS"].split(",") if t.strip())
text, n = re.subn(r'var RequiredTags = \[\]string\{[^}]*\}',
                  f'var RequiredTags = []string{{{items}}}', text, count=1)
if n != 1:
    sys.stderr.write("ERROR: RequiredTags not found in embedded.go\n")
    sys.exit(1)
p.write_text(text)
PY
        echo "  Updated RequiredTags: $tags"
        caps="$(printf '%s\n' "$version_out" | sed -n 's/^Capabilities: *//p' | head -1)"
        CAPS="$caps" EMBEDDED_GO="$EMBEDDED_GO" python3 - <<'PY'
import os, pathlib, re, sys
p = pathlib.Path(os.environ["EMBEDDED_GO"])
text = p.read_text()
items = ", ".join(f'"{c}"' for c in os.environ["CAPS"].split())
text, n = re.subn(r'var RequiredCapabilities = \[\]string\{[^}]*\}',
                  f'var RequiredCapabilities = []string{{{items}}}', text, count=1)
if n != 1:
    sys.stderr.write("ERROR: RequiredCapabilities not found in embedded.go\n")
    sys.exit(1)
p.write_text(text)
PY
        echo "  Updated RequiredCapabilities: $caps"
    else
        echo "WARNING: qemu-mipsel-static printed no Tags — update RequiredTags in embedded.go by hand" >&2
    fi
else
    echo "WARNING: qemu-mipsel-static not found — update RequiredTags, RequiredCapabilities and UpstreamVersion in embedded.go by hand" >&2
fi

gofmt -w "$EMBEDDED_GO"

# Схема — контракт ТОГО ЖЕ бинаря, что и пин, поэтому едет вместе с ним.
# Раздельная правка ловится только тестами internal/singbox/vlink, то есть уже
# после того, как релизный тег поставлен (прогон 35374589257).
if ! "$SCRIPT_DIR/regen-singbox-schema.sh"; then
    echo "ОШИБКА: embedded.go обновлён до $VERSION, а схема — нет; тесты vlink упадут." >&2
    echo "Почините чекаут форка и повторите:" >&2
    echo "  SINGBOX_FORK_DIR=<checkout> ./scripts/regen-singbox-schema.sh" >&2
    echo "Если упало на 'relocation target ...http2...connPool not defined' —" >&2
    echo "это системный Go 1.27, повторите с GOTOOLCHAIN=go1.26.8." >&2
    exit 1
fi

echo "Done. Diff:"
git diff --stat "$EMBEDDED_GO" \
    "$PROJECT_ROOT/internal/singbox/vlink/testdata/singbox-schema.json" || true
