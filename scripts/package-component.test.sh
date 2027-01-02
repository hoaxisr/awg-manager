#!/usr/bin/env bash
# Проверка package-component.sh на репозитории-заготовке: подставные ELF, вместо сборки страниц — подставные npm и
# node. Нужны GNU tar, zstd, jq, readelf и собранный awgm-devkit:
#   cargo build --manifest-path rust/Cargo.toml -p awgm-devkit && bash scripts/package-component.test.sh
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DEVKIT="$ROOT/rust/target/debug/awgm-devkit"
. "$ROOT/scripts/lib/assert.sh"
. "$ROOT/scripts/lib/fake-elf.sh"
[[ -x "$DEVKIT" ]] || { echo "нет $DEVKIT: cargo build --manifest-path rust/Cargo.toml -p awgm-devkit" >&2; exit 1; }
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-component-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" LC_ALL=C
R="$T/repo" LOG="$T/log" CALLS="$T/calls"

mkdir -p "$R/scripts/lib" "$R/frontend" "$T/stub"
cp "$ROOT/scripts/"{package-component.sh,pack-modules.sh,verify-component.sh} "$R/scripts/"
cp "$ROOT/scripts/lib/"{elf.sh,release-names.sh,verify-archives.sh} "$R/scripts/lib/"
cat >"$T/stub/npm" <<SH
#!/bin/sh
echo "npm \$*" >>"$CALLS"
mkdir -p "build-modules/\$3/ui" && echo page >"build-modules/\$3/ui/index.js"
SH
printf '#!/bin/sh\necho "node $*" >>"%s"\n' "$CALLS" >"$T/stub/node"
chmod 755 "$T/stub"/*
export PATH="$T/stub:$PATH"

component() { # $1 = имя, $2 = исполнители, $3 = страницы
    local dir="$R/rust/crates/awgm-mod-$1"
    mkdir -p "$dir"
    cat >"$dir/manifest.json" <<JSON
{"name": "$1", "version": "1.2.0", "title": {"ru": "М", "en": "M"}, "description": {"ru": "", "en": ""},
 "bin": "awgm-mod-$1", "executors": $2, "requires": {"modules": [], "kmod": false}, "group": "system",
 "capabilities": [], "resources": [], "streams": [], "menu": [], "ui": {"routes": $3}, "schema": 1}
JSON
    printf '## 1.2.0\n\n### ru\nПервая строка\nвторая\n\n### en\nOne line\n\n## 1.1.0\n\n### ru\nстарое\n### en\nold\n' >"$dir/CHANGELOG.md"
}
component foo '[{"name": "engine", "path": "bin/engine"}]' '["/foo"]'
component bar '[]' '[]'
for a in mipsel mips aarch64; do
    mkdir -p "$T/rust/$a/bin"
    for f in awgm-mod-foo awgm-mod-bar bin/engine; do fake_elf "$a" "$T/rust/$a/$f"; done
    # Тяжёлый движок: будет и облегчённый архив.
    head -c 1100000 /dev/zero >>"$T/rust/$a/bin/engine"
done

package() { bash "$R/scripts/package-component.sh" "$@" --rust "$T/rust" --devkit "$DEVKIT" >"$LOG" 2>&1; }
refused() { # $1 = что, $2 = образец отказа, $3 = компонент
    rm -rf "$T/no"
    if package "$3" --out "$T/no/out"; then fail "$1: принято"; fi
    grep -q -- "$2" "$LOG" || fail "$1: нет '$2' в: $(cat "$LOG")"
    eq "$1: после отказа" "$(ls -A "$T/no" 2>/dev/null)" ""
}

D="$R/build/components/foo"
package foo || { cat "$LOG" >&2; fail "упаковка"; exit 1; }
# Мутации: без облегчённых; `.meta` или манифест во вложениях → красный.
eq "вложения" "$(ls -A "$D" | tr '\n' ' ')" "$(printf '%s\n' SHA256SUMS entry-{aarch64,mips,mipsel}.json \
    foo-{aarch64,mips,mipsel}.tar.zst foo.light-{aarch64,mips,mipsel}.tar.zst | sort | tr '\n' ' ')"
eq "права каталога" "$(stat -c %a "$D")" 755
# Мутации: страницы не собраны или не сжаты → красный.
eq "сборка страниц" "$(cat "$CALLS")" $'npm run build:component foo\nnode scripts/precompress.mjs build-modules/foo'
eq "страницы в архиве" "$(tar --zstd -xOf "$D/foo-mips.tar.zst" ./ui/index.js)" page

# Запись сходится с архивами. Мутации: адрес без версии или архитектуры; размер, сумма не от того файла; `notes`
# чужой версии → красный.
sum() { sha256sum <"$1" | cut -d' ' -f1; }
url=https://repo.hoaxisr.ru/components/foo/1.2.0
for a in mipsel mips aarch64; do
    e="$D/entry-$a.json"
    eq "$a: запись" "$(jq -c '[.name, .version, .contract, (.archives | keys), .notes]' "$e")" \
        "[\"foo\",\"1.2.0\",$(jq .contract <<<"$("$DEVKIT" stamp "$R/rust/crates/awgm-mod-foo/manifest.json")"),[\"$a\"],{\"en\":\"One line\",\"ru\":\"Первая строка\\nвторая\"}]"
    for f in ".archives.$a foo-$a.tar.zst" ".archives.$a.light foo.light-$a.tar.zst"; do
        read -r at file <<<"$f"
        eq "$file: в записи" "$(jq -r "$at | \"\(.url) \(.size) \(.sha256)\"" "$e")" \
            "$url/$a/$file $(stat -c %s "$D/$file") $(sum "$D/$file")"
    done
    eq "$a: пропущенное" "$(jq -r ".archives.$a.light.reuse[\"bin/engine\"]" "$e")" "$(sum "$T/rust/$a/bin/engine")"
done
(cd "$D" && sha256sum --quiet --strict -c SHA256SUMS) || fail "SHA256SUMS"
eq "SHA256SUMS: все файлы" "$(awk '{print $2}' "$D/SHA256SUMS" | sort)" "$(ls "$D" | grep -vx SHA256SUMS)"

# Каталог из записей двух компонентов: по имени, записи как есть. Без страниц npm не зовётся.
rm "$CALLS"
package bar --out "$T/bar" || { cat "$LOG" >&2; fail "компонент без страниц"; }
[[ ! -e "$CALLS" ]] || fail "без страниц собран бандл: $(cat "$CALLS")"
c="$("$DEVKIT" index "$D/entry-mips.json" "$T/bar/entry-mips.json" 2>"$LOG")" || fail "index: $(cat "$LOG")"
eq "index" "$(jq -cS .modules <<<"$c")" "$(jq -cSs . "$T/bar/entry-mips.json" "$D/entry-mips.json")"
if "$DEVKIT" index "$D/entry-mips.json" "$D/entry-mips.json" >"$LOG" 2>&1; then fail "повтор в index принят"; fi
has "$(cat "$LOG")" 'имя повторено' "повтор в index"

# Отказы не оставляют --out. Опубликованное не перезаписывается.
if package foo; then fail "перезапись принята"; fi
has "$(cat "$LOG")" 'already exists' "перезапись"
refused "нет компонента" 'no component nope' nope
component foo '[]' '[]'
sed -i 's/^## 1.2.0$/## 1.2.1/' "$R/rust/crates/awgm-mod-foo/CHANGELOG.md"
refused "нет раздела версии" 'нет раздела `## 1.2.0`' foo
rm "$T/rust/aarch64/awgm-mod-bar"
refused "нет бинаря" 'aarch64/awgm-mod-bar' bar

# Каждый компонент дерева (список — build-rust.sh) с настоящими манифестом и CHANGELOG.md упаковывается и сходится
# со своими записями, а все вместе со сторонними — годный список. Бинари подставные: настоящие собирает проверка PR
# под mipsel. Мутации: убрать у компонента group, раздел версии или entry.ts страниц; негодный external.json → красный.
read -ra MODS <<<"$(sed -n 's/^MODS=(\(.*\))$/\1/p' "$ROOT/scripts/build-rust.sh")"
MODS=("${MODS[@]#awgm-mod-}")
(( ${#MODS[@]} )) || fail "нет MODS в build-rust.sh"
rm -rf "$R/rust/crates" "$T/rust"
for m in "${MODS[@]}"; do
    src="$ROOT/rust/crates/awgm-mod-$m"
    mkdir -p "$R/rust/crates/awgm-mod-$m"
    cp "$src/manifest.json" "$src/CHANGELOG.md" "$R/rust/crates/awgm-mod-$m/"
    # Страницы компонента без входа бандла не соберутся, а подставной npm этого не заметит.
    [[ "$(jq '.ui.routes | length' "$src/manifest.json")" == 0 || -f "$ROOT/frontend/src/lib/modules/$m/entry.ts" ]] ||
        fail "$m: есть ui.routes, нет frontend/src/lib/modules/$m/entry.ts"
    for a in mipsel mips aarch64; do
        for f in $(jq -r '.bin, .executors[].path' "$src/manifest.json"); do
            mkdir -p "$(dirname "$T/rust/$a/$f")"
            fake_elf "$a" "$T/rust/$a/$f"
        done
    done
    out="$T/tree/$m"
    package "$m" --out "$out" || { fail "$m: упаковка: $(cat "$LOG")"; continue; }
    version="$(jq -r .version "$src/manifest.json")"
    bash "$R/scripts/verify-component.sh" "$out" "$m" "$version" >"$LOG" 2>&1 || fail "$m: сверка: $(cat "$LOG")"
done
"$DEVKIT" index --external "$ROOT/rust/external.json" "$T"/tree/*/entry-mips.json >"$T/index.json" 2>"$LOG" ||
    fail "список всех компонентов: $(cat "$LOG")"
eq "в списке все" "$(jq -r '.modules[].name' "$T/index.json" | tr '\n' ' ')" "$(printf '%s\n' "${MODS[@]}" | sort | tr '\n' ' ')"

eq "рабочие каталоги" "$(ls -A "$HOME/.cache")" ""
[[ "$BAD" == 0 ]] && echo "package-component: ok"
