#!/bin/sh
# Переносит изменения фронта mt-c между коммитом копии и <to> в frontend/src/lib/firc-ui.
# Конфликты с правками awgm: остаются маркерами --3way — разрешить руками.
set -eu
TO=${1:?usage: sync-firc-ui.sh <mt-c commit>}
MTC=${MTC:-$HOME/buthole/mt-c}
README=frontend/src/lib/firc-ui/README.md
FROM=$(sed -n 's/^Источник: .*коммит \*\*\([0-9a-f]*\)\*\*.*/\1/p' "$README")
EXCLUDE="App.svelte main.ts vite-env.d.ts components/AuthPage.svelte components/InfoDialog.svelte
components/layout/AppLayout.svelte components/layout/HeaderSettings.svelte components/layout/ShortcutsSheet.svelte
components/feedback/SnowField.svelte components/feedback/ScrollToTop.svelte components/feedback/Toast.svelte
data/auth.svelte.ts utils/browser-locale.ts utils/overlay-scrollbar.ts assets
modules/settings/UpdatePopover.svelte modules/settings/UpdateLogDialog.svelte"
set --
for p in $EXCLUDE; do set -- "$@" ":(exclude)src/frontend/src/$p"; done
# --3way берёт исходный блоб из своей базы объектов; правленых awgm: файлов mt-c
# в ней нет — подключаем объекты mt-c на время apply. Результат слияния --3way
# кладёт в индекс.
git -C "$MTC" diff --binary "$FROM" "$TO" -- src/frontend/src "$@" |
	GIT_ALTERNATE_OBJECT_DIRECTORIES="$(git -C "$MTC" rev-parse --path-format=absolute --git-common-dir)/objects" \
		git apply --3way -p4 --directory=frontend/src/lib/firc-ui ||
	# Конфликт — патч применён, маркеры в файлах; иначе — настоящая ошибка.
	git diff --name-only --diff-filter=U | grep -q . || exit 1
# Блобы, которые есть в базе mt-c, git в нашу не пишет, а индекс на них ссылается
# (при конфликте — и стадии 1/3): без копии git add и git commit падают «invalid object».
missing() {
	git ls-files -s -- frontend/src/lib/firc-ui | cut -d' ' -f2 | git cat-file --batch-check | sed -n 's/ missing$//p'
}
for oid in $(missing); do
	git -C "$MTC" cat-file blob "$oid" | git hash-object -w --stdin >/dev/null
done
# Сбой cat-file в конвейере не виден: hash-object молча пишет то, что успел получить.
LEFT=$(missing)
[ -z "$LEFT" ] || { echo "не скопированы блобы из $MTC:" $LEFT >&2; exit 1; }
sed -i "s/коммит \*\*$FROM\*\*/коммит **$(git -C "$MTC" rev-parse --short=8 "$TO")**/" "$README"
echo "firc-ui: $FROM → $TO; проверь новые совпадения с Skeleton (npm test) и метки awgm:"
git diff --name-only --diff-filter=U | sed 's/^/конфликт: /'
