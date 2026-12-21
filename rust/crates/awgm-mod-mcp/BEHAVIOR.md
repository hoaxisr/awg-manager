# Модуль `mcp` — описание поведения

Go-источник: `internal/mcp/`, `internal/storage/mcp_keys.go`, `internal/api/mcp_keys.go`,
`internal/server/server_routes.go` (`registerMcpRoutes`) — справочник. Статус: принято.

## Назначение

ИИ-агент (Claude, Cursor и т.п.) подключается к роутеру по протоколу MCP и управляет туннелями и
маршрутизацией теми же действиями, что и панель. Для доступа нужен отдельный ключ: владелец выпускает и
отзывает его в панели. Ключ бывает полным или «только чтение».

Почему модуль, а не часть ядра: `rmcp` увеличивает ядро для mipsel с 2 298 576 до 3 543 988 байт при
бюджете 3 145 728. Отдельный бинарь-прототип с `rmcp` и двумя инструментами занимает 2 232 420 байт
(mipsel). Размеры измерены на прототипе 2026-12-21, на роутере он не запускался.

## Поведение

### Адрес MCP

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

- **B12** — в имени ключа 1–64 символа, управляющих нет, пробелы по краям срезаются. На негодное имя
  ответ 400 `mcp.invalid_name`, файл не меняется. Источник: `internal/storage/mcp_keys.go:262`.
- **B13** — ключ состоит из `awgm_` и 32 случайных байт в hex. Открытый текст виден один раз, в ответе на
  создание; в файле лежит только SHA-256. Источник: `mcp_keys.go:346`,
  `TestMcpKeyStore_PlaintextNeverPersisted`.
- **B14** — список идёт в порядке создания; ни ключа, ни хэша в нём нет. Источник: `mcp_keys.go:327`.
- **B15** — отзыв удаляет ровно названный ключ, следующий запрос с ним получает 401. На неизвестный id
  ответ 404 `not_found`, файл не меняется. Источник: `mcp_keys.go:386`.
- **B16** — если файл не записался, ответ 500 `internal`, а ключи остаются прежними: новый не действует,
  отзываемый действует. Источник: `TestMcpKeyStore_CreateRollsBackOnSaveFailure`,
  `…_RevokeRollsBackOnSaveFailure`.
- **B17** — присланный ключ сверяется по SHA-256. Источник: `mcp_keys.go:411`.
- **B18** — если `readOnly` при создании не указан, ключ полный
  (`TestMcpKeys_CreateDefaultsToFullAccess`). В файле поле обязательно: без него файл не загружается, и
  ключ не становится полным незаметно.
- **B19** — после создания и отзыва публикуется `mcp.keys`, после смены настройки публикуется
  `mcp.settings`. Источник: `TestMcpKeys_MutationsPublishInvalidation`.
- **B20** — время последнего вызова ключа видно в списке; хранится только в памяти (§5 контракта).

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
- **B35** — если у двух инструментов одно имя или имя занято служебным, каталог не собирается, а в ошибке
  это имя названо. Поведение новое: в Go все инструменты в одном бинаре. В выпуске такого
  не бывает: уникальность имён проверяет тест сборки по всем `mcp.json` (Q5).
- **B36** — ответ `tools/list` занимает не больше 16 КиБ. Источник: `internal/mcp/compact_test.go:22`.

## Старт, остановка, удаление

- Старт: по §4 контракта. В системе модуль ничего не создаёт, приводить нечего. Каталог собирается после
  `connected` и пересобирается по `module.changed`.
- Остановка: B9; снимать нечего.
- Удаление модуля: дополнительно ничего.
- Коды выхода: 78 — файл данных не читается, битый или новее; 75 — поток событий ядра не восстановился.
  Кода 69 нет: без других модулей каталог короче, но модуль работает.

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
- `POST /api/m/mcp/rpc` — адрес MCP.
- Доменные коды: `mcp.invalid_name`.
- `resources`: `mcp.keys`, `mcp.settings` (B19). `streams`: нет.
- `public`: `/api/m/mcp/rpc` — у агента нет сессии панели, его пускает ключ (B2).

## Что нужно от ядра

- Права: `tunnels.read` — инструменты туннелей; `tunnels.write` — их запись (Q4). Ещё два права, имён
  которых в контракте пока нет: вызов других модулей (Q2) и чтение журнала ядра (Q7).
- Прокси не срезает `Authorization` на путях `public` (Q1). Путь `/api/m/mcp/rpc` публичен вместе со всем,
  что под ним: иначе до модуля не дойдут запросы из B5 и B6.
- Формы RCI: нет.
- Вне своих каталогов: ничего.
- Исполнители: нет.
- Клиенты MCP ищут OAuth по `/.well-known/oauth-protected-resource`, `/.well-known/oauth-authorization-server`,
  `/.well-known/openid-configuration` в корне сайта: ядро отвечает на них JSON 404, а не страницей
  панели (`server_routes.go:1533`).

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
  ядро. Рекомендация: (а) — ядро не узнаёт о чужих ключах. Решение: (а).
- **Q2** — инструменты других модулей. Где: `MODULES.md` §0 — запросов модуль → модуль нет. Чем грозит:
  MCP видит только туннели, без маршрутизации, sing-box и серверов. Варианты: (а) право `modules.call`:
  `GET /modules` и `POST /modules/{имя}/mcp/{инструмент}` на `core.sock` — ядро передаёт вызов владельцу
  с именем и областью ключа, снаружи этот префикс закрыт; инструменты владелец описывает в `mcp.json`,
  файл назван в манифесте полем `mcp`; (б) MCP в ядре рукописным слоем без `rmcp`: в прототипе около
  42 КБ, но протокол придётся вести самим; (в) только туннели. Рекомендация: (а) — проверка, маскирование и события
  остаются у владельца. Решение: запросы модуль → модуль через ядро разрешены, и не только для MCP: это
  нужно всем модулям. Пути и имя права задаст контракт.
- **Q3** — перебор ключей. Где: `auth.go:22`, `auth.go:133`. Go считает неудачи по IP клиента и на время
  блокирует, а отказы через обратный прокси пишет в журнал раз в минуту. Модуль адреса клиента не видит,
  и оба правила — по времени. Варианты: (а) без блокировки: ключ — 256 случайных бит, перебор
  бессмыслен; журнал — одна строка `W` на серию отказов, до следующего успешного входа; (б) ядро
  передаёт адрес клиента заголовком, блокировка как в Go. Рекомендация: (а). Решение: (а).
- **Q4** — запись туннелей. Где: `MODULES.md` §1 — «Туннели модуль только читает». Чем грозит: нет
  `control_tunnel`, `create_tunnel`, `replace_tunnel_config`, `update_tunnel_settings`. Варианты: (а) право
  `tunnels.write` и те же ручки, что у публичного API; (б) только чтение. Рекомендация: (а). Решение: (а).
- **Q5** — одинаковые имена инструментов у разных модулей (B35). Варианты: (а) уникальность проверяет
  тест сборки по всем `mcp.json`; (б) имя получает префикс модуля. Рекомендация: (а) — модули выходят
  общим выпуском, а имена инструментов 2.x сохраняются. Решение: (а).
- **Q6** — запрос с заголовком `Origin`. Go его принимает. Клиенты MCP — не страницы браузера, `Origin`
  означает чужую страницу. Варианты: (а) 403; (б) принимать. Рекомендация: (а). Решение: (а).
- **Q7** — журнал и диагностика ядра (`get_logs`, `get_system_status`): на `core.sock` ручек нет, «настройки
  ядра модулю не отдаются». Варианты: (а) право на чтение журнала, уже маскированного; (б) этих
  инструментов нет. Рекомендация: (а) — без журнала агент не объяснит отказ. Решение: (а),
  ядро даёт ручку для журнала.
- **Q8** — ресурс `awgm://openapi` (`server.go:59`): вся схема API одним документом. В 3.0 схема — по
  фрагменту у модуля. Варианты: (а) не переносить; (б) отдавать фрагменты. Рекомендация: (а) —
  аргументы даёт `describe_tool`. Решение: (а).
- **Q9** — адрес: в Go `/mcp`, здесь `/api/m/mcp/rpc`; настройки клиентов придётся править. Варианты:
  (а) новый адрес; (б) ядро отдаёт `/mcp` этому модулю. Рекомендация: (а) — ключи всё равно новые.
  Решение: (а).

Не написано, потому что в дереве ещё нет `core.sock`, `awgm-proto` и `awgm-store`: сокет модуля и транспорт
MCP, API ключей, вызов инструментов, манифест.
Не выяснено: какая ручка даст данные для `get_system_status` (решение по Q7 — о журнале);
какие версии протокола нужны клиентам; заводит ли `rmcp` в этом режиме свои таймеры;
сколько памяти модуль занимает на mipsel (прототип на arm64 — 1,4 МБ RSS в простое).

## Учёт Go-тестов

Тесты самого MCP — построчно:

| Go-тест | Итог |
|---|---|
| `TestMcpKeys_CreateListRevoke` | с кодом адреса и API: B13–B15 |
| `TestMcpKeys_Validation` | перенесён: B12 (код ответа — с API) |
| `TestMcpKeys_StorageErrorsSurfaceAs500` | с кодом адреса и API: B16 |
| `TestMcpKeys_MutationsPublishInvalidation` | с кодом адреса и API: B19 |
| `TestMcpKeys_CreateReadOnlyKey` | перенесён: B13 |
| `TestMcpKeys_CreateDefaultsToFullAccess` | с кодом адреса и API: B18 |
| `TestKeyMiddleware_LoopbackSkipsThrottle` | не нужен: блокировки нет (Q3) |
| `TestKeyMiddleware_LanClientStillThrottled` | не нужен: блокировки нет (Q3) |
| `TestKeyMiddleware_Matrix` | перенесён: B1, B2, B4 (код ответа — с адресом) |
| `TestKeyMiddleware_EnabledNil` | не нужен: `enabled` всегда есть |
| `TestKeyMiddleware_VerifyNil` | не нужен: проверка всегда есть |
| `TestKeyMiddleware_DuplicateAuthorizationHeaders` | перенесён: B3 |
| `TestKeyMiddleware_TouchCalledOnce` | с кодом адреса и API: B20 |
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
| `TestCompact_ValidationFailureReturnsTheInputSchema` | с кодом адреса и API: B33 |
| `TestCompact_BadProxyRequestsAreRefused` | перенесён: B30 |
| `TestCompact_UnlistedToolIsStillCallableByName` | перенесён: B31 |
| `TestCompact_InstructionsExplainTheCatalogue` | перенесён: B34 |
| `TestScope_ReadOnlyKeyCannotWrite` | перенесён: B21 |
| `TestScope_ReadOnlyKeyChangesNothing` | перенесён: B21 |
| `TestScope_FullKeyIsUnaffected` | перенесён: B29, B31 |
| `TestScope_UnknownToolIsTreatedAsAWrite` | перенесён: B27 (нет аннотации) |
| `TestScope_ReadOnlySetMatchesTheAnnotations` | не нужен: область выводится из аннотации, второго списка нет |
| `TestScope_ReadOnlyKeyCannotExportCredentials` | перенесён: B22 |
| `TestScope_ReadOnlyKeyGetsMaskedLogsOnly` | с ручкой журнала ядра: B24 |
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
| `TestServer_GetSystemStatus` | не решено: ручки ядра для него нет |
| `TestServer_ToolErrorIsNotProtocolError` | с кодом адреса и API: B23 |
| `TestServer_OpenAPIResource` | не нужен: ресурс отброшен (Q8) |
| `TestCallDeadline_BoundsHangingTool` | с кодом адреса и API: B8 |
| `TestCallDeadline_ShutdownCancelsInFlightCalls` | с кодом адреса и API: B9 |
| `TestCallDeadline_LeavesOtherMethodsAlone` | с кодом адреса и API: B8 |
| `TestServer_PointsAtSubscriptions` | у владельца: sing-box |
| `TestRegisterMcpRoutes_SkippedWithoutKeyStore` | не нужен: хранилище есть всегда |
| `TestRegisterMcpRoutes_RegistersKeyManagement` | с кодом адреса и API: B12–B15 |
| `TestMcpEndpoint_NotFoundWhenDisabled` | с кодом адреса и API: B1 |
| `TestMcpEndpoint_UnauthorizedWithoutValidKey` | с кодом адреса и API: B2, B4 |
| `TestMcpEndpoint_TrailingSlashIsGuarded` | с кодом адреса и API: B5 |
| `TestSkipSlowRequestLogCoversMcp` | не нужен: журнала медленных запросов в ядре нет |
| `TestOAuthProtectedResourceMetadataIs404` | в ядре: «Что нужно от ядра» |
| `TestOAuthDiscoveryVariantsAre404` | в ядре: «Что нужно от ядра» |
| `TestOAuthProtectedResourceMetadataHidesHintWhenMcpDisabled` | не нужен: ответ ядра один и подсказки не несёт |
| `TestMcpEndpoint_LazyServerAnswersToolsList` | с кодом адреса и API: B25 |
| `TestMcpEndpoint_ReadOnlyKeyThroughCompactProxies` | перенесён: B32 |
| `TestLazyHandler_BuildsOnceOnFirstRequest` | не нужен: ленивой сборки нет |
| `TestRegisterMcpRoutes_DisabledDoesNotBuildServer` | не нужен: ленивой сборки нет |
| `TestLazyHandler_RetriesAfterPanickedBuild` | не нужен: ленивой сборки нет |
| `TestMcpKeyStore_QuarantineFailurePreservesBackup` | не нужен: карантина и копии нет (§5) |
| `TestMcpKeyStore_CreateVerifyRevoke` | перенесён: B13, B15, B17 |
| `TestMcpKeyStore_ListHidesHashAndPersists` | перенесён: B14 (запись — `awgm-store`) |
| `TestMcpKeyStore_CreateRejectsBadName` | перенесён: B12 |
| `TestMcpKeyStore_CreateBadNameWrapsSentinel` | перенесён: B12 (`NameError`) |
| `TestMcpKeyStore_CreateSaveFailureDoesNotWrapInvalidName` | с кодом адреса и API: B16 |
| `TestMcpKeyStore_PlaintextNeverPersisted` | перенесён: B13 |
| `TestMcpKeyStore_CreateRollsBackOnSaveFailure` | с кодом адреса и API: B16 |
| `TestMcpKeyStore_RevokeRollsBackOnSaveFailure` | с кодом адреса и API: B16 |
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
| `TestMcpEnabled_PatchRoundTrip` | с кодом адреса и API: `PUT /settings` |

Тесты отдельных инструментов (341) здесь по файлам: инструмент переезжает к модулю-владельцу, и построчно
их учитывает описание владельца. Без этого учёта оно не готово.

| Файл | Тестов | Итог |
|---|---|---|
| `internal/mcp/localdeps/access_policies_test.go` | 7 | к владельцу инструментов |
| `internal/mcp/localdeps/dns_rewrites_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/localdeps/features_test.go` | 2 | к владельцу инструментов |
| `internal/mcp/localdeps/firc_test.go` | 32 | к владельцу инструментов |
| `internal/mcp/localdeps/geodata_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/localdeps/localdeps_test.go` | 62 | к владельцу инструментов |
| `internal/mcp/localdeps/router_engine_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/localdeps/routes_targets_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/localdeps/sanitize_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_edits_test.go` | 10 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_explain_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_groups_test.go` | 34 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_manage_test.go` | 7 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_reads_test.go` | 8 | к владельцу инструментов |
| `internal/mcp/localdeps/singbox_rules_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/localdeps/tunnel_settings_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/localdeps/wg_servers_test.go` | 6 | к владельцу инструментов |
| `internal/mcp/tools_checkip_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/tools_dns_rewrites_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/tools_explain_internal_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/tools_explain_test.go` | 7 | к владельцу инструментов |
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
| `internal/mcp/tools_routes_targets_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/tools_routing_enable_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/tools_rules_test.go` | 5 | к владельцу инструментов |
| `internal/mcp/tools_singbox_edits_test.go` | 8 | к владельцу инструментов |
| `internal/mcp/tools_singbox_manage_test.go` | 3 | к владельцу инструментов |
| `internal/mcp/tools_singbox_observe_test.go` | 2 | к владельцу инструментов |
| `internal/mcp/tools_singbox_reads_test.go` | 4 | к владельцу инструментов |
| `internal/mcp/tools_singbox_test.go` | 11 | к владельцу инструментов |
| `internal/mcp/tools_subscriptions_test.go` | 10 | к владельцу инструментов |
| `internal/mcp/tools_system_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/tools_test.go` | 9 | к владельцу инструментов |
| `internal/mcp/tools_tunnel_settings_test.go` | 1 | к владельцу инструментов |
| `internal/mcp/tools_wg_servers_test.go` | 2 | к владельцу инструментов |
| `cmd/mcp-dev/main_test.go` | 2 | не нужен: фейк зависимостей Go |
| `internal/mcp/mcptest/fake_test.go` | 5 | не нужен: фейк зависимостей Go |
| `cmd/mcp-dev/leak_test.go` | 1 | не нужен: проверка утечки горутин |
| `internal/mcp/leak_test.go` | 1 | не нужен: проверка утечки горутин |
| `internal/mcp/localdeps/leak_test.go` | 1 | не нужен: проверка утечки горутин |
| `internal/mcp/mcptest/leak_test.go` | 1 | не нужен: проверка утечки горутин |
