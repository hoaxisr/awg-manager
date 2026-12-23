# Модуль `mcp` — описание поведения

Go-источник: `internal/mcp/`, `internal/storage/mcp_keys.go`, `internal/api/mcp_keys.go`,
`internal/server/server_routes.go` (`registerMcpRoutes`) — справочник. Статус: принято; Q1–Q10 решены.

## Назначение

ИИ-агент (Claude, Cursor и т.п.) подключается к роутеру по протоколу MCP и управляет туннелями и
маршрутизацией теми же действиями, что и панель. Для доступа нужен отдельный ключ: владелец выпускает и
отзывает его в панели. Ключ бывает полным или «только чтение».

Почему модуль, а не часть ядра: `rmcp` увеличивает ядро для mipsel с 2 298 576 до 3 543 988 байт при
бюджете 3 145 728. Отдельный бинарь-прототип с `rmcp` и двумя инструментами занимает 2 232 420 байт
(mipsel). Размеры измерены на прототипе 2026-12-21, на роутере он не запускался.

## Поведение

### Адрес MCP

- **B47** — пока транспорта MCP нет, адрес не обслуживается: `/api/m/mcp/rpc` получает тот же 404
  `not_found`, что и любой незнакомый путь, с ключом и без, включён модуль или нет. Ключ не читается.
  B1–B11 и B37 начнут действовать вместе с транспортом: наполовину работающий адрес не выдаётся.
- **B1** — модуль по умолчанию выключен. Пока он выключен, адрес MCP отвечает 404 `not_found` и не
  подсказывает, что существует. Источник: `internal/mcp/auth.go:106`, `TestMcpEnabled_DefaultFalse`.
- **B2** — у включённого модуля адрес MCP требует ключ. Сессия панели ключ не заменяет, настройка входа в
  панель не влияет. Источник: `TestMcpEndpoint_UnauthorizedWithoutValidKey`.
- **B3** — ключ берётся из единственного заголовка `Authorization: Bearer <ключ>`; регистр схемы не
  важен. Если заголовка нет, их два, схема другая или ключ пустой, запрос считается запросом с неверным
  ключом. Источник: `auth.go:194`.
- **B4** — на неверный ключ ответ 401 с `WWW-Authenticate: Bearer`; до инструментов запрос не доходит.
  Источник: `auth.go:176`.
- **B5** — тот же адрес со слэшем на конце ведёт себя так же. Источник:
  `TestMcpEndpoint_TrailingSlashIsGuarded`.
- **B6** — запрос без ключа к `…/.well-known/…` под адресом MCP получает 404 и попыткой входа не
  считается: строки об отказе в журнале нет. Источник: `auth.go:231`,
  `TestKeyMiddleware_OAuthDiscoveryIsNotAFailedKey`.
- **B7** — сессий MCP нет: каждый запрос самостоятелен, в ответ приходит обычный JSON. Источник:
  `internal/mcp/server.go:78`.
- **B37** — запрос с заголовком `Origin` получает 403 `forbidden`, даже с верным ключом: так приходит
  чужая страница, а не клиент MCP. Строки в журнале об этом нет. Поведение новое: Go такой запрос
  принимает (Q6).
- **B8** — вызов инструмента длится не дольше 60 с, затем обрывается с отказом, где сказано, что
  изменение могло примениться. Источник срока: `internal/server/server_routes.go:1234`. Текст про
  изменение новый (§1 контракта: после тайм-аута перечитать, а не повторять).
- **B9** — остановка модуля обрывает идущие вызовы. Источник: `server.go:100`,
  `TestCallDeadline_ShutdownCancelsInFlightCalls`.
- **B10** — каждый вызов инструмента пишет в журнал одну строку `I`: имя настоящего инструмента, имя
  ключа, область, исход, миллисекунды. Ни ключа, ни аргументов в ней нет. Источник:
  `server_routes.go:1488`.
- **B11** — на серию отказов по ключу в журнале одна строка `W`, без присланного значения. Серию
  заканчивает успешный вход. Источник: `auth.go`, `KeyMiddleware`; в Go строку ограничивает время (Q3).

### Ключи

- **B12** — в имени ключа 1–64 символа, управляющих и невидимых нет (тот же список, что у видимых
  строк манифеста, `MODULES.md` §3), пробелы по краям срезаются. На негодное имя ответ 400
  `mcp.invalid_name`, файл не меняется. Источник: `internal/storage/mcp_keys.go:262`; невидимые —
  поведение новое.
- **B13** — ключ состоит из `awgm_` и 32 случайных байт в hex. Открытый текст виден один раз, в ответе на
  создание; в файле лежит только SHA-256. Источник: `mcp_keys.go:346`,
  `TestMcpKeyStore_PlaintextNeverPersisted`.
- **B14** — список идёт в порядке создания; ни ключа, ни хэша в нём нет. Источник: `mcp_keys.go:327`.
- **B15** — отзыв удаляет ровно названный ключ, следующий запрос с ним получает 401. На неизвестный id
  ответ 404 `not_found`, файл не меняется. Источник: `mcp_keys.go:386`.
- **B16** — если файл не записался, ответ 500 `internal` и строка `E`, а ключи и настройка остаются
  прежними: новый ключ не действует, отзываемый действует. Источник: `TestMcpKeyStore_CreateRollsBackOnSaveFailure`,
  `…_RevokeRollsBackOnSaveFailure`.
- **B17** — присланный ключ сверяется по SHA-256. Источник: `mcp_keys.go:411`.
- **B18** — если `readOnly` при создании не указан, ключ полный
  (`TestMcpKeys_CreateDefaultsToFullAccess`). В файле поле обязательно: без него файл не загружается, и
  ключ не становится полным незаметно.
- **B19** — после создания и отзыва публикуется `mcp.keys`, после смены настройки публикуется
  `mcp.settings`. Настройка не изменилась или в запросе отказано — события нет. Источник: `TestMcpKeys_MutationsPublishInvalidation`.
- **B20** — время последнего вызова ключа видно в списке; хранится только в памяти (§5 контракта).
  Отмечать его будет транспорт: пока вызовов нет, поля в списке нет.

### Область ключа

- **B21** — ключу «только чтение» отказано в любом инструменте, который не помечен как чтение. Отказ
  приходит до запуска, с текстом «ничего не изменено». Источник: `internal/mcp/scope.go:100`.
- **B22** — ему же отказано в чтениях, отдающих приватные ключи и пароли; причина в тексте своя.
  Источник: `scope.go:120`.
- **B23** — отказ по области приходит результатом инструмента с `isError`, а не ошибкой протокола, чтобы
  модель видела причину. Источник: там же.
- **B24** — если у читающего инструмента опасный аргумент (немаскированный журнал), отказывает
  модуль-владелец: область ключа приходит к нему с вызовом. Источник:
  `TestScope_ReadOnlyKeyGetsMaskedLogsOnly`.

### Каталог

- **B25** — `tools/list` отдаёт частые инструменты в заданном порядке (без схемы ответа), затем
  `describe_tool`, `call_read_tool`, `call_change_tool`, `call_sensitive_tool`. Инструмент
  неустановленного модуля в списке отсутствует. Источник: `internal/mcp/compact.go:130`.
- **B26** — имя каждого инструмента названо в описании ровно одного `call_*`; порядок алфавитный.
  Источник: `TestCompact_EveryToolIsIndexedUnderExactlyOneTier`.
- **B27** — чтение идёт через `call_read_tool`, обратимая запись через `call_change_tool`. Необратимая
  запись, выдача секретов и инструмент без аннотации идут через `call_sensitive_tool`. Источник:
  `compact.go:104`.
- **B28** — `describe_tool` отдаёт описание, схему аргументов и нужный `call_*` для 1–8 имён; неизвестные
  имена возвращает отдельным списком. Источник: `compact.go:341`.
- **B29** — вызов через чужой `call_*` отказан, даже если тот строже нужного; в тексте назван правильный.
  Источник: `compact.go:391`.
- **B30** — на негодное тело `call_*`, неизвестное имя или `arguments` не объектом приходит отказ, ничего
  не запускается. Присланные аргументы в отказ не попадают: в них бывает конфигурация с ключом.
  Источник: `TestCompact_BadProxyRequestsAreRefused`.
- **B31** — инструмент вне списка вызывается и своим именем. Источник:
  `TestCompact_UnlistedToolIsStillCallableByName`.
- **B32** — срок, область ключа и журнал видят имя настоящего инструмента, а не `call_*`. Источник:
  `TestMcpEndpoint_ReadOnlyKeyThroughCompactProxies`.
- **B33** — если владелец отверг аргументы (400 `invalid_body`), к отказу приложена их схема. Источник:
  `compact.go:405`.
- **B34** — инструкции сервера объясняют, что перечислены не все инструменты. Источник: `compact.go:96`.
- **B35** — имя, которое назвали два инструмента, и служебное имя в каталог не попадают; остальные
  инструменты работают, не принятые имена каталог возвращает для строки `W`. Из двух одноимённых не
  берётся ни один: порядок списка ядра не задан, и чужой инструмент не должен подменить свой.
  Поведение новое: в Go все инструменты в одном бинаре. В выпуске такого не бывает: уникальность имён
  проверяет тест сборки по всем `mcp.json` (Q5).
- **B36** — ответ `tools/list` занимает не больше 16 КиБ. Источник: `internal/mcp/compact_test.go:22`.
- **B38** — ответы, которые модуль собирает сам (`describe_tool`, отказ `call_*`, отказ по области),
  несут `resultType: "complete"`; клиенту протокола старше `2026-07-28` поле не уходит. Источник:
  #1456, `TestTextResult_ResultTypeWithoutInitialize`, `TestCompact_ResultTypeMatchesTheServer`,
  `TestScope_RefusalCarriesResultType`. Первую часть держит код крейта. Вторая — требование к
  транспорту: ответы уходят через `ServerHandler` из `rmcp`, и он сам снимает поле для прежних версий;
  тест на обе версии пишется вместе с транспортом.
- **B39** — инструменты сторонних модулей (`x-…`) в каталог не берутся и чужие имена не занимают: их
  аннотациям нельзя верить на слово, а по ним решается область ключа. Источник: Q5.

## Старт, остановка, удаление

- **B44** — старт (`MODULES.md` §4): файл данных → сокет `AWGM_MODULE_SOCK` (старый файл сокета
  снимается, права 0600) → `GET /events` до `connected` → `POST /ready` `{"version","contract"}`.
  Файла данных нет — значения по умолчанию, и до первой правки он не создаётся. В системе модуль
  ничего не создаёт, приводить нечего. Каталог из `GET /mcp/tools` (и его пересборка по `connected`
  и `module.changed`) встанет перед `ready` вместе с ручкой в ядре.
- **B40** — запрос прокси с `Awgm-Core-Version` не своей версии получает 409 `version_mismatch`.
  Источник: `MODULES.md` §4; образец — `awgm-mod-hello`.
- **B41** — на 409 `version_mismatch` от `POST /ready` модуль выходит с кодом 78, на любой другой отказ
  или обрыв — с кодом 75. Источник: `MODULES.md` §4.
- **B42** — запуск с аргументом `uninstall` выходит с кодом 0 сразу: вне своих каталогов модуль ничего
  не менял. Ни сокета, ни `core.sock` для этого не нужно. Источник: `MODULES.md` §4, «Удаление».
- **B45** — по SIGTERM модуль закрывает сокет и выходит с 0; снимать нечего, файл сокета удаляет
  ядро. Идущие вызовы инструментов обрывает B9.
- Удаление модуля: дополнительно ничего (B42).
- **B46** — код 78: файл данных не читается, битый или новее (файл не трогается), нет переменной
  окружения или сокет модуля не открылся. Код 75: поток событий ядра не восстановился. Отказ
  `ready` — B41. Кода 69 нет: без других модулей каталог короче, но модуль работает.
- Строки журнала — только через `awgm_proto::log` (`src/log.rs`, как у `hello`).

## Манифест и страница

Манифест (`MODULES.md` §3): `name` `mcp`; `bin` `awgm-mod-mcp`; `requires` — `{"modules":[],"kmod":false}`;
`resources` — `["mcp.keys","mcp.settings"]`; `streams` — `[]`; `schema` — 1. Остальное появляется
вместе с тем, что его использует:

| Поле | Сейчас | Станет | Когда |
|---|---|---|---|
| `capabilities` | `[]` | `["mcp.tools"]` | права нет в закрытом списке `awgm-proto` |
| `public` | `[]` | `["/api/m/mcp/rpc"]` | с транспортом (B47) |
| `menu`, `ui.routes` | `[]` | пункт в разделе `system` на `/system/mcp` | со страницей (B43) |

- **B43** — страница ключей (в 2.x — карточка «MCP-сервер» в настройках,
  `frontend/src/lib/components/settings/McpCard.svelte`): включить и выключить модуль; список ключей с
  именем, областью, временем создания и последнего вызова; выпустить ключ — открытый текст показан
  один раз; отозвать ключ. Список перечитывается по `mcp.keys` и `mcp.settings`, без опроса.

## Данные

- Файл данных, `schema` 1: `enabled` (`false`); `keys[]` — `id`, `name`, `hash`, `createdAt`
  (unix-время, с), `readOnly`.
- `owned`: нет.
- Только в памяти: время последнего вызова ключа, каталог.
- Секреты: открытый текст ключа виден только в ответе на создание (действие «Создать ключ»).

## API и события

- `GET /api/m/mcp/settings` → `{"enabled"}`; `PUT` — то же тело, 204.
- `GET /api/m/mcp/keys` → массив `{"id","name","createdAt","readOnly","lastUsedAt"?}`.
- `POST /api/m/mcp/keys` `{"name","readOnly"?}` → 201, запись ключа и поле `key` с открытым текстом.
- `DELETE /api/m/mcp/keys/{id}` → 204.
- `POST /api/m/mcp/rpc` — адрес MCP; вместе с транспортом (B47).
- Доменные коды: `mcp.invalid_name`.
- `resources`: `mcp.keys`, `mcp.settings` (B19). `streams`: нет.
- `public`: `/api/m/mcp/rpc` — у агента нет сессии панели, его пускает ключ (B2).
- Транспорт (`rmcp`, streamable HTTP): `legacy_session_mode = false`, `json_response = true` (B7) и своя
  настройка `allowed_hosts` — по умолчанию принимается только loopback, а клиент приходит с именем
  роутера. Своих фоновых таймеров `rmcp` в этом наборе features не заводит (проверял сопровождающий по
  исходникам).

## Что нужно от ядра

- Право `mcp.tools` (`MODULES.md` §9, в коде ещё нет) — единственное. Прав на туннели, NDMS и
  `tunnels.write` модулю не нужно.
- `GET /mcp/tools` → инструменты всех владельцев, включая `core`: владелец, имя, описание, схема
  аргументов, аннотации `readOnly`, `destructive`, `credentials`.
- `POST /mcp/tools/{владелец}/{имя}` `{"scope":"read"|"full","arguments":{…}}` → ответ владельца.
  `scope` обязателен; при `read` ядро само отказывает инструменту без `readOnly` или с `credentials`.
  Проверка в модуле (B21, B22) остаётся: отказ приходит до вызова и называет причину.
- Пути `public` (начнут действовать вместе со входом в панель):
  - `Authorization` ядро передаёт как есть и ключ MCP ключом панели не считает, `Cookie` срезает (Q1);
  - запрос без `Origin` проходит: клиент MCP — не страница браузера;
  - `/api/m/mcp/rpc` покрывает себя и `/api/m/mcp/rpc/…` (B5, B6), но не `/api/m/mcp/rpcx`;
  - запрос с именем KeenDNS в `Host` проходит: сейчас ядро отказывает не-IP и не-`localhost`
    (`MODULES.md` §4), а клиент снаружи приходит с этим именем. Это сделает сопровождающий в ядре
    вместе со входом в панель.
- Через KeenDNS `Authorization`, скорее всего, приходит пустым: nginx прошивки 5.2 ставит его пустым
  (по конфигу, запросом не проверено). Вероятно, ключ придётся принимать и в отдельном заголовке;
  кода под это нет, пока сопровождающий не проверит.
- Формы RCI: нет.
- Вне своих каталогов: ничего.
- Исполнители: нет.
- Клиенты MCP ищут OAuth по `/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server`,
  `/.well-known/openid-configuration` в корне сайта: ядро отвечает на них JSON 404, а не страницей
  панели (`server_routes.go:1533`).

## Инструменты 2.x

Всего 117: чтений 45, чтений с секретами 3, обратимых записей 58, необратимых
11. Владелец `core` — 32, `firc` — 8, не назначен — 77 (sing-box 51, маршрутизация 26): владелец появляется вместе с переносом
функции (Q10).

Как считали: `develop` на 684e520ef, `mcp.NewServer` из `internal/mcp` с фейком `mcptest`, ответ
`tools/list` без компактного каталога; область — из аннотаций и `credentialTools` (`scope.go`). Число
совпадает с числом вызовов `mcp.AddTool` в коде вне тестов. Теста на полноту в крейте нет: сверить
таблицу можно только с кодом Go, а привязывать к нему крейт незачем — после переноса источником имён
станут `mcp.json` владельцев.

Область: «чтение» идёт через `call_read_tool` и доступно ключу «только чтение»; «секреты» и
«необратимая запись» — через `call_sensitive_tool`; «запись» — через `call_change_tool`. «Да» — даёт
названный владелец; имена и аргументы закрепит его описание.

| Инструмент | Владелец | Область | Переносится |
|---|---|---|---|
| `add_dns_route` | — (Q10) | запись | с функцией: маршрутизация |
| `add_firc_rule` | firc | запись | да |
| `add_server_peer` | core | запись | да |
| `add_singbox_dns_rewrite` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `add_singbox_ruleset` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `add_singbox_rule` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `add_singbox_subscription_server` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `add_singbox_tunnel` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `add_static_route` | — (Q10) | запись | с функцией: маршрутизация |
| `apply_singbox_staging` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `apply_singbox_user_config` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `assign_device_policy` | — (Q10) | запись | с функцией: маршрутизация |
| `check_ip` | core | чтение | да |
| `control_firc` | firc | запись | да |
| `control_singbox` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `control_tunnel` | core | запись | да |
| `create_access_policy` | — (Q10) | запись | с функцией: маршрутизация |
| `create_singbox_outbound_group` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `create_singbox_subscription_group` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `create_singbox_subscription` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `create_tunnel` | core | запись | да |
| `create_wireguard_server` | core | запись | да |
| `delete_access_policy` | — (Q10) | необратимая запись | с функцией: маршрутизация |
| `delete_singbox_dns_rewrite` | — (Q10) | необратимая запись | не один в один: модуль движка опишет свои |
| `delete_singbox_ruleset` | — (Q10) | необратимая запись | не один в один: модуль движка опишет свои |
| `delete_singbox_rule` | — (Q10) | необратимая запись | не один в один: модуль движка опишет свои |
| `delete_singbox_subscription` | — (Q10) | необратимая запись | не один в один: модуль движка опишет свои |
| `delete_singbox_tunnel` | — (Q10) | необратимая запись | не один в один: модуль движка опишет свои |
| `discard_singbox_staging` | — (Q10) | необратимая запись | не один в один: модуль движка опишет свои |
| `discard_singbox_user_config` | — (Q10) | необратимая запись | не один в один: модуль движка опишет свои |
| `exclude_singbox_subscription_servers` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `explain_route` | — (Q10) | чтение | с функцией: маршрутизация |
| `export_tunnel_config` | core | секреты | да |
| `get_diagnostics` | core | чтение | да |
| `get_dns_route` | — (Q10) | чтение | с функцией: маршрутизация |
| `get_firc_events` | firc | чтение | да |
| `get_firc_group` | firc | чтение | да |
| `get_firc_status` | firc | чтение | да |
| `get_keendns_cloud` | core | чтение | да |
| `get_logs` | core | чтение | да |
| `get_monitoring_matrix` | core | чтение | да |
| `get_pingcheck_logs` | core | чтение | да |
| `get_server_peer_config` | core | секреты | да |
| `get_singbox_outbound` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `get_singbox_router_status` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `get_singbox_staging` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `get_singbox_user_config` | — (Q10) | секреты | не один в один: модуль движка опишет свои |
| `get_system_status` | core | чтение | да |
| `get_tunnel` | core | чтение | да |
| `get_wireguard_server` | core | чтение | да |
| `list_access_policies` | — (Q10) | чтение | с функцией: маршрутизация |
| `list_client_routes` | — (Q10) | чтение | с функцией: маршрутизация |
| `list_connections` | core | чтение | да |
| `list_devices` | — (Q10) | чтение | с функцией: маршрутизация |
| `list_dns_routes` | — (Q10) | чтение | с функцией: маршрутизация |
| `list_firc_tunnels` | firc | чтение | да |
| `list_geo_files` | — (Q10) | чтение | с функцией: маршрутизация |
| `list_managed_servers` | core | чтение | да |
| `list_policy_interfaces` | — (Q10) | чтение | с функцией: маршрутизация |
| `list_routing_targets` | — (Q10) | чтение | с функцией: маршрутизация |
| `list_server_peers` | core | чтение | да |
| `list_singbox_awg_outbounds` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `list_singbox_connections` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `list_singbox_dns_rewrites` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `list_singbox_dns_rules` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `list_singbox_dns_servers` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `list_singbox_outbounds` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `list_singbox_rulesets` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `list_singbox_rules` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `list_singbox_subscriptions` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `list_singbox_tunnels` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `list_static_routes` | — (Q10) | чтение | с функцией: маршрутизация |
| `list_tunnels` | core | чтение | да |
| `list_wireguard_server_options` | core | чтение | да |
| `move_singbox_rule` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `refresh_singbox_subscription` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `remove_dns_route` | — (Q10) | необратимая запись | с функцией: маршрутизация |
| `remove_firc_rule` | firc | необратимая запись | да |
| `remove_static_route` | — (Q10) | необратимая запись | с функцией: маршрутизация |
| `replace_tunnel_config` | core | запись | да |
| `restore_singbox_subscription_servers` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `run_diagnostics_with_restart` | core | запись | да |
| `run_diagnostics` | core | чтение | да |
| `run_pingcheck` | core | запись | да |
| `run_tunnel_diagnostics` | core | чтение | да |
| `save_singbox_user_config` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_access_policy_interface` | — (Q10) | запись | с функцией: маршрутизация |
| `set_client_route_enabled` | — (Q10) | запись | с функцией: маршрутизация |
| `set_client_route` | — (Q10) | запись | с функцией: маршрутизация |
| `set_dns_route_enabled` | — (Q10) | запись | с функцией: маршрутизация |
| `set_server_peer_enabled` | core | запись | да |
| `set_singbox_dns_server_detour` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_singbox_outbound_group_members` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_singbox_route_final` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_singbox_router_mode` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_singbox_router_settings` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_singbox_rule_outbound` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_singbox_ruleset_detour` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_singbox_subscription_active_member` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_singbox_subscription_enabled` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_singbox_subscription_mode` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_singbox_subscription_settings` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `set_static_route_enabled` | — (Q10) | запись | с функцией: маршрутизация |
| `set_wireguard_server_access` | core | запись | да |
| `set_wireguard_server_enabled` | core | запись | да |
| `set_wireguard_server_obfuscation` | core | запись | да |
| `singbox_delay_check` | — (Q10) | чтение | не один в один: модуль движка опишет свои |
| `sync_firc_group` | firc | запись | да |
| `test_connectivity` | core | чтение | да |
| `update_access_policy` | — (Q10) | запись | с функцией: маршрутизация |
| `update_dns_route` | — (Q10) | запись | с функцией: маршрутизация |
| `update_geo_files` | — (Q10) | запись | с функцией: маршрутизация |
| `update_singbox_dns_rewrite` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `update_singbox_rule` | — (Q10) | запись | не один в один: модуль движка опишет свои |
| `update_static_route` | — (Q10) | запись | с функцией: маршрутизация |
| `update_tunnel_settings` | core | запись | да |
| `update_wireguard_server` | core | запись | да |

## Отбрасывается (совместимость, legacy)

- `mcp_keys.json` версий 1 и 2, выбор версии при записи (`mcp_keys.go`, `fileVersionFor`): ключи 2.x в
  3.0 не переносятся, их выпускают заново.
- Карантин битого файла и восстановление из `.bak` (`mcp_keys.go`, `restoreLocked`): по §5 битый файл не
  трогаем.
- Запись времени последнего вызова на флеш раз в час (`mcp_keys.go:460`): по §5 наблюдаемое живёт только
  в памяти. После перезапуска модуля время пустое.
- Ленивая сборка сервера (`lazyHandler`): неиспользуемый модуль не ставят.
- Ключ в base64url: теперь hex, чтобы не брать лишнюю зависимость. Для клиента это непрозрачная строка.
- `resource_metadata` в `WWW-Authenticate`: указывал на документ, которого нет.
- Блокировка по IP после неудачных ключей (`auth.go:133`): ключ содержит 256 случайных бит, перебирать
  его бессмысленно (Q3).
- Ресурс `awgm://openapi` (`server.go:59`): аргументы инструментов даёт `describe_tool` (Q8).

## Спорные места

- **Q1** — ключ не доходит до модуля. Где: `MODULES.md` §4 — прокси срезает `Authorization`. Чем грозит:
  MCP в модуле невозможен. Варианты: (а) на путях `public` заголовок не срезается; (б) ключи проверяет
  ядро. Рекомендация: (а) — ядро не узнаёт о чужих ключах. Решение: (а): на `public` ядро передаёт
  `Authorization` как есть, `Cookie` срезает; `/rpc` покрывает `/rpc/…`, но не `/rpcx`. Через KeenDNS
  заголовок, скорее всего, не дойдёт (nginx прошивки 5.2), и ключ придётся принимать ещё и в
  отдельном заголовке — проверка за сопровождающим, кода под это нет.
- **Q2** — инструменты других модулей. Где: `MODULES.md` §0 — запросов модуль → модуль нет. Чем грозит:
  MCP видит только туннели, без маршрутизации, sing-box и серверов. Варианты: (а) вызовы через ядро;
  (б) MCP в ядре рукописным слоем без `rmcp`: в прототипе около 42 КБ, но протокол придётся вести самим;
  (в) только туннели. Рекомендация: (а) — проверка, маскирование и события остаются у владельца.
  Решение: (а): право `mcp.tools`, `GET /mcp/tools` и `POST /mcp/tools/{владелец}/{имя}` на `core.sock`
  («Что нужно от ядра»; `MODULES.md` §9).
- **Q3** — перебор ключей. Где: `auth.go:22`, `auth.go:133`. Go считает неудачи по IP клиента и на время
  блокирует, а отказы через обратный прокси пишет в журнал раз в минуту. Модуль адреса клиента не видит,
  и оба правила — по времени. Варианты: (а) без блокировки: ключ — 256 случайных бит, перебор
  бессмыслен; журнал — одна строка `W` на серию отказов, до следующего успешного входа; (б) ядро
  передаёт адрес клиента заголовком, блокировка как в Go. Рекомендация: (а). Решение: (а).
- **Q4** — запись туннелей. Где: `MODULES.md` §1 — `tunnels.write` это создание выключенного туннеля и
  правка только своих. Чем грозит: `control_tunnel`, `replace_tunnel_config` и
  `update_tunnel_settings` на это право не ложатся. Варианты: (а) расширить `tunnels.write` до ручек
  публичного API; (б) только чтение; (в) эти инструменты даёт ядро как владелец. Рекомендация: (в) —
  туннели пользователя меняет ядро. Решение: (в): инструменты туннелей даёт `core`, `tunnels.write` не
  расширяется и модулю MCP не нужно.
- **Q5** — инструменты разных модулей (B35, B39). Где: сторонние модули `x-…` не входят в сборку, и тест
  выпуска их не видит. Чем грозит: совпавшее имя, а аннотациям чужого модуля нельзя верить на слово.
  Варианты: (а) уникальность имён модулей выпуска проверяет тест сборки по всем `mcp.json`,
  инструменты `x-…` не берутся; (б) имя получает префикс модуля. Рекомендация: (а) — имена
  инструментов 2.x сохраняются. Решение: (а), в первой версии; свои инструменты модуль описывает в
  `mcp.json`. Из двух одноимённых не берётся ни один (B35).
- **Q6** — запрос с заголовком `Origin`. Go его принимает. Клиенты MCP — не страницы браузера, `Origin`
  означает чужую страницу. Варианты: (а) 403; (б) принимать. Рекомендация: (а). Решение: (а).
- **Q7** — журнал и диагностика ядра (`get_logs`, `get_system_status`): на `core.sock` ручек нет,
  «настройки ядра модулю не отдаются». Варианты: (а) право на чтение журнала, уже маскированного;
  (б) этих инструментов нет; (в) их даёт ядро как владелец. Рекомендация: (в) — без журнала агент не
  объяснит отказ. Решение: (в): журнал, состояние системы, диагностику и проверки связи даёт `core`
  через `mcp.tools`, отдельных ручек и прав модулю не нужно.
- **Q8** — ресурс `awgm://openapi` (`server.go:59`): вся схема API одним документом. В 3.0 схема — по
  фрагменту у модуля. Варианты: (а) не переносить; (б) отдавать фрагменты. Рекомендация: (а) —
  аргументы даёт `describe_tool`. Решение: (а).
- **Q9** — адрес: в Go `/mcp`, здесь `/api/m/mcp/rpc`; настройки клиентов придётся править. Варианты:
  (а) новый адрес; (б) ядро отдаёт `/mcp` этому модулю. Рекомендация: (а) — ключи всё равно новые.
  Решение: (а).
- **Q10** — владелец 77 инструментов не назван: списки маршрутов (DNS, статические, по клиентам),
  политики доступа, устройства, `explain_route`, гео-файлы и всё sing-box. Где: `MODULES.md` §9
  перечисляет у `core` туннели, серверы, журнал, состояние, диагностику, проверки связи и KeenDNS.
  Чем грозит: у модуля MCP этих инструментов не будет, пока никто их не даёт. Варианты: (а) владельца
  называет описание того модуля, который берёт подсистему (sing-box — вместе с вопросом, заменяет ли
  его `shoes`), а таблица дополняется тогда; (б) маршрутные списки и политики NDMS тоже отдать `core`.
  Рекомендация: (а) — модулю MCP перечень владельцев не нужен, он берёт то, что отдаёт
  `GET /mcp/tools`. Решение: (а): инструмент даёт тот модуль, который
  забирает себе саму функцию, и появляется он вместе с ней; заранее все 77 не расписываются.
  Инструменты sing-box один в один не переезжают: модуль движка опишет свои. `list_connections` —
  `core`.

Ещё не написано: транспорт MCP и адрес (B1–B11, B37 — код допуска есть, к сокету не подключён),
каталог из ядра и вызов инструментов (после ручек `mcp.tools`), страница (B43), приём ключа в своём
заголовке (после проверки на роутере).
Не выяснено: как модуль узнаёт выбранный движок, от которого в 2.x зависит список частых инструментов
(B25; `GET /exclusive` модулю без `exclusive` отвечает 403); доходит ли `Authorization` через KeenDNS
(скорее нет, Q1); какие версии протокола нужны клиентам; сколько памяти модуль занимает на mipsel (прототип на arm64 —
1,4 МБ RSS в простое).

## Учёт Go-тестов

Тесты самого MCP — построчно:

| Go-тест | Итог |
|---|---|
| `TestMcpKeys_CreateListRevoke` | перенесён: B13–B15 |
| `TestMcpKeys_Validation` | перенесён: B12 |
| `TestMcpKeys_StorageErrorsSurfaceAs500` | перенесён: B16 |
| `TestMcpKeys_MutationsPublishInvalidation` | перенесён: B19 |
| `TestMcpKeys_CreateReadOnlyKey` | перенесён: B13, B18 |
| `TestMcpKeys_CreateDefaultsToFullAccess` | перенесён: B18 |
| `TestKeyMiddleware_LoopbackSkipsThrottle` | не нужен: блокировки нет (Q3) |
| `TestKeyMiddleware_LanClientStillThrottled` | не нужен: блокировки нет (Q3) |
| `TestKeyMiddleware_Matrix` | перенесён: B1, B2, B4 (код ответа — с адресом) |
| `TestKeyMiddleware_EnabledNil` | не нужен: `enabled` всегда есть |
| `TestKeyMiddleware_VerifyNil` | не нужен: проверка всегда есть |
| `TestKeyMiddleware_DuplicateAuthorizationHeaders` | перенесён: B3 |
| `TestKeyMiddleware_TouchCalledOnce` | с кодом адреса: B20 (хранение и показ времени — перенесены) |
| `TestKeyMiddleware_ThrottleSlotReleasedBeforeHandler` | не нужен: блокировки нет (Q3) |
| `TestKeyMiddleware_Throttle` | не нужен: блокировки нет (Q3) |
| `TestKeyMiddleware_LogsBlockTransitionAndThrottledRequests` | не нужен: блокировки нет (Q3) |
| `TestKeyMiddleware_SamplesRejectionsFromLoopback` | перенесён: B11 |
| `TestKeyMiddleware_ForwardedProtoInMetadataURL` | не нужен: `resource_metadata` отброшен |
| `TestKeyFromContext_Absent` | не нужен: ключ — аргумент, а не контекст |
| `TestKeyMiddleware_OAuthDiscoveryIsNotAFailedKey` | перенесён: B6 (код ответа — с адресом) |
| `TestKeyMiddleware_OAuthDiscoveryWhenDisabled` | перенесён: B1, B6 (код ответа — с адресом) |
| `TestCompact_CoreToolsFollowTheEngine` | перенесён: B25 (список задаёт вызывающий) |
| `TestCompact_ListsCoreAndMetaToolsWithinBudget` | с первым набором инструментов: B36 |
| `TestCompact_EveryToolIsIndexedUnderExactlyOneTier` | перенесён: B26, B27 |
| `TestCompact_ProxiedCallRunsTheRealTool` | перенесён: B29 |
| `TestCompact_WrongTierIsRefusedAndNothingRuns` | перенесён: B29 |
| `TestCompact_ReadOnlyKeyStillCannotWriteThroughTheProxies` | перенесён: B32 |
| `TestCompact_DescribeToolReturnsInputSchemaAndTier` | перенесён: B28 |
| `TestCompact_ValidationFailureReturnsTheInputSchema` | с кодом адреса: B33 |
| `TestCompact_BadProxyRequestsAreRefused` | перенесён: B30 |
| `TestCompact_UnlistedToolIsStillCallableByName` | перенесён: B31 |
| `TestCompact_InstructionsExplainTheCatalogue` | перенесён: B34 |
| `TestScope_ReadOnlyKeyCannotWrite` | перенесён: B21 |
| `TestScope_ReadOnlyKeyChangesNothing` | перенесён: B21 |
| `TestScope_FullKeyIsUnaffected` | перенесён: B29, B31 |
| `TestScope_UnknownToolIsTreatedAsAWrite` | перенесён: B27 (нет аннотации) |
| `TestScope_ReadOnlySetMatchesTheAnnotations` | не нужен: область выводится из аннотации, второго списка нет |
| `TestScope_ReadOnlyKeyCannotExportCredentials` | перенесён: B22 |
| `TestScope_ReadOnlyKeyGetsMaskedLogsOnly` | у владельца: core (B24) |
| `TestScope_ReadOnlyKeyGetsDiagnosticsWithoutRestart` | перенесён: B21, B22 (правило); аннотации — у владельца инструмента |
| `TestScope_ReadOnlyKeyAndSubscriptions` | перенесён: B21, B22 (правило); аннотации — у владельца инструмента |
| `TestScope_ReadOnlyKeyAndSingboxEdits` | перенесён: B21, B22 (правило); аннотации — у владельца инструмента |
| `TestScope_ReadOnlyKeyReadsTheRouterSetup` | перенесён: B21, B22 (правило); аннотации — у владельца инструмента |
| `TestScope_ReadOnlyKeyAndRuleEdits` | перенесён: B21, B22 (правило); аннотации — у владельца инструмента |
| `TestScope_ReadOnlyKeyAndRoutingTargets` | перенесён: B21, B22 (правило); аннотации — у владельца инструмента |
| `TestScope_ReadOnlyKeyAndSingboxManagement` | перенесён: B21, B22 (правило); аннотации — у владельца инструмента |
| `TestScope_ReadOnlyKeyAndTunnelSettings` | перенесён: B21, B22 (правило); аннотации — у владельца инструмента |
| `TestScope_ReadOnlyKeyReadsSingboxConnections` | перенесён: B21, B22 (правило); аннотации — у владельца инструмента |
| `TestScope_ReadOnlyKeyAndAccessPolicies` | перенесён: B21, B22 (правило); аннотации — у владельца инструмента |
| `TestServer_ListsToolsWithAnnotations` | с первым набором инструментов: B27 |
| `TestServer_GetSystemStatus` | у владельца: core |
| `TestServer_ToolErrorIsNotProtocolError` | с кодом адреса: B23 |
| `TestServer_OpenAPIResource` | не нужен: ресурс отброшен (Q8) |
| `TestCallDeadline_BoundsHangingTool` | с кодом адреса: B8 |
| `TestCallDeadline_ShutdownCancelsInFlightCalls` | с кодом адреса: B9 |
| `TestCallDeadline_LeavesOtherMethodsAlone` | с кодом адреса: B8 |
| `TestServer_PointsAtSubscriptions` | у владельца: sing-box |
| `TestRegisterMcpRoutes_SkippedWithoutKeyStore` | не нужен: хранилище есть всегда |
| `TestRegisterMcpRoutes_RegistersKeyManagement` | перенесён: B12–B15 |
| `TestMcpEndpoint_NotFoundWhenDisabled` | с кодом адреса: B1 |
| `TestMcpEndpoint_UnauthorizedWithoutValidKey` | с кодом адреса: B2, B4 |
| `TestMcpEndpoint_TrailingSlashIsGuarded` | с кодом адреса: B5 |
| `TestSkipSlowRequestLogCoversMcp` | не нужен: журнала медленных запросов в ядре нет |
| `TestOAuthProtectedResourceMetadataIs404` | в ядре: «Что нужно от ядра» |
| `TestOAuthDiscoveryVariantsAre404` | в ядре: «Что нужно от ядра» |
| `TestOAuthProtectedResourceMetadataHidesHintWhenMcpDisabled` | не нужен: ответ ядра один и подсказки не несёт |
| `TestMcpEndpoint_LazyServerAnswersToolsList` | с кодом адреса: B25 |
| `TestMcpEndpoint_ReadOnlyKeyThroughCompactProxies` | перенесён: B32 |
| `TestLazyHandler_BuildsOnceOnFirstRequest` | не нужен: ленивой сборки нет |
| `TestRegisterMcpRoutes_DisabledDoesNotBuildServer` | не нужен: ленивой сборки нет |
| `TestLazyHandler_RetriesAfterPanickedBuild` | не нужен: ленивой сборки нет |
| `TestMcpKeyStore_QuarantineFailurePreservesBackup` | не нужен: карантина и копии нет (§5) |
| `TestMcpKeyStore_CreateVerifyRevoke` | перенесён: B13, B15, B17 |
| `TestMcpKeyStore_ListHidesHashAndPersists` | перенесён: B14 (запись — `awgm-store`) |
| `TestMcpKeyStore_CreateRejectsBadName` | перенесён: B12 |
| `TestMcpKeyStore_CreateBadNameWrapsSentinel` | перенесён: B12 (`NameError`) |
| `TestMcpKeyStore_CreateSaveFailureDoesNotWrapInvalidName` | перенесён: B16 |
| `TestMcpKeyStore_PlaintextNeverPersisted` | перенесён: B13 |
| `TestMcpKeyStore_CreateRollsBackOnSaveFailure` | перенесён: B16 |
| `TestMcpKeyStore_RevokeRollsBackOnSaveFailure` | перенесён: B16 |
| `TestMcpKeyStore_TouchThrottled` | не нужен: время вызова на диск не пишется (B20) |
| `TestMcpKeyStore_NewerFileVersionIsReadOnly` | в `awgm-store`: отказ загрузки (78) или значения по умолчанию |
| `TestMcpKeyStore_CorruptFileRestoresFromBackup` | не нужен: карантина и копии нет (§5) |
| `TestMcpKeyStore_CorruptFileWithoutBackupIsEmptyAndWritable` | не нужен: карантина и копии нет (§5) |
| `TestMcpKeyStore_UnloadedStoreRefusesWrites` | не нужен: без загруженного файла модуль не работает |
| `TestMcpKeyStore_NameValidationRunsBeforeReadOnlyCheck` | не нужен: без загруженного файла модуль не работает |
| `TestMcpKeyStore_LoadMissingFileIsEmpty` | в `awgm-store`: отказ загрузки (78) или значения по умолчанию |
| `TestMcpKeyStore_UnreadableFileMakesStoreReadOnly` | в `awgm-store`: отказ загрузки (78) или значения по умолчанию |
| `TestMcpKeyStore_BackupIsTheCurrentMembership` | не нужен: карантина и копии нет (§5) |
| `TestMcpKeyStore_RestoreDoesNotResurrectRevokedKey` | не нужен: карантина и копии нет (§5) |
| `TestMcpKeyStore_MissingMainWithBackupRestores` | не нужен: карантина и копии нет (§5) |
| `TestMcpKeyStore_TouchDoesNotHoldTheLockAcrossTheWrite` | не нужен: время вызова на диск не пишется (B20) |
| `TestMcpKeyStore_TouchDoesNotResurrectRevokedKey` | не нужен: время вызова на диск не пишется (B20) |
| `TestMcpKeyStore_TouchDoesNotEraseNewKey` | не нужен: время вызова на диск не пишется (B20) |
| `TestMcpKeyStore_ReadOnlyScopeSurvivesAReload` | перенесён: B18 |
| `TestMcpKeyStore_KeysWrittenBeforeScopesStayFull` | не нужен: формат 2.x; в 3.0 — наоборот, B18 |
| `TestMcpKeyStore_ScopedKeysAreWrittenAsANewerFileVersion` | не нужен: версии формата 2.x |
| `TestMcpKeyStore_FileVersionStaysOldWithoutScopedKeys` | не нужен: версии формата 2.x |
| `TestMcpEnabled_DefaultFalse` | перенесён: B1 |
| `TestMcpEnabled_PatchRoundTrip` | перенесён: B1, B19 (`PUT /settings`) |
| `TestTextResult_ResultTypeWithoutInitialize` | перенесён: B38 |
| `TestCompact_ResultTypeMatchesTheServer` | B38: свои ответы — перенесён; прежние версии протокола — с транспортом |
| `TestScope_RefusalCarriesResultType` | перенесён: B38 |

Тесты отдельных инструментов (384, `develop` на 684e520ef) здесь по файлам: инструмент переезжает к модулю-владельцу, и построчно
их учитывает описание владельца. Без этого учёта оно не готово.

| Файл | Тестов | Итог |
|---|---|---|
| `internal/mcp/localdeps/access_policies_test.go` | 7 | к владельцу инструментов |
| `internal/mcp/localdeps/dns_rewrites_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/localdeps/features_test.go` | 2 | к владельцу инструментов |
| `internal/mcp/localdeps/firc_test.go` | 32 | к владельцу инструментов |
| `internal/mcp/localdeps/geodata_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/localdeps/localdeps_test.go` | 73 | к владельцу инструментов |
| `internal/mcp/localdeps/router_engine_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/localdeps/routes_targets_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/localdeps/sanitize_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_edits_test.go` | 10 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_explain_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_groups_test.go` | 34 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_manage_test.go` | 7 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_reads_test.go` | 8 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_rules_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/localdeps/tunnel_settings_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/localdeps/wg_servers_test.go` | 7 | к владельцу инструментов |
| `internal/mcp/tools_checkip_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/tools_dns_rewrites_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/tools_explain_internal_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/tools_explain_test.go` | 16 | к владельцу инструментов |
| `internal/mcp/tools_features_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/tools_firc_reads_test.go` | 18 | к владельцу инструментов |
| `internal/mcp/tools_firc_rules_test.go` | 10 | к владельцу инструментов |
| `internal/mcp/tools_firc_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/tools_geodata_test.go` | 2 | к владельцу инструментов |
| `internal/mcp/tools_observe_test.go` | 8 | к владельцу инструментов |
| `internal/mcp/tools_peers_test.go` | 10 | к владельцу инструментов |
| `internal/mcp/tools_policies_test.go` | 2 | к владельцу инструментов |
| `internal/mcp/tools_router_engine_test.go` | 4 | к владельцу инструментов |
| `internal/mcp/tools_router_test.go` | 11 | к владельцу инструментов |
| `internal/mcp/tools_routes_targets_test.go` | 4 | к владельцу инструментов |
| `internal/mcp/tools_routing_enable_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/tools_rules_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/tools_singbox_edits_test.go` | 8 | к владельцу инструментов |
| `internal/mcp/tools_singbox_manage_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/tools_singbox_observe_test.go` | 2 | к владельцу инструментов |
| `internal/mcp/tools_singbox_reads_test.go` | 4 | к владельцу инструментов |
| `internal/mcp/tools_singbox_test.go` | 11 | к владельцу инструментов |
| `internal/mcp/tools_subscriptions_test.go` | 10 | к владельцу инструментов |
| `internal/mcp/tools_system_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/tools_test.go` | 10 | к владельцу инструментов |
| `internal/mcp/tools_tunnel_settings_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/tools_wg_servers_test.go` | 2 | к владельцу инструментов |
| `internal/mcp/localdeps/tunnel_isp_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/tools_routing_detail_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/tools_routing_update_test.go` | 4 | к владельцу инструментов |
| `cmd/mcp-dev/main_test.go` | 2 | не нужен: фейк зависимостей Go |
| `internal/mcp/mcptest/fake_test.go` | 6 | не нужен: фейк зависимостей Go |
| `cmd/mcp-dev/leak_test.go` | 1 | не нужен: проверка утечки горутин |
| `internal/mcp/leak_test.go` | 1 | не нужен: проверка утечки горутин |
| `internal/mcp/localdeps/leak_test.go` | 1 | не нужен: проверка утечки горутин |
| `internal/mcp/mcptest/leak_test.go` | 1 | не нужен: проверка утечки горутин |
