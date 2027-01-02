#!/usr/bin/env bash
# Проверка version.sh, changelog-section.sh, release.sh и publish-release.sh на репозитории-заготовке
# с поддельным gh.
set -euo pipefail
ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
. "$ROOT/scripts/lib/assert.sh"
mkdir -p "$HOME/.cache"
T="$(mktemp -d "$HOME/.cache/awgm-release-test.XXXXXX")"
trap 'rm -rf "$T"' EXIT
export HOME="$T/home" LC_ALL=C GITHUB_REPOSITORY=o/r
unset AWGM_VERSION
R="$T/repo" LOG="$T/log"
mkdir -p "$R/scripts/lib" "$T/bin" "$T/dist"
cp "$ROOT/scripts/lib/gh-release.sh" "$R/scripts/lib/"
cp "$ROOT/scripts/"{version.sh,changelog-section.sh,release.sh,publish-release.sh} "$R/scripts/"
# Сверка вложений — в package-release.test.sh.
echo 'test ! -e "$1/broken"' >"$R/scripts/verify-release.sh"
echo '3.0.0~beta1' >"$R/VERSION"
cat >"$R/CHANGELOG.md" <<'MD'
## [Unreleased]
## [3.0.0~beta1] - 2027-01-01

### Добавлено
- одно

- другое

## [2.0.0] - 2026-01-01
- старое
MD
v() { bash "$R/scripts/version.sh" "$@" 2>"$LOG"; }
refused() { # $1 = имя, $2 = образец отказа, дальше — команда
    local what="$1" want="$2"
    shift 2
    if "$@" >"$LOG" 2>&1; then fail "$what: принято"; fi
    [[ -z "$want" ]] || grep -q -- "$want" "$LOG" || fail "$what: нет '$want' в: $(cat "$LOG")"
}

# Тег ↔ версия. Мутации: `-` вместо `~`; не сверять с VERSION; не проверять форму тега → красный.
eq "файл" "$(v)" '3.0.0~beta1'
eq "окружение" "$(AWGM_VERSION=3.0.0+r5 v)" '3.0.0+r5'
eq "бета" "$(v --from-tag v3.0.0-beta1)" '3.0.0~beta1'
eq "выпуск" "$(v --from-tag v3.0.0)" '3.0.0'
eq "тег равен файлу" "$(v --tag v3.0.0-beta1)" '3.0.0~beta1'
# Окружение тег не подменяет.
refused "тег не равен VERSION" 'file VERSION says' env AWGM_VERSION=3.0.0 bash "$R/scripts/version.sh" --tag v3.0.0
for bad in 3.0.0 v3.0 'v3.0.0+r1' dev-1 'v3.0.0-'; do
    refused "тег $bad" 'not a release tag' bash "$R/scripts/version.sh" --from-tag "$bad"
done

# Раздел CHANGELOG. Мутации: не отказывать на пустом; брать до конца файла → красный.
eq "раздел" "$(bash "$R/scripts/changelog-section.sh" '3.0.0~beta1')" $'### Добавлено\n- одно\n\n- другое'
refused "нет раздела" "no '## \[3.0.0\]" bash "$R/scripts/changelog-section.sh" 3.0.0

# release.sh пишет в VERSION и ищет в CHANGELOG форму opkg, тег — с дефисом. Мутация: писать NEW_VERSION → красный.
printf '#!/bin/sh\nexit 0\n' >"$T/bin/gh"
chmod 755 "$T/bin/gh"
git init -q --bare "$T/origin"
git -C "$R" init -q
git -C "$R" remote add origin "$T/origin"
git -C "$R" config user.name t
git -C "$R" config user.email t@t
echo 2.0.0 >"$R/VERSION"
git -C "$R" add -A
git -C "$R" commit -qm t
out="$(cd "$R" && echo y | PATH="$T/bin:$PATH" bash scripts/release.sh 3.0.0-beta1 2>&1)" || fail "release.sh: $out"
eq "release.sh VERSION" "$(git -C "$T/origin" show v3.0.0-beta1:VERSION)" '3.0.0~beta1'

# Публикация. Поддельный gh пишет вызовы; TAGS — уже выпущенные, FAIL — подкоманда с отказом.
cat >"$T/bin/gh" <<'SH'
#!/bin/sh
# Заметки многострочны: вызов — одной строкой.
printf '%s\n' "$(printf '%s ' "$@" | tr '\n' ' ')" >>"$CALLS"
[ "$1 $2" != "$FAIL" ] || exit 1
case "$1 $2" in
    'api --paginate') [ -z "$TAGS" ] || printf '%s false\n' $TAGS ;;
    'release view') echo "${DRAFT:-true}" ;;
esac
SH
export CALLS="$T/calls" TAGS='v2.0.0' FAIL='' DRAFT=true
publish() { : >"$CALLS"; PATH="$T/bin:$PATH" bash "$R/scripts/publish-release.sh" "$@" >"$LOG" 2>&1; }
called() { sed -n "s/^\($1 [a-z]*\).*/\1/p" "$CALLS" | tr '\n' ' '; }
touch "$T/dist/a.ipk" "$T/dist/VERSION"

# Черновик со всеми вложениями, потом публикация. Мутации: без `--draft`; без `release edit`; без
# `--prerelease` → красный.
publish v3.0.0-beta1 "$T/dist" || fail "публикация: $(cat "$LOG")"
eq "порядок" "$(called release)" "release create release edit "
create="$(grep '^release create' "$CALLS")"
for a in '--draft ' '--prerelease ' '--verify-tag' "$T/dist/VERSION $T/dist/a.ipk"; do has "$create" "$a" "create"; done
has "$(cat "$CALLS")" '- другое' "заметки из CHANGELOG"
has "$(cat "$CALLS")" 'release edit v3.0.0-beta1 --draft=false' "публикация черновика"
# Выпуск без `~` — не prerelease.
echo 2.0.1 >"$R/VERSION"
echo $'## [2.0.1] - 2027-01-01\n- x' >>"$R/CHANGELOG.md"
publish v2.0.1 "$T/dist" || fail "стабильный выпуск: $(cat "$LOG")"
grep -q -- --prerelease "$CALLS" && fail "стабильный помечен prerelease"
echo '3.0.0~beta1' >"$R/VERSION"

# Повтор версии — отказ без единой записи. Мутация: не сверять список выпусков → красный.
TAGS='v2.0.0 v3.0.0-beta1' refused "повтор" 'already exists' publish v3.0.0-beta1 "$T/dist"
eq "повтор: вызовы" "$(called release)" ""
# Список не прочитался — это не «выпуска нет».
FAIL='api --paginate' refused "отказ списка" '' publish v3.0.0-beta1 "$T/dist"
eq "отказ списка: вызовы" "$(called release)" ""
# Не сошлись вложения, нет раздела, тег не тот — до GitHub не доходит.
touch "$T/dist/broken"
refused "вложения" '' publish v3.0.0-beta1 "$T/dist"
eq "вложения: вызовы" "$(cat "$CALLS")" ""
rm "$T/dist/broken"
refused "тег" 'file VERSION says' publish v3.0.0-beta2 "$T/dist"
eq "тег: вызовы" "$(cat "$CALLS")" ""
# Отказ на полпути снимает свой черновик. Мутация: убрать trap → красный.
for step in 'release create' 'release edit'; do
    if FAIL="$step" publish v3.0.0-beta1 "$T/dist"; then fail "отказ $step проглочен"; fi
    has "$(cat "$CALLS")" 'release delete v3.0.0-beta1 --yes' "$step: черновик не снят"
done
# Опубликованный не удаляется никогда. Мутация: не смотреть isDraft → красный.
if DRAFT=false FAIL='release edit' publish v3.0.0-beta1 "$T/dist"; then fail "отказ edit проглочен"; fi
grep -q 'release delete' "$CALLS" && fail "удалён опубликованный выпуск"

[[ "$BAD" == 0 ]] && echo "release scripts: ok"
