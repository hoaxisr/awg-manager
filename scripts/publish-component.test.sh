#!/usr/bin/env bash
# Проверка publish-component.sh и verify-component.sh: настоящие вложения package-component.sh из репозитория-заготовки,
# настоящий git с тегами, вместо GitHub — поддельный gh. Нужны GNU tar, zstd, jq, readelf и собранный awgm-devkit:
#   cargo build --manifest-path rust/Cargo.toml -p awgm-devkit && bash scripts/publish-component.test.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEVKIT="$ROOT/rust/target/debug/awgm-devkit"
. "$ROOT/scripts/lib/assert.sh"
. "$ROOT/scripts/lib/fake-elf.sh"
[[ -x "$DEVKIT" ]] || { echo "нет $DEVKIT: cargo build --manifest-path rust/Cargo.toml -p awgm-devkit" >&2; exit 1; }
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-publish-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" LC_ALL=C GITHUB_REPOSITORY=o/r CALLS="$T/calls" RELEASES="$T/releases.json" FAIL=''
export GIT_CONFIG_GLOBAL=/dev/null GIT_AUTHOR_NAME=t GIT_AUTHOR_EMAIL=t@t GIT_COMMITTER_NAME=t GIT_COMMITTER_EMAIL=t@t
R="$T/repo" LOG="$T/log" proto=rust/crates/awgm-proto/src/lib.rs

mkdir -p "$R/scripts/lib" "$T/bin" "$R/${proto%/*}"
cp "$ROOT/scripts/"{package-component.sh,pack-modules.sh,publish-component.sh,verify-component.sh,version.sh} "$R/scripts/"
cp "$ROOT/scripts/lib/"{elf.sh,release-names.sh,verify-archives.sh,gh-release.sh} "$R/scripts/lib/"
# Контракт дерева — настоящая строка awgm-proto: по ней же его читает скрипт.
line="$(grep '^pub const CONTRACT' "$ROOT/$proto")"
echo "$line" >"$R/$proto"
ours="$(sed 's/[^=]*= \([0-9]*\);.*/\1/' "$R/$proto")"
manifest() { # $1 = версия, $2 = requires.core
    local dir="$R/rust/crates/awgm-mod-foo"
    mkdir -p "$dir"
    cat >"$dir/manifest.json" <<JSON
{"name": "foo", "version": "$1", "title": {"ru": "М", "en": "M"}, "description": {"ru": "", "en": ""},
 "bin": "awgm-mod-foo", "executors": [{"name": "engine", "path": "bin/engine"}],
 "requires": {"modules": [], "kmod": false${2:+, \"core\": \"$2\"}}, "group": "system",
 "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": []}, "schema": 1}
JSON
    printf '## %s\n\n### ru\nПервая строка\nвторая\n\n### en\nOne line\n' "$1" >"$dir/CHANGELOG.md"
}
manifest 1.2.0
for a in mipsel mips aarch64; do
    mkdir -p "$T/rust/$a/bin"
    for f in awgm-mod-foo bin/engine; do fake_elf "$a" "$T/rust/$a/$f"; done
    head -c 1100000 /dev/zero >>"$T/rust/$a/bin/engine"
done
D="$T/dist"
bash "$R/scripts/package-component.sh" foo --rust "$T/rust" --devkit "$DEVKIT" --out "$D" >"$LOG" 2>&1 ||
    { cat "$LOG" >&2; fail "упаковка"; exit 1; }

# Выпущенные ядра: контракт каждого — в файле по его тегу. Дерево после этого снова своё.
git -C "$R" init -q
core_tag() { # $1 = тег, $2 = контракт
    echo "pub const CONTRACT: u32 = $2;" >"$R/$proto"
    git -C "$R" add -A
    git -C "$R" commit -qm "core $1" --allow-empty
    git -C "$R" tag -f "$1" >/dev/null
    echo "$line" >"$R/$proto"
}
core_tag v3.0.0-beta9 "$ours"
core_tag v3.0.0-beta10 "$ours"
# `releases <тег>[:draft]…` — что отвечает GitHub.
releases() { printf '%s\n' "$@" | jq -R 'split(":") | {tag_name: .[0], draft: (.[1] == "draft")}' | jq -s . >"$RELEASES"; }
cat >"$T/bin/gh" <<'SH'
#!/bin/sh
printf '%s\n' "$(printf '%s ' "$@" | tr '\n' ' ')" >>"$CALLS"
[ "$1 $2" != "$FAIL" ] || exit 1
case "$1 $2" in
    # Настоящий jq: проверяется и выражение из скрипта.
    'api --paginate') jq -r "$5" "$RELEASES" ;;
    'release view') echo true ;;
esac
SH
chmod 755 "$T/bin/gh"
publish() { : >"$CALLS"; PATH="$T/bin:$PATH" bash "$R/scripts/publish-component.sh" "$@" >"$LOG" 2>&1; }
created() { grep -c '^release create' "$CALLS" || true; }
refused() { # $1 = что, $2 = образец отказа, дальше — аргументы
    local what="$1" want="$2"
    shift 2
    if publish "$@"; then fail "$what: принято"; fi
    grep -qF -- "$want" "$LOG" || fail "$what: нет '$want' в: $(cat "$LOG")"
    eq "$what: выпуск не создан" "$(created)" 0
}
passes() { local what="$1"; shift; publish "$@" || fail "$what: $(cat "$LOG")"; }

# Выпуск: черновик со всеми вложениями, потом публикация; пробный и не «Latest»; заметки — обе части.
# Мутации: без --prerelease или --latest=false; без --draft; заметки без одного языка → красный.
releases v2.22.3 v3.0.0-beta9 v3.0.0-beta10
passes "выпуск" c-foo-1.2.0 "$D"
eq "создание" "$(grep '^release create' "$CALLS")" \
    "release create c-foo-1.2.0 --draft --verify-tag --title foo 1.2.0 --notes ### ru Первая строка вторая  ### en One line --prerelease --latest=false $(echo "$D"/*) "
eq "публикация" "$(grep '^release edit' "$CALLS")" "release edit c-foo-1.2.0 --draft=false "
# --check — только отказы: вложений нет, ничего не создаётся. Мутация: не выходить после проверок → красный.
passes "--check" --check c-foo-1.2.0
eq "--check: вызовы" "$(cut -d' ' -f1 "$CALLS" | tr '\n' ' ')" "api "
# Отказ на полпути снимает черновик.
if FAIL='release edit' publish c-foo-1.2.0 "$D"; then fail "отказ публикации: принято"; fi
has "$(cat "$CALLS")" 'release delete c-foo-1.2.0 --yes' "черновик не снят"
if FAIL='api --paginate' publish c-foo-1.2.0 "$D"; then fail "отказ списка: принято"; fi
eq "отказ списка: выпуск не создан" "$(created)" 0

# Тег. Мутации: не сверять с манифестом; `-` не переводить в `~` → красный.
refused "тег не той версии" 'says 1.2.0' c-foo-1.2.1 "$D"
refused "тег ядра" 'not a component tag' v3.0.0-beta10 "$D"
refused "нет компонента" 'no component bar' c-bar-1.2.0 "$D"
manifest '1.3.0~rc1'
passes "кандидат" --check c-foo-1.3.0-rc1
manifest 1.2.0
# Выпущенное не переиздаётся, черновик тоже занят. Мутация: не смотреть список → красный.
releases v3.0.0-beta10 c-foo-1.2.0
refused "версия выпущена" 'already exists' c-foo-1.2.0 "$D"
releases v3.0.0-beta10 c-foo-1.2.0:draft
refused "черновик этой версии" 'already exists' c-foo-1.2.0 "$D"

# requires.core: выпущенное — наибольшее опубликованное v3.*. Мутации: не сверять; сравнивать строками (beta10 <
# beta9); брать и черновики; брать и не-v3 → красный.
releases v3.0.0-beta10 v3.0.0-beta9 v3.0.0-beta11:draft v4.0.0
manifest 1.2.0 '3.0.0~beta10'
passes "ядро того же номера" --check c-foo-1.2.0
manifest 1.2.0 '3.0.0~beta11'
refused "ядро новее выпущенного" 'requires core 3.0.0~beta11, released is 3.0.0~beta10' --check c-foo-1.2.0
manifest 1.2.0
releases v2.22.3 c-foo-1.0.0
refused "нет выпущенного ядра" 'no published core release' --check c-foo-1.2.0

# Контракт. Мутации: не сверять; брать контракт дерева вместо тега ядра; брать не наибольшее ядро; принять пометку
# лёгкого тега (сообщение коммита), чужой номер, понижение → красный.
releases v3.0.0-beta9 v3.0.0-beta10
mark() { # $1 = сообщение тега; пусто — лёгкий тег на коммите с пометкой
    git -C "$R" tag -d c-foo-1.2.0 >/dev/null 2>&1 || true
    if [[ -n "$1" ]]; then git -C "$R" tag -a -m "$1" c-foo-1.2.0; return; fi
    git -C "$R" commit -q --allow-empty -m "contract=$ours"
    git -C "$R" tag c-foo-1.2.0
}
core_tag v3.0.0-beta10 "$((ours - 1))"
refused "контракт без тега" "released core v3.0.0-beta10 has $((ours - 1))" --check c-foo-1.2.0
mark ''
refused "лёгкий тег" 'tag with -a' --check c-foo-1.2.0
mark 'foo 1.2.0'
refused "тег без пометки" 'tag with -a' --check c-foo-1.2.0
mark "contract=$((ours + 1))"
refused "пометка с чужим номером" 'tag with -a' --check c-foo-1.2.0
mark "$(printf 'foo 1.2.0\n\ncontract=%s' "$ours")"
passes "пометка" --check c-foo-1.2.0
core_tag v3.0.0-beta10 "$((ours + 1))"
refused "контракт ниже выпущенного" 'tag with -a' --check c-foo-1.2.0
core_tag v3.0.0-beta10 "$ours"

# Сверка вложений до публикации. Мутации: убрать вызов verify-component; в ней — сверку версии записи, сумм, лишних
# файлов → красный.
broken() { # $1 = что, $2 = образец, дальше — порча свежей копии
    local what="$1" want="$2" v
    shift 2
    v="$(mktemp -d "$T/broken.XXXXXX")"
    cp "$D"/* "$v/"
    (cd "$v" && "$@")
    refused "$what" "$want" c-foo-1.2.0 "$v"
}
broken "порченый архив" 'size differs' sh -c 'echo x >>foo-mips.tar.zst'
broken "порченый облегчённый" 'size differs' sh -c 'echo x >>foo.light-mips.tar.zst'
broken "лишний файл" 'files differ' touch extra
broken "запись другой версии" "want 'foo 1.2.0 mips'" sed -i 's/"version": "1.2.0"/"version": "1.1.0"/' entry-mips.json
broken "правленая запись" 'SHA256SUMS differs' sed -i 's/One line/Two lines/' entry-mips.json

[[ "$BAD" == 0 ]] && echo "publish-component: ok"
