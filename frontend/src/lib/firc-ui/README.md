# firc-ui — вендор-копия фронта mt-c

Источник: `mt-c/src/frontend/src`, коммит **952b22fd**.
Обновление: `scripts/sync-firc-ui.sh <новый-коммит-mt-c>` из корня репозитория.

## Не скопировано (роль у панели)

`App.svelte`, `main.ts`, `vite-env.d.ts`, `components/AuthPage.svelte`,
`components/InfoDialog.svelte`, `components/layout/AppLayout.svelte`,
`components/layout/HeaderSettings.svelte`, `components/layout/ShortcutsSheet.svelte`,
`components/feedback/SnowField.svelte`, `components/feedback/ScrollToTop.svelte`,
`components/feedback/Toast.svelte`, `data/auth.svelte.ts`, `utils/browser-locale.ts`,
`utils/overlay-scrollbar.ts`, `modules/settings/UpdatePopover.svelte`,
`modules/settings/UpdateLogDialog.svelte`, `assets/` — список синхронизирован с `EXCLUDE` в скрипте.

## Правки панели (`awgm:`)

- `FircUiRoot.svelte`, `awgm-tokens.css` — свои файлы: корень вместо App/AppLayout
  (вкладки панели, без истории браузера, тосты → уведомления панели), токены mt-c
  → переменные панели, сброс классов, совпавших с утилитами Skeleton, слой
  `.firc-ui-layer` (fixed, `--z-modal`) для порталов bits-ui, оверлеев и подсказок:
  z-index mt-c (15–51) внутри страницы проигрывает вкладкам и шапке панели.
- `lib/dnd/draggable.ts` — плашка перетаскивания в `.firc-ui-layer`, а не в body.
- `components/ui/GenericDialog.svelte`, `components/ui/DropdownMenu.svelte` — обёрнуты
  в `Portal` (в mt-c рисуются на месте).
- `utils/fetcher.ts` — база `/api/firc/v1`, без `X-Firc-Token`, 401 → `api.notifyUnauthorized()`.
- `modules/groups/lists.svelte.ts` — поток синхронизации без токена, 401 → сессия панели.
- `data/locale.svelte.ts` — язык из настройки панели.
- `modules/settings/catalogue.ts` — без секции «Обновления»: firc обновляет установщик панели.
- `app.css` — токены на `.firc-ui` вместо `:root`; правила `html`/`body` и
  самодельный скроллбар убраны; шрифты — панели; поиск без крестика только в копии.

Копия не линтится (`eslint.config.js`) и не сканируется Tailwind (`@source not` в `src/app.css`).
Прирост сборки при снятии: +273 КБ gz (+929 КБ несжато).
