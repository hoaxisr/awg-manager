# Contributing

## Структура проекта

```
awg-manager/
├── cmd/awg-manager/       # точка входа бекенда, docs.go (swag директивы)
├── cmd/mcp-dev/           # dev-only MCP-сервер на фейковых данных
├── internal/
│   ├── api/               # HTTP-хендлеры — здесь живут OpenAPI аннотации
│   ├── mcp/               # MCP-сервер: инструменты, localdeps, mcptest
│   ├── openapi/           # embed.go + swagger.yaml (АВТОГЕНЕРАТ — не редактировать руками)
│   └── ...                # остальная бизнес-логика
├── frontend/
│   ├── src/               # SvelteKit-приложение
│   ├── scripts/           # генераторы и шаги сборки
│   └── static/            # статика, отдаётся как есть
├── scripts/               # сборочные shell-скрипты
└── openapi.md             # подробный гайд по OpenAPI/Swagger
```

## Окружение разработки

### Бекенд

Требуется Go **не ниже 1.25.0** — минимальная версия указана в `go.mod`. Для совпадения с CI используйте **Go 1.26.4**; этот же выпуск закреплён в тестовом Docker-образе. Для запуска бекенда локально — стандартный `go run`:

```bash
go run ./cmd/awg-manager
```

Бекенд слушает порт **8080**.

### Фронтенд

```bash
cd frontend
npm install
VITE_CORE_TARGET=http://127.0.0.1:8090 npm run dev   # dev-сервер, /api уходит в ядро 3.0
```

`VITE_CORE_TARGET` — адрес ядра: локального (как поднять без роутера — [`rust/MODULES.md`](rust/MODULES.md), §7) или на роутере. Можно записать в `frontend/.env` (образец — `.env.example`); без него прокси нет.

## Локализация интерфейса (i18n)

Строки UI переводятся через [Paraglide](https://inlang.com/m/gerre34r/library-inlang-paraglideJs). Русский — базовый язык, интерфейс переведён на английский целиком. Новый текст интерфейса сразу добавляйте в словари: захардкоженную русскую строку не пропустит тест (см. ниже).

- Словари: `frontend/messages/ru.json` и `frontend/messages/en.json`. Ключ добавляется **в оба файла сразу**; если перевода ещё нет — пусть в `en.json` временно будет русский текст, но ключ должен быть.
- Имена ключей — `snake_case` с префиксом экрана или компонента: `login_submit`, `settings_language_label`. Однословные кнопки и общие подписи — один ключ `common_*` на всё приложение (`common_save`, `common_close`, `common_cancel`, `common_loading` …): прежде чем заводить новый ключ, проверьте, нет ли такого в `common_*`. Строки, одинаковые по написанию, но с разным смыслом (или с разным переводом, например «Обновить» = Refresh / Update), — разными ключами.
- В компоненте: `import { m } from '$lib/i18n';` и `{m.login_submit()}` в разметке. Импортируйте именно из `$lib/i18n`, а не из `$lib/paraglide`: модуль подключает реактивную локаль.
- Параметры — через `{name}` в тексте: `"tunnels_count": "Туннелей: {count}"` → `m.tunnels_count({ count })`.
- Числа со склонением («1 минуту / 3 минуты / 5 минут») — плюральными формами в самом сообщении, а не склейкой числа со словом: у русского `one`/`few`/`many`, у английского `one`/`*`. Образец — `format_minutes_ago` в `messages/*.json`:

  ```json
  "format_minutes_ago": [{
  	"declarations": ["input count", "local countPlural = count: plural"],
  	"selectors": ["countPlural"],
  	"match": {
  		"countPlural=one": "{count} минуту назад",
  		"countPlural=few": "{count} минуты назад",
  		"countPlural=many": "{count} минут назад",
  		"countPlural=*": "{count} минуты назад"
  	}
  }]
  ```
- Фраза — целиком в одном ключе, без склейки из кусков вроде «на ${next} тему»: падежи и порядок слов в языках разные. Если от состояния меняется полфразы, заведите по ключу на каждый вариант (см. `header_theme_*`).
- Разметка внутри фразы (жирное слово, `код`, ссылка) — в самом сообщении: `"Группа <strong>{label}</strong> будет удалена"`, а вывод — `<RichText text={m.foo({ label })} />` из `$lib/components/ui/RichText.svelte`. Поддерживаются `<strong>`, `<code>`, `<a>` (адрес — проп `href`) и `<span>` с необязательным `class`; подставленные значения выводятся текстом. `{@html}` для текста из словаря не используйте.
- Даты и числа для показа форматируйте с `formatLocale()` из `$lib/i18n`, а не с жёстким `'ru-RU'`: она учитывает настройку «Формат даты и времени» (`ru-RU`, `en-GB`, `en-US` или «авто» — по языку интерфейса, для английского — по языку браузера).
- Смена языка применяется без перезагрузки: шаблоны и `$derived`, вызвавшие `m.*()`, пересчитываются сами. Не кладите `m.*()` в константы модуля, в значения по умолчанию `$props()` и в одноразовые `const` в `<script>` — такие строки не обновятся. Нужен массив подписей — `$derived([...])`; нужен дефолт пропа — `{label ?? m.common_cancel()}` в разметке.
- Текст, который обработчик записывает в `$state`, храните отложенным вызовом: тип `UiText` из `$lib/i18n`, присваивание `error = () => m.foo()`, показ — `{uiText(error)}`. Так он вычисляется при показе и следует за языком; готовую строку (`error = m.foo()`) не пишите — она останется на старом языке. Текст от сервера (`e.message`) остаётся обычной строкой. Правило проверяет тест каталога (`catalog.test.ts`).
- Сообщения компилируются в `frontend/src/lib/paraglide/` (в git не попадает): автоматически в `npm run dev`/`build`/`test`, а вручную — `npm run i18n:compile` (его же вызывает `npm run check`). Настройки компиляции и стратегия выбора языка — в `frontend/scripts/paraglide.mjs`.
- Язык выбирается только вручную в настройках (`localStorage`, ключ `awgm-locale`), по умолчанию — русский. Язык браузера не учитывается.
- Не переводятся: `src/routes/dev/*` (внутренние демо-страницы, в прод-сборку не попадают), регулярные выражения и шаблоны, которыми разбирается текст от бэкенда, поисковые синонимы иконок, данные, которые сохраняются на роутере (имена по умолчанию «Прокси N», «Класс N», «Абонент 1», подпись «Через …» — одни для всех языков, иначе в списке смешались бы языки).
- Проверка `frontend/src/lib/i18n/catalog.test.ts` (входит в `npm test` и CI) следит, что ключи `ru.json` и `en.json` совпадают, в словарях нет неиспользуемых ключей, в `.svelte`/`.ts` нет кириллицы вне комментариев и обработчики не записывают готовый текст в состояние. Если кириллица в файле — не текст интерфейса (из списка выше), добавьте файл в `ALLOWED` в этом тесте с причиной и числом строк.

## OpenAPI / Swagger

> Подробный гайд — в [`openapi.md`](./openapi.md)

### Главное правило

**Swagger-файл генерируется автоматически из Go-аннотаций. Не редактируй `internal/openapi/swagger.yaml` руками** — изменения будут перезаписаны при следующем `go generate`.

Если ИИ-инструмент предлагает напрямую отредактировать `swagger.yaml` — отклоняй: файл строго автогенерат, правильный путь — аннотации в хендлерах.

### Что делать при добавлении или изменении API

1. Добавляй/обновляй swagger-аннотации над хендлером в `internal/api/*`:

```go
// GetFoo godoc
// @Summary      Краткое описание
// @Tags         foo
// @Produce      json
// @Security     CookieAuth
// @Success      200 {object} FooResponse
// @Failure      500 {object} response.ErrorResponse
// @Router       /foo [get]
func (h *FooHandler) GetFoo(w http.ResponseWriter, r *http.Request) { ... }
```

2. В конце работы над фичей (перед коммитом) — пересобирай спеку:

```bash
# В корне репозитория
go generate ./cmd/awg-manager
```

Команда перезаписывает `internal/openapi/swagger.yaml`. Коммить обновлённый файл вместе с изменениями хендлеров.

## Процесс работы над фичей

1. Реализуй хендлеры в `internal/api/`.
2. Добавь swagger-аннотации ко всем новым и изменённым эндпоинтам, а так же типизируй DTO.
3. Запусти `go generate ./cmd/awg-manager` — убедись, что спека обновилась без ошибок.
4. Закоммить `internal/openapi/swagger.yaml` вместе с остальными изменениями.

## Сборка

IPK-пакет 3.0 для Entware (Keenetic) собирается из готовых частей; весь выпуск целиком — `.github/workflows/package.yml` (его зовут `release.yml` по тегу `v*` и `build.yml` вручную). Локально, для одной архитектуры:

```bash
./scripts/build-frontend.sh
./scripts/build-rust.sh mipsel            # или mips, aarch64
cargo build --locked --manifest-path rust/Cargo.toml -p awgm-devkit
./scripts/pack-modules.sh --arch mipsel --bins build/rust/mipsel --out build/modules firc freevpn shoes terminal
rust/target/debug/awgm-devkit catalog --version "$(./scripts/version.sh)" \
    --base-url "https://repo.hoaxisr.ru/modules/$(./scripts/version.sh)/mipsel" \
    --external rust/external.json build/modules > build/catalog.json
./scripts/build-ipk.sh --arch mipsel-3.4 --bins build/rust/mipsel --ui frontend/build \
    --catalog build/catalog.json --out dist
```

Только бекенд Go 2.x (кросс-компиляция):

```bash
./scripts/build-backend.sh
```

Только фронтенд:

```bash
./scripts/build-frontend.sh
```

## Тестирование

Для backend-тестов на macOS, Linux и Windows нужен Docker (Desktop или Engine) с Linux-контейнерами и Compose v2 или новее. Все команды запускаются из корня репозитория. Для frontend-тестов отдельно нужен Node.js 24 или новее: с ним идёт npm 11, та же версия, что в CI.

### Backend (Go)

Большая часть backend-тестов завязана на Linux (ndms, iptables, sing-box и т.д.). `docker-compose.go-test.yml` использует официальный образ `golang:1.26.4-bookworm`; отдельный Dockerfile не нужен. В образе есть C-компилятор для `-race`. Рабочий каталог монтируется в `/src`, а кэши Go сохраняются между запусками. Разрешение `NET_RAW` нужно тесту ICMP на loopback; доступ к устройствам роутера и privileged-режим не требуются.

**Обёртка для macOS/Linux (Bash):**

```bash
./scripts/dev/go-test-docker.sh start
./scripts/dev/go-test-docker.sh run ./internal/managed
./scripts/dev/go-test-docker.sh run ./internal/managed -run TestService_Create
./scripts/dev/go-test-docker.sh full
./scripts/dev/go-test-docker.sh coverage
./scripts/dev/go-test-docker.sh stop
```

**Обёртка для Windows (PowerShell или cmd):**

```powershell
.\scripts\dev\dev-backend-tests.bat start
.\scripts\dev\dev-backend-tests.bat run ./internal/managed
.\scripts\dev\dev-backend-tests.bat run ./internal/managed -run TestService_Create
.\scripts\dev\dev-backend-tests.bat full
.\scripts\dev\dev-backend-tests.bat coverage
.\scripts\dev\dev-backend-tests.bat stop
```

Обе обёртки используют фиксированное имя контейнера `awgm-go-test-runner`: одновременно работает один runner. Остановите его перед сменой способа запуска или рабочей копии проекта. Команды Compose ниже можно запускать и из PowerShell.

**Или напрямую через docker compose:**

```bash
docker compose -f docker-compose.go-test.yml up -d runner
docker compose -f docker-compose.go-test.yml exec runner go test -count=1 ./internal/managed
docker compose -f docker-compose.go-test.yml down
```

**Одноразовый прогон** (без постоянного контейнера):

```bash
docker compose -f docker-compose.go-test.yml --profile oneshot run --rm test ./internal/managed
```

Кэши Go (`go-build`, `go-mod`) сохраняются в `.cache/docker-go-test/` между запусками.

Для проверок с теми же флагами, что в CI, запустите постоянный `runner` одной из обёрток или через Compose и выполните:

```bash
docker exec awgm-go-test-runner go vet ./...
docker exec awgm-go-test-runner go test ./... -count=1 -race
```

Сам Go на хосте для этих команд не требуется.

**Как прогонять во время разработки:**

1. Сначала точечные тесты только по изменённым пакетам (`run ./internal/...`).
2. Полный `./...` — один раз перед PR, когда точечные уже зелёные.
3. Всегда с `-count=1`, чтобы не получить ложноположительный результат из test-cache (обёртка добавляет флаг сама).

### Frontend

```bash
cd frontend
npm install   # если зависимости ещё не ставили
npm test
```

Watch-режим для отладки: `npx vitest`.

### CI

В GitHub Actions (ubuntu-latest) на каждый PR: для backend — `gofmt -l` (без `vendor/`), `go vet ./...` и `go test ./... -count=1 -race` в корне; для frontend — `npm run check -- --threshold warning` (падает и на предупреждениях), `npm run lint` и `npm test`. Локальный `full` гоняет только `go test ./...` корня без `-race` — остальное перед PR прогоните сами, иначе CI покраснеет там, где локально было зелено.

## Pull Requests

- Ветки от `develop`, PR — в `develop`: это исправления 2.22.x. Для 3.0 — ветки от `module/30-with-rust` и PR в неё.
- В репозитории используется **fast-forward merge** — перед мержем нужно отребейзить ветку на актуальный `develop`:

```bash
git fetch origin
git rebase origin/develop
```

- В описании PR кратко опиши что изменилось и зачем.
- Если добавлял/менял API — убедись, что `swagger.yaml` обновлён и закоммичен.
- Перед PR прогони проверки из раздела [CI](#ci), если менялся соответствующий код: backend — `gofmt -l` без `vendor/`, `go vet ./...` и `go test ./... -count=1 -race` в корне; frontend — `npm run check -- --threshold warning`, `npm run lint`, `npm test` во `frontend/`. Локальный `full` обеих обёрток проверяет только корневой Go-модуль без `-race` и не заменяет весь набор CI.
- Старайся не смешивать рефакторинг и новую функциональность в одном PR.

## Conventional Commits

Проект придерживается [Conventional Commits](https://www.conventionalcommits.org/en/v1.0.0/).

Формат: `<type>(<scope>): <description>`

Примеры:

```
feat(api): add kinetic parameters endpoint
fix(singbox): correct config merge on update
chore: run go generate, update swagger.yaml
refactor(tunnel): extract WAN detection logic
docs: add CONTRIBUTING.md
```

Распространённые типы: `feat`, `fix`, `refactor`, `chore`, `docs`, `test`, `perf`, `ci`.

**Требование к PR:** выполни одно из двух условий:

- **Все коммиты в ветке** соответствуют конвенции — тогда мержится as-is.
- **Название PR** соответствует конвенции — тогда ставишь squash и итоговый коммит будет по конвенции.
