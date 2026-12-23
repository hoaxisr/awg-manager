#!/usr/bin/env bash
# Проверка pack-modules.sh на репозитории-заготовке; нужен собранный awgm-devkit:
#   cargo build --manifest-path rust/Cargo.toml -p awgm-devkit && bash scripts/pack-modules.test.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEVKIT="$ROOT/rust/target/debug/awgm-devkit"
[[ -x "$DEVKIT" ]] || { echo "нет $DEVKIT: cargo build --manifest-path rust/Cargo.toml -p awgm-devkit" >&2; exit 1; }
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-pack-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" # рабочие каталоги упаковки — под ним: видно, что не осталось ни одного
R="$T/repo"
BINS="$T/bins"
LOG="$T/log"

fail() { echo "FAIL: $*" >&2; [[ ! -s "$LOG" ]] || cat "$LOG" >&2; exit 1; }
eq() { [[ "$2" == "$3" ]] || fail "$1: '$2', нужно '$3'"; }

pack() { bash "$R/scripts/pack-modules.sh" --arch mipsel --bins "$BINS" "$@" >"$LOG" 2>&1; }

manifest() { # $1 = имя, $2 = исполнители
    mkdir -p "$R/rust/crates/awgm-mod-$1"
    cat >"$R/rust/crates/awgm-mod-$1/manifest.json" <<JSON
{"name": "$1", "title": {"ru": "М", "en": "M"}, "description": {"ru": "", "en": ""}, "bin": "awgm-mod-$1",
 "executors": $2, "requires": {"modules": [], "kmod": false}, "capabilities": [], "resources": [],
 "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1}
JSON
}

# foo — с исполнителем и ui/ (в нём ссылки: архив их нести не может), bar — один бинарь.
mkdir -p "$R/scripts" "$BINS/bin"
cp "$ROOT/scripts/pack-modules.sh" "$R/scripts/"
echo 9.8.7 >"$R/VERSION"
manifest foo '[{"name": "exec", "path": "bin/foo-exec"}]'
manifest bar '[]'
head -c 300000 "$DEVKIT" >"$BINS/awgm-mod-foo"
head -c 5000 "$DEVKIT" >"$BINS/awgm-mod-bar"
head -c 70000 "$DEVKIT" >"$BINS/bin/foo-exec"
UI="$R/frontend/build-modules/foo/ui"
mkdir -p "$UI/_app"
echo 'export {}' >"$UI/_app/a.js"
ln "$UI/_app/a.js" "$UI/_app/hard.js"
ln -s a.js "$UI/_app/sym.js"

# Один и тот же вход, разное время файлов и umask → тот же архив. Мутация: убрать `--mtime=@0`
# или `--mode` → красный.
pack --devkit "$DEVKIT" --out "$T/out1" foo bar || fail "упаковка"
find "$R" "$BINS" -exec touch -d '2001-02-03 04:05:06' {} +
(umask 077 && pack --devkit "$DEVKIT" --out "$T/out2" foo bar) || fail "вторая упаковка"
eq "состав каталога" "$(cd "$T/out1" && echo *)" "bar.manifest.json bar-mipsel.meta bar-mipsel.tar.zst foo.manifest.json foo-mipsel.meta foo-mipsel.tar.zst"
for f in "$T/out1"/*; do
    eq "два прогона: ${f##*/}" "$(sha256sum <"$T/out2/${f##*/}")" "$(sha256sum <"$f")"
done

for m in foo bar; do
    a="$T/out1/$m-mipsel.tar.zst"
    tar --zstd -tvf "$a" --full-time --utc >"$T/list"
    # Не полагаемся на разницу времени двух прогонов: дата каждой записи — ноль.
    eq "$m: даты записей" "$(awk '{print $4, $5}' "$T/list" | sort -u)" "1970-01-01 00:00:00"
    # Мутация: `cp -r` вместо `cp -rL` → в архиве ссылка, красный.
    eq "$m: типы записей" "$(cut -c1 "$T/list" | tr -d 'd-' | tr -d '\n')" ""
    eq "$m: .meta" "$(cat "${a%.tar.zst}.meta")" \
        "$(stat -c %s "$a") $(awk '/^-/{s += $3} END {print s}' "$T/list") $(sha256sum <"$a" | cut -d' ' -f1)"
done

# Содержимое — то, что лежало; версия — из VERSION.
mkdir "$T/x"
tar --zstd -xf "$T/out1/foo-mipsel.tar.zst" -C "$T/x"
eq "файлы foo" "$(cd "$T/x" && find . -type f | sort | tr '\n' ' ')" \
    "./awgm-mod-foo ./bin/foo-exec ./manifest.json ./ui/_app/a.js ./ui/_app/hard.js ./ui/_app/sym.js "
cmp "$T/x/awgm-mod-foo" "$BINS/awgm-mod-foo" && cmp "$T/x/bin/foo-exec" "$BINS/bin/foo-exec" || fail "бинари foo"
diff -r "$T/x/ui" "$UI" || fail "ui foo"
cmp "$T/x/manifest.json" "$T/out1/foo.manifest.json" || fail "манифест рядом не тот, что в архиве"
eq "версия" "$(jq -r .version "$T/x/manifest.json")" 9.8.7

# Каталог выпуска над результатом.
cat_json="$("$DEVKIT" catalog --version 9.8.7 --base-url https://h/r "$T/out1" 2>"$LOG")" || fail "каталог"
eq "каталог: модули" "$(jq -c '[.version, (.modules[].name)]' <<<"$cat_json")" '["9.8.7","bar","foo"]'
eq "каталог: архив foo" "$(jq -r '.modules[1].archives.mipsel | "\(.size) \(.unpackedSize) \(.sha256) \(.url)"' <<<"$cat_json")" \
    "$(cat "$T/out1/foo-mipsel.meta") https://h/r/foo-mipsel.tar.zst"

# Готовый архив не перезаписывается, и отказ — раньше любой работы: baz не собран. Мутация: без
# проверки → архив bar новый, красный.
manifest baz '[]'
cp "$BINS/awgm-mod-foo" "$BINS/awgm-mod-baz"
echo tail >>"$BINS/awgm-mod-bar"
before="$(cd "$T/out1" && stat -c '%n %i %Y' ./* && sha256sum ./*)"
if pack --devkit "$DEVKIT" --out "$T/out1" baz bar; then fail "архив перезаписан"; fi
grep -q 'bar-mipsel.tar.zst' "$LOG" || fail "отказ без имени архива"
eq "после отказа" "$(cd "$T/out1" && stat -c '%n %i %Y' ./* && sha256sum ./*)" "$before"

# Нет бинаря или исполнителя → отказ, архива нет.
rm "$BINS/bin/foo-exec"
if pack --devkit "$DEVKIT" --out "$T/out3" foo; then fail "упаковано без исполнителя"; fi
[[ ! -e "$T/out3/foo-mipsel.tar.zst" ]] || fail "архив без исполнителя"

# Devkit по умолчанию: нет — отказ с командой сборки, есть — берётся он.
if pack --out "$T/out4" bar; then fail "упаковано без awgm-devkit"; fi
grep -q 'cargo build .*-p awgm-devkit' "$LOG" || fail "отказ без команды сборки"
mkdir -p "$R/rust/target/debug"
ln -s "$DEVKIT" "$R/rust/target/debug/awgm-devkit"
pack --out "$T/out4" bar || fail "devkit по умолчанию"

eq "рабочие каталоги" "$(ls -A "$HOME/.cache")" ""
echo "pack-modules: ok"
