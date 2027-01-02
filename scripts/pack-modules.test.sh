#!/usr/bin/env bash
# Проверка pack-modules.sh на репозитории-заготовке; нужен собранный awgm-devkit:
#   cargo build --manifest-path rust/Cargo.toml -p awgm-devkit && bash scripts/pack-modules.test.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEVKIT="$ROOT/rust/target/debug/awgm-devkit"
. "$ROOT/scripts/lib/fake-elf.sh"
[[ -x "$DEVKIT" ]] || { echo "нет $DEVKIT: cargo build --manifest-path rust/Cargo.toml -p awgm-devkit" >&2; exit 1; }
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-pack-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" # рабочие каталоги упаковки — под ним: видно, что не осталось ни одного
export LC_ALL=C
R="$T/repo"
BINS="$T/bins"
LOG="$T/log"

fail() { echo "FAIL: $*" >&2; [[ ! -s "$LOG" ]] || cat "$LOG" >&2; exit 1; }
eq() { [[ "$2" == "$3" ]] || fail "$1: '$2', нужно '$3'"; }

run() { bash "$R/scripts/pack-modules.sh" "$@" >"$LOG" 2>&1; }
pack() { run --arch mipsel --bins "$BINS" --devkit "$DEVKIT" "$@"; }
refused() { # $1 = что, $2 = образец текста отказа, $3 = каталог --out, дальше — аргументы pack
    local what="$1" want="$2" out="$3" before
    shift 3
    before="$(state "$out")"
    if pack --out "$out" "$@"; then fail "$what: принято"; fi
    grep -q -- "$want" "$LOG" || fail "$what: нет '$want'"
    eq "$what: --out" "$(state "$out")" "$before"
}
# Всё в каталоге, со скрытым: имя, инод, время, содержимое.
state() { [[ ! -d "$1" ]] || find "$1" -mindepth 1 -printf '%P %i %T@\n' -type f -exec sha256sum {} + | sort; }

manifest() { # $1 = имя, $2 = исполнители, $3 = страницы
    mkdir -p "$R/rust/crates/awgm-mod-$1"
    cat >"$R/rust/crates/awgm-mod-$1/manifest.json" <<JSON
{"name": "$1", "version": "9.8.7", "title": {"ru": "М", "en": "M"}, "description": {"ru": "", "en": ""}, "bin": "awgm-mod-$1",
 "executors": $2, "requires": {"modules": [], "kmod": false}, "group": "system", "capabilities": [], "resources": [],
 "streams": [], "menu": [], "ui": {"routes": $3}, "schema": 1}
JSON
}

elf() { # $1 = arch или порча mipsel, $2 = файл, $3 = байт после заголовка
    local h magic='\x7fELF'
    case "$1" in
        mipsel) h='\x01\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x08\0' ;;
        mips) h='\x01\x02\x01\0\0\0\0\0\0\0\0\0\0\x02\0\x08' ;;
        aarch64) h='\x02\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\xb7\0' ;;
        x86_64) h='\x02\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x3e\0' ;;
        class64) h='\x02\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x08\0' ;;
        big-endian) h='\x01\x02\x01\0\0\0\0\0\0\0\0\0\x02\0\x08\0' ;;
        no-magic) magic='\x7fELG' h='\x01\x01\x01\0\0\0\0\0\0\0\0\0\x02\0\x08\0' ;;
    esac
    # Нули до конца заголовка: без таблицы сегментов, чтобы readelf его разобрал.
    { printf "$magic$h" && head -c 44 /dev/zero && head -c "$3" "$DEVKIT"; } >"$2"
}

# foo — с исполнителем и страницами (в них ссылки: архив их нести не может), bar — один бинарь.
mkdir -p "$R/scripts" "$BINS/bin"
cp "$ROOT/scripts/pack-modules.sh" "$R/scripts/"
mkdir "$R/scripts/lib"
cp "$ROOT/scripts/lib/elf.sh" "$R/scripts/lib/"
manifest foo '[{"name": "exec", "path": "bin/foo-exec"}]' '["/foo"]'
manifest bar '[]' '[]'
elf mipsel "$BINS/awgm-mod-foo" 300000
elf mipsel "$BINS/awgm-mod-bar" 5000
elf mipsel "$BINS/bin/foo-exec" 70000
mkdir -p "$BINS/licenses/foo/deps"
echo MIT >"$BINS/licenses/foo/LICENSE"
echo MPL >"$BINS/licenses/foo/deps/MPL.txt"
UI="$R/frontend/build-modules/foo/ui"
mkdir -p "$UI/_app/many"
echo 'export {}' | tee "$UI/index.js" >"$UI/_app/a.js"
ln "$UI/_app/a.js" "$UI/_app/hard.js"
ln -s a.js "$UI/_app/sym.js"
# Порядок создания — не по имени: порядок записей без --sort выдал бы файловую систему.
for i in 17 03 28 11 24 06 19 01 30 14 09 22 26 05 12 29 08 20 15 02; do echo "$i" >"$UI/_app/many/$i.js"; done

# Один и тот же вход, разное время файлов и umask → тот же архив. Мутация: убрать `--mtime=@0`
# или `--mode` → красный.
pack --out "$T/out1" foo bar || fail "упаковка"
find "$R" "$BINS" -exec touch -d '2001-02-03 04:05:06' {} +
(umask 077 && pack --out "$T/out2" foo bar) || fail "вторая упаковка"
eq "состав каталога" "$(ls -A "$T/out1" | tr '\n' ' ')" \
    "bar-mipsel.meta bar-mipsel.tar.zst bar.manifest.json foo-mipsel.meta foo-mipsel.tar.zst foo.manifest.json "
for f in "$T/out1"/*; do
    eq "два прогона: ${f##*/}" "$(sha256sum <"$T/out2/${f##*/}")" "$(sha256sum <"$f")"
done

for m in foo bar; do
    a="$T/out1/$m-mipsel.tar.zst"
    tar --zstd -tvf "$a" --full-time --utc >"$T/list"
    # Не полагаемся на разницу времени двух прогонов: дата каждой записи — ноль.
    eq "$m: даты записей" "$(awk '{print $4, $5}' "$T/list" | sort -u)" "1970-01-01 00:00:00"
    # Мутация: без `--owner`, `--group` или `--numeric-owner` → имя или номер сборщика, красный.
    eq "$m: владелец записей" "$(awk '{print $2}' "$T/list" | sort -u)" "0/0"
    # Мутация: `cp -r` вместо `cp -rL` → в архиве ссылка, красный.
    eq "$m: типы записей" "$(cut -c1 "$T/list" | tr -d 'd\n-')" ""
    eq "$m: .meta" "$(cat "${a%.tar.zst}.meta")" \
        "$(stat -c %s "$a") $(awk '/^-/{s += $3} END {print s}' "$T/list") $(sha256sum <"$a" | cut -d' ' -f1)"
    zstd -qdc "$a" >"$T/tar"
    eq "$m: ustar" "$(od -An -tx1 -j257 -N8 "$T/tar" | tr -d ' ')" 7573746172003030
    # Описатель окна кадра (RFC 8878, 3.1.1.1.2): 0x58 — 2 МиБ; столько памяти берёт распаковка.
    eq "$m: окно zstd" "$(od -An -tx1 -j5 -N1 "$a" | tr -d ' ')" 58
done
tar --zstd -tf "$T/out1/foo-mipsel.tar.zst" | grep '/many/.' >"$T/list"
eq "порядок записей" "$(cat "$T/list")" "$(sort "$T/list")"

# Содержимое — то, что лежало; версия — из манифеста.
mkdir "$T/x"
tar --zstd -xf "$T/out1/foo-mipsel.tar.zst" -C "$T/x"
eq "файлы foo" "$(cd "$T/x" && find . -type f ! -path '*/many/*' | sort | tr '\n' ' ')" \
    "./awgm-mod-foo ./bin/foo-exec ./licenses/LICENSE ./licenses/deps/MPL.txt ./manifest.json ./ui/_app/a.js ./ui/_app/hard.js ./ui/_app/sym.js ./ui/index.js "
cmp "$T/x/awgm-mod-foo" "$BINS/awgm-mod-foo" || fail "bin foo"
cmp "$T/x/bin/foo-exec" "$BINS/bin/foo-exec" || fail "исполнитель foo"
diff -r "$T/x/ui" "$UI" || fail "ui foo"
diff -r "$T/x/licenses" "$BINS/licenses/foo" || fail "лицензии foo"
# Лицензии — только своему модулю. Мутация: копировать `licenses` целиком → красный.
eq "файлы bar" "$(tar --zstd -tf "$T/out1/bar-mipsel.tar.zst" | tr '\n' ' ')" "./ ./awgm-mod-bar ./manifest.json "
cmp "$T/x/manifest.json" "$T/out1/foo.manifest.json" || fail "манифест рядом не тот, что в архиве"
eq "версия" "$(jq -r .version "$T/x/manifest.json")" 9.8.7

# Каталог выпуска над результатом.
cat_json="$("$DEVKIT" catalog --version 9.8.7 --base-url https://h/r "$T/out1" 2>"$LOG")" || fail "каталог"
eq "каталог: модули" "$(jq -c '[.modules[] | .name, .version]' <<<"$cat_json")" '["bar","9.8.7","foo","9.8.7"]'
eq "каталог: архив foo" "$(jq -r '.modules[1].archives.mipsel | "\(.size) \(.unpackedSize) \(.sha256) \(.url)"' <<<"$cat_json")" \
    "$(cat "$T/out1/foo-mipsel.meta") https://h/r/foo-mipsel.tar.zst"

# R152: bin/ и licenses/ больше 1 МиБ — рядом облегчённый архив без них, в каталоге — он и суммы пропущенного. У foo
# они малы — облегчённого нет (состав каталога выше). Мутации: порог 0 → у foo он есть; суммы не от тех файлов; bin/
# остаётся в облегчённом; .light-….meta без сумм → красный.
manifest big '[{"name": "engine", "path": "bin/engine"}]' '[]'
elf mipsel "$BINS/awgm-mod-big" 5000
elf mipsel "$BINS/bin/engine" 1100000
mkdir -p "$BINS/licenses/big"
echo GPL >"$BINS/licenses/big/COPYING"
mkdir "$T/big"
echo old >"$T/big/big.light-mipsel.tar.zst"
pack --out "$T/big" big || fail "тяжёлый модуль"
eq "big: состав" "$(LC_ALL=C ls -A "$T/big" | tr '\n' ' ')" \
    "big-mipsel.meta big-mipsel.tar.zst big.light-mipsel.meta big.light-mipsel.tar.zst big.manifest.json "
eq "big: облегчённый" "$(tar --zstd -tf "$T/big/big.light-mipsel.tar.zst" | tr '\n' ' ')" "./ ./awgm-mod-big ./manifest.json "
eq "big: полный" "$(tar --zstd -tf "$T/big/big-mipsel.tar.zst" | tr '\n' ' ')" \
    "./ ./awgm-mod-big ./bin/ ./bin/engine ./licenses/ ./licenses/COPYING ./manifest.json "
big_json="$("$DEVKIT" catalog --version 9.8.7 --base-url https://h/r "$T/big" 2>"$LOG")" || fail "каталог big"
eq "каталог: модули big" "$(jq -c '[.modules[].name]' <<<"$big_json")" '["big"]'
sum() { sha256sum <"$1" | cut -d' ' -f1; }
small=$(($(stat -c %s "$BINS/awgm-mod-big") + $(stat -c %s "$T/big/big.manifest.json")))
eq "каталог: облегчённый big" "$(jq -cS '.modules[0].archives.mipsel.light' <<<"$big_json")" "$(jq -ncS \
    --arg engine "$(sum "$BINS/bin/engine")" --arg gpl "$(sum "$BINS/licenses/big/COPYING")" \
    --arg sha "$(sum "$T/big/big.light-mipsel.tar.zst")" --argjson size "$(stat -c %s "$T/big/big.light-mipsel.tar.zst")" --argjson small "$small" \
    '{url: "https://h/r/big.light-mipsel.tar.zst", size: $size, unpackedSize: $small, sha256: $sha, reuse: {"bin/engine": $engine, "licenses/COPYING": $gpl}}')"
echo 'не сумма' >>"$T/big/big.light-mipsel.meta"
if "$DEVKIT" catalog --version 9.8.7 --base-url https://h/r "$T/big" >"$LOG" 2>&1; then fail "негодная .light-….meta принята"; fi
grep -q 'big.light-mipsel.meta: нужны строки' "$LOG" || fail "отказ не о .light-….meta"

# Готовый архив не перезаписывается, и отказ — раньше любой записи: baz не собран.
manifest baz '[]' '["/baz"]'
elf mipsel "$BINS/awgm-mod-baz" 100
echo tail >>"$BINS/awgm-mod-bar"
refused "готовый архив" 'bar-mipsel.tar.zst already exists' "$T/out1" --no-ui baz bar
refused "повтор модуля" 'bar: named twice' "$T/out3" bar bar

# Сторонний модуль в выпуск не входит, даже с годным манифестом. Мутация: снять проверку → принято, красный.
manifest x-foo '[]' '[]'
X="$R/rust/crates/awgm-mod-x-foo/manifest.json"
jq '. + {contract: 1, author: "a"}' "$X" >"$T/x.json"
mv "$T/x.json" "$X"
elf mipsel "$BINS/awgm-mod-x-foo" 100
refused "сторонний модуль" 'x-foo: third-party module' "$T/out3" bar x-foo

# Страницы объявлены, а их входа нет — отказ; `--no-ui` — архив без ui/, есть они или нет. Мутация: довольствоваться
# любым файлом в ui/ → принято, красный.
refused "нет страниц" 'baz has ui.routes' "$T/out3" baz
mkdir -p "$R/frontend/build-modules/baz/ui/_app"
echo x >"$R/frontend/build-modules/baz/ui/_app/a.js"
refused "страницы без входа" 'baz has ui.routes' "$T/out3" baz
pack --no-ui --out "$T/noui" foo baz || fail "--no-ui"
eq "--no-ui" "$(tar --zstd -tf "$T/noui/foo-mipsel.tar.zst" | tr '\n' ' ')" "./ ./awgm-mod-foo ./bin/ ./bin/foo-exec ./licenses/ ./licenses/LICENSE ./licenses/deps/ ./licenses/deps/MPL.txt ./manifest.json "

# Чужой или пустой ELF и отсутствующий исполнитель — отказ у bin и у исполнителя.
for bad in mips aarch64 x86_64 class64 big-endian no-magic empty short missing; do
    for f in awgm-mod-foo bin/foo-exec; do
        cp "$BINS/$f" "$T/good"
        case "$bad" in
            empty) : >"$BINS/$f" ;;
            short) head -c 19 "$T/good" >"$BINS/$f" ;;
            missing) rm "$BINS/$f" ;;
            *) elf "$bad" "$BINS/$f" 100 ;;
        esac
        want="$f: not an ELF for mipsel"
        [[ "$bad" != missing ]] || want="no $BINS/$f"
        refused "$bad: $f" "$want" "$T/out3" bar foo
        cp "$T/good" "$BINS/$f"
    done
done
# Динамический бинарь — отказ. Мутация: не звать elf_static в pack-modules.sh → принят, красный.
for f in awgm-mod-foo bin/foo-exec; do
    cp "$BINS/$f" "$T/good"
    fake_elf mipsel "$BINS/$f" dynamic
    refused "динамический $f" "$f: dynamic binary" "$T/out3" bar foo
    cp "$T/good" "$BINS/$f"
done
for a in mips aarch64 x86_64; do
    mkdir "$T/bins-$a"
    elf "$a" "$T/bins-$a/awgm-mod-bar" 100
    run --arch "$a" --bins "$T/bins-$a" --devkit "$DEVKIT" --out "$T/arch" bar || fail "$a"
done

# Другая версия (или правленый манифест) рядом с архивами другой архитектуры — отказ.
ver() { sed -i "s/\"version\": \"[^\"]*\"/\"version\": \"$2\"/" "$R/rust/crates/awgm-mod-$1/manifest.json"; }
ver bar 9.9.0
refused "две версии" 'bar.manifest.json is missing or differs' "$T/arch" bar
ver bar 9.8.7
mv "$T/arch/bar.manifest.json" "$T/kept"
refused "архив без манифеста" 'bar.manifest.json is missing or differs' "$T/arch" bar
mv "$T/kept" "$T/arch/bar.manifest.json"
pack --out "$T/arch" bar || fail "четвёртая архитектура той же версии"
# Остаток прерванной упаковки другой версии (архивов bar нет) перезаписывается; архив модуля с
# общим началом имени — не архив bar.
mkdir "$T/left"
jq '.version = "1.0.0"' "$T/arch/bar.manifest.json" >"$T/left/bar.manifest.json"
echo old >"$T/left/bar-mipsel.meta"
pack --out "$T/left" bar || fail "остаток манифеста"
cmp "$T/left/bar.manifest.json" "$T/out1/bar.manifest.json" || fail "остаток манифеста не заменён"
eq "остаток .meta" "$(awk '{print $1}' "$T/left/bar-mipsel.meta")" "$(stat -c %s "$T/left/bar-mipsel.tar.zst")"
mkdir "$T/prefix"
: >"$T/prefix/bar-x-mips.tar.zst"
pack --out "$T/prefix" bar || fail "архив bar-x принят за архив bar"

# В ui/ не файл — отказ до упаковки.
mkfifo "$UI/pipe"
refused "FIFO" 'not a regular file: .*/pipe' "$T/out3" bar foo
rm "$UI/pipe"
ln -s nowhere "$UI/broken"
refused "битая ссылка" 'not a regular file: .*/broken' "$T/out3" bar foo
rm "$UI/broken"
# tar отказал посреди работы (имя не помещается в ustar) — не выходит ни один архив, и целый bar.
# Мутация: без pipefail или с --format=gnu → принято, красный.
long="$UI/$(printf 'n%.0s' {1..120})"
echo x >"$long"
mkdir "$T/out4"
refused "упавший tar" 'file name is too long' "$T/out4" bar foo
rm "$long"

# Версия компонента — из его манифеста, версия ядра из окружения её не трогает; адрес в каталоге указывает на
# лежащий архив. Мутация: `stamp` берёт `AWGM_VERSION` → 3.0.0~beta1+r5, красный.
(export AWGM_VERSION='3.0.0~beta1+r5' && pack --out "$T/env" bar) || fail "версия ядра в окружении"
eq "версия ядра в окружении: состав" "$(ls -A "$T/env" | tr '\n' ' ')" "bar-mipsel.meta bar-mipsel.tar.zst bar.manifest.json "
tar --zstd -xOf "$T/env/bar-mipsel.tar.zst" ./manifest.json >"$T/x.json"
eq "версия ядра в окружении: манифест" "$(jq -r .version "$T/x.json")" 9.8.7
cat_json="$("$DEVKIT" catalog --version '3.0.0~beta1+r5' --base-url "file://$T/env" "$T/env" 2>"$LOG")" || fail "каталог беты"
eq "каталог беты: версия" "$(jq -r ".modules[].version" <<<"$cat_json")" 9.8.7
url="$(jq -r '.modules[0].archives.mipsel.url' <<<"$cat_json")"
[[ -f "${url#file://}" ]] || fail "адрес каталога не указывает на архив: $url"

# Devkit по умолчанию: нет — отказ с командой сборки, есть — берётся он.
if run --arch mipsel --bins "$BINS" --out "$T/out5" bar; then fail "упаковано без awgm-devkit"; fi
grep -q 'cargo build .*-p awgm-devkit' "$LOG" || fail "отказ без команды сборки"
mkdir -p "$R/rust/target/debug"
ln -s "$DEVKIT" "$R/rust/target/debug/awgm-devkit"
run --arch mipsel --bins "$BINS" --out "$T/out5" bar || fail "devkit по умолчанию"

[[ ! -e "$T/out3" ]] || fail "отказ создал --out"
eq "рабочие каталоги" "$(ls -A "$HOME/.cache")" ""
echo "pack-modules: ok"
