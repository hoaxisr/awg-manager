#!/usr/bin/env bash
# Проверка fetch-shoes.sh на репозитории-заготовке; вместо GitHub — каталог (file://), сеть не нужна.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-shoes-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT
R="$T/repo"
OUT="$T/out"
LOG="$T/log"
ASSET=shoes-mips-unknown-linux-musl.tar.gz
CACHED="$R/build/shoes/$ASSET"
OFFLINE=http://127.0.0.1:1 # порт закрыт: соединения нет

fail() { echo "FAIL: $*" >&2; [[ ! -s "$LOG" ]] || cat "$LOG" >&2; exit 1; }
fetch() { SHOES_URL_BASE="$1" bash "$R/scripts/fetch-shoes.sh" mips "$OUT" >"$LOG" 2>&1; }
placed() { # $1 = что
    cmp "$OUT/bin/shoes" "$T/src/shoes" || fail "$1: не тот бинарь"
    [[ -x "$OUT/bin/shoes" ]] || fail "$1: бинарь не исполняемый"
    diff -r "$OUT/licenses/shoes" "$T/texts" || fail "$1: тексты лицензий"
}
refused() { # $1 = что, $2 = адрес, $3 = образец текста отказа
    if fetch "$2"; then fail "$1: принято"; fi
    grep -q -- "$3" "$LOG" || fail "$1: нет '$3'"
    [[ ! -e "$CACHED" ]] || fail "$1: архив остался"
    # Прежний исполнитель тоже: упаковка взяла бы его. Мутация: убрать `rm -rf` в начале → красный.
    [[ ! -e "$OUT/bin/shoes" && ! -e "$OUT/licenses/shoes" ]] || fail "$1: исполнитель остался"
}

mkdir -p "$R/scripts/lib" "$T/src/licenses" "$T/good" "$T/bad"
cp "$ROOT/scripts/fetch-shoes.sh" "$R/scripts/"
cp "$ROOT/scripts/lib/fetch-pinned.sh" "$R/scripts/lib/"
echo binary >"$T/src/shoes"
chmod 755 "$T/src/shoes"
echo MIT >"$T/src/LICENSE"
echo notices >"$T/src/THIRD_PARTY_NOTICES.md"
echo MPL >"$T/src/licenses/MPL-2.0.txt"
cp -r "$T/src" "$T/texts"
rm "$T/texts/shoes"
tar -czf "$T/good/$ASSET" -C "$T/src" shoes LICENSE THIRD_PARTY_NOTICES.md licenses
(cd "$T/good" && sha256sum "$ASSET") >"$R/scripts/shoes.SHA256SUMS"
# Подмена — годный архив с другим бинарём: отличить его может только сумма.
echo other >"$T/bad/shoes"
tar -czf "$T/bad/$ASSET" -C "$T/bad" shoes

# Мутация: убрать сообщение у curl → красный.
refused "нет сети и файла" "$OFFLINE" "cannot download $OFFLINE/$ASSET"
fetch "file://$T/good" || fail "верный"
placed "верный"
# Скачанный верный — без сети. Мутация: качать всегда → красный.
fetch "$OFFLINE" || fail "повтор без сети"
placed "повтор без сети"
# Испорченный у себя качается заново. Мутация: сверять только скачанное → красный.
echo tail >>"$CACHED"
fetch "file://$T/good" || fail "испорченный у себя"
placed "испорченный у себя"
# Мутация: не сверять скачанное → красный.
echo tail >>"$CACHED"
refused "испорченный в выпуске" "file://$T/bad" "$ASSET: sha256 "
fetch "file://$T/good" || fail "после отказа"
echo tail >>"$CACHED"
refused "испорченный у себя, сети нет" "$OFFLINE" "cannot download"

# Для архитектуры нет суммы — отказ, а не скачивание без сверки.
if SHOES_URL_BASE="file://$T/good" bash "$R/scripts/fetch-shoes.sh" mipsel "$OUT" >"$LOG" 2>&1; then fail "без суммы: принято"; fi
grep -q 'no sha256 for shoes-mipsel-' "$LOG" || fail "без суммы: не тот отказ"
echo "fetch-shoes: ok"
