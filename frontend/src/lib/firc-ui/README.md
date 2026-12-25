# firc-ui — вендор-копия фронта mt-c

Источник: `mt-c/src/frontend/src`, коммит **1de53ecb**.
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
  → переменные панели, сброс классов (и их `::before`/`::after`), совпавших с утилитами
  Tailwind, Skeleton и с классами панели — полноту держит `skeletonClassGuard.test.ts`;
  состояния `.chip` панели исключают копию сами (`src/app.css`), слой
  `.firc-ui-layer` (fixed, `--z-modal`) для порталов bits-ui, оверлеев и подсказок:
  z-index mt-c (15–51) внутри страницы проигрывает вкладкам и шапке панели.
- `data/tunnels-bridge.svelte.ts` (свой файл) и `modules/tunnels/TunnelsView.svelte` — стор
  туннелей в мост, как у групп: панель спрашивает о несохранённых правках перед уходом
  с вкладки (`hasUnsavedFircUi` в `FircUiRoot`).
- `modules/settings/settings.svelte.ts` — перезапуск после смены веб-порта firc ждёт
  демон через прокси, а не уводит браузер на страницу firc.
- `components/layout/PageControls.svelte`, `modules/settings/SettingsView.svelte` — липкая
  панель `top: var(--app-header-height)`, под шапкой панели.
- `lib/dnd/draggable.ts` — плашка перетаскивания в `.firc-ui-layer`, а не в body.
- `components/ui/GenericDialog.svelte`, `components/ui/DropdownMenu.svelte` — обёрнуты
  в `Portal` (в mt-c рисуются на месте).
- `modules/groups/components/GroupIcon.svelte` — чёрные значки реестра выворачиваются в
  белые только на тёмной теме: у mt-c светлой нет.
- `components/ui/Kbd.svelte` — цвета клавиш из токенов: на светлой теме текст был тёмным на тёмном.
- `utils/fetcher.ts` — база `/api/firc/v1`, без `X-Firc-Token`, 401 → `api.notifyUnauthorized()`.
- `modules/groups/lists.svelte.ts` — поток синхронизации без токена, 401 → сессия панели.
- `data/locale.svelte.ts` — язык из настройки панели.
- `modules/settings/catalogue.ts` — без секции «Обновления»: firc обновляет установщик панели.
- `app.css` — токены на `.firc-ui` вместо `:root`; правила `html`/`body` и
  самодельный скроллбар убраны; шрифты — панели; поиск без крестика только в копии.

Глобальные правила копии (`:global(...)`, её `.css`) после сборки привязываются к
`.firc-ui` плагином PostCSS `src/lib/firc-ui-scope.ts` (`vite.config.ts`) — иначе
`.confirm`, `.footer`… перекрашивают одноимённые классы панели.

Копия не линтится (`eslint.config.js`) и не сканируется Tailwind (`@source not` в `src/app.css`).
