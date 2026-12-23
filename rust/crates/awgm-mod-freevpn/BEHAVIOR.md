# `freevpn` — описание поведения

## Реализация 3.0 (фактический контракт и статус решений)

### Принятые автором и контрактом SDK положения (актуализировано на `module/30-with-rust` @ `32afc762` по `MODULES.md` §3/§4/§9 и #1477)

- **Жизненный цикл и контракт `32afc762` (`MODULES.md` §4, §9)**: `POST /ready` передаёт `{"version", "contract"}` через `awgm_proto::Core::ready()`; реализован хук удаления `awgm-mod-freevpn uninstall` (выход `0` без создания сокета и без модификации пользовательских туннелей или посторонних файлов — вне своих каталогов модуль ничего не пишет).
- **HTTPS-транспорт без встроенного TLS в модуле (`awgm-fetch request`, PR #1483 смержен в `32afc762`, `MODULES.md` §9)**: все исходящие HTTPS-запросы WARP и Proton идут через подкоманду `awgm-fetch request` (`AWGM_FETCH` из окружения с fail-closed проверкой при явном задании, включая пустое значение, без отката на `PATH`; абсолютные каталоги `PATH` используются только пока переменная не задана, так как ядро `32afc762` ещё не передаёт `AWGM_FETCH`). В каждый момент выполняется не более одного дочернего `awgm-fetch`; в `argv` передаётся только `request`; в `stdin` уходит одна строка JSON `{"method","url","headers"?,"body"?,"max"?,"timeoutSec"?,"interface"?,"dns"?}` (без `rejectPrivateIps` — отклонён в #1477; с предварительным отклонением unspecified/multicast DNS, `#fragment`, userinfo `@`, `CONNECT`, зарезервированных и дублирующихся заголовков); в `stdout` — первой строкой `{"status":n,"headers":{...}}`, далее сырое тело; коды выхода `2` (неверный запрос), `10` (сеть), `14` (сертификат TLS) сохраняются без утечки секретов и без маскировки `BrokenPipe`. Редиректы отключены.
- **Выделенный `interface` + `dns` без отката на прямой путь (`MODULES.md` §9)**: `POST /api/m/freevpn/proton/connect`, `POST /api/m/freevpn/proton/refresh`, а также опционально `POST /api/m/freevpn/account/register`, `/account/import`, `/account/license`, `/account/delete` и `POST /api/m/freevpn/apply` принимают необязательную пару `ifname` (алиас `interface`) и `dns` (1..8 валидных unicast IPv4/IPv6; unspecified `0.0.0.0`/`::` и multicast отклоняются). Неполная или невалидная пара отклоняется `400 freevpn.invalid_input` до запуска `awgm-fetch`. При отказе выделенного интерфейса или его DNS запрос завершается ошибкой и никогда не переходит на прямой путь.
- **Событийная модель `tunnel.check` без таймеров (`MODULES.md` §9)**: `tunnel.check` принадлежит ядру (`{"id":"t-…","state":"failed"|"recovered"}`). На каждое событие `failed` (включая повторные `failed`, пока туннель лежит) для собственного туннеля выполняется ровно одна замена без блокировки до `recovered` и без таймеров/пауз/TTL-кэшей; `recovered` обновляет статус наблюдения и статистику в памяти без записи флеша; незавершённая `PendingTunnelOp` продолжает защищать от наложения `PUT` до сверки. Доменная логика и оркестратор (`autopilot.rs`, `orchestrator.rs`) готовы под принятую форму `TunnelCheckPayload` и покрыты тестами; живое подключение к шине ядра ожидает появления `CoreEvent::TunnelCheck` и `check.state` в `awgm-proto`/`awgm-core` (код ядра автором ещё не реализован).
- **Граница туннелей (`tunnels.write`)**: модуль создаёт туннели (`POST /tunnels`, выключенными) и правит только собственные (`PUT /tunnels/{id}` по `owned`/`createdBy == "freevpn"`); включение, выключение и удаление туннелей выполняет только пользователь.
- **Единое хранилище `AWGM_DATA_FILE` (`0600`, `schema: 1`)**: без `AWGM_DATA_DIR`, без `.warpscout-key` и без карантина — повреждённый файл или неизвестная схема дают выход `78` без модификации файла (**Q4**, `MODULES.md §5`).
- **Cloudflare WARP**: регистрация, ротация, импорт (`.conf`/TOML/JSON), fail-closed происхождение токена (`TokenOrigin`: `official` / `relay` / `unknown`; устаревшие записи без `tokenOrigin`/`relayBase` и все импортированные аккаунты, включая импорт с токеном, получают `unknown` и блокируют удалённые вызовы с `409`), fail-closed двухфазная привязка лицензии (`PUT` + подтверждённый `GET /account`), IPv4, экспорт `.conf`, защита литеральных немаршрутизируемых IP для пользовательского `relayUrl` в `normalize_relay_base_url` (без `rejectPrivateIps` в `awgm-fetch` по решению #1477), защита от дублей создания через `pending-create:*` + `pendingCreateAccounts`, защита активного ключа сканера во всех account-мутациях (B17/B18), очистка осиротевших `awgm-warpscout` при старте с проверкой владения (B62/B65). Опции `proxyUrl`/`bypassDpi` явно отклоняются `400`; `altHost` не задаётся клиентом и отклоняется `400`.
- **ProtonVPN — официальный гостевой поток без сторонних сервисов**: `https://vpn-api.proton.me` (`/auth/v4/sessions`, `/auth/v4/credentialless`, `/vpn/v1/certificate`, `/vpn/v2/logicals?WithEntriesForProtocols=WireGuardUDP&WithState=true`, `/auth/v4/refresh`), без `warp-api.cfd` и без сторонних полей в `ProtonConnectRequest`; для `/vpn/v2/logicals` используется `max = 16 МиБ` и `timeoutSec = 60` с потоковым разбором ответа без `serde_json::Value`/полного DOM (остальные вызовы — 4 МиБ / 30 с); повторный `POST /proton/connect` при существующей Free-сессии не переиспользует старый ключ под новой гостевой сессией (fail-closed `409 freevpn.conflict`/`freevpn.key_in_use` до создания сессии); импорт `.conf`, атомарное сохранение ротации токенов до повтора, создание/смена сервера через `POST/PUT /tunnels`.
- **Первый standalone PR — только WARP, WarpScout и ProtonVPN**: `manifest.json` объявляет единственного внешнего исполнителя `executors[] = [{"name":"warpscout","path":"bin/awgm-warpscout"}]`. `bin/awgm-warpscout` не коммитится в git, а воспроизводимо собирается из upstream `c-core/warpscout` (MIT) при упаковке `scripts/pack-modules.sh`; сканер WARP и `find-junk` публикуют `freevpn.scan`/`freevpn.find_junk` по `viewers.present`, `/scan/*` и `/find-junk/*` при отсутствии бинаря честно отдают `scannerAvailable: false` и `503 freevpn.scanner_unavailable`. Других внешних исполнителей, маршрутов `/engines*` и UI-заглушек в модуле нет. Подпись архива отсутствует — используется sha256 в каталоге выпуска (`MODULES.md` §3).

### Контрактные вопросы и принятые решения (код под неподтверждённые контракты не пишется)

- **Недостающий код ядра/SDK (вне этого модуля, на базе `32afc762`):** переменная окружения `AWGM_FETCH` в `awgm-proto::env::Env`/`awgm-core/src/module/sup.rs`, событие `tunnel.check` в `awgm-proto::events::CoreEvent` и поле `check.state` в `GET /tunnels/{id}`; `awgm-fetch request` уже есть в базе (PR #1483 смержен в `32afc762`).
- **Статус Q для первого PR (WARP, WarpScout, ProtonVPN):** все Q1–Q12 решены и зафиксированы ниже; открытых Q нет. Вне объёма первого PR и без кода остаются: автоматическая проверка `/cdn-cgi/trace` (Q1, вариант а), передача существующих туннелей модулю (Q2, вариант а), `POST /proton/ping` (Q8, вариант б), вложенный WARP (Q11, вариант б) и MASQUE (Q12, вариант а); отсутствие `awgm-warpscout` обрабатывается fail-honest по Q6 (вариант а).

## Назначение

Модуль `freevpn` управляет бесплатными VPN-провайдерами **Cloudflare WARP** (учётные записи, сканер адресов `awgm-warpscout`, подбор параметров маскировки `find-junk`, адаптивный подбор маски и автопереключение по событиям `PingCheck`) и **ProtonVPN** (официальный гостевой поток, импорт `.conf`, обновление серверов и сертификата, автопереключение при отказе). Модуль создаёт и обновляет туннельные конфигурации только через ядро (`tunnels.write`), не управляет жизненным циклом туннелей (включение и удаление выполняет пользователь) и не содержит других провайдеров или внешних исполнителей, кроме `awgm-warpscout` и системного `awgm-fetch`. Вложенный WARP и MASQUE вынесены за рамки первого PR (**Q11**, **Q12**).

## Поведение

### Аккаунты Cloudflare WARP

- **B1** — При регистрации нового аккаунта WARP (`POST /api/m/freevpn/account/register`) на пустом основном слоте модуль создаёт пару ключей Curve25519, отправляет запрос регистрации (`v0a4005/reg`) через `awgm-fetch`, проверяет наличие и корректность `id`, `token`, `peer_pub`, нормализованного `client_ipv4` и `client_ipv6`, сохраняет запись в файл данных и возвращает публичную карточку без секретов. Источник: `internal/warpscout/account.go:363-552`, `internal/warpscout/service.go:796-858`, тест `TestRegisterAccount_V0a4005FlowAndWarpPlusSemantics`.
- **B2** — При неполном или некорректном ответе API Cloudflare (пустые `id` или `token`, неверный ключ пира или клиентский IP) либо при ошибке записи файла данных регистрация WARP завершается ошибкой, а файл данных и состояние в памяти остаются без изменений. Источник: `internal/warpscout/account.go:476-504`, `internal/warpscout/service.go:845-858`, тест `TestRegisterAccount_RejectsMalformedResponse`.
- **B3** — При вызове регистрации на уже заполненном основном слоте с `force=false` возвращается текущий аккаунт без обращения к сети. При `force=true` проверяется, что ключ не занят (**B18**), регистрируется новая пара ключей (при ответе `404` при ротации выполняется новая регистрация) и переносится ранее заданный `custom_ipv4`. Источник: `internal/warpscout/account.go:553-588`, `internal/warpscout/service.go:796-858`, тесты `TestService_RegisterFallbackAndKeyRotation`, `TestSetAccountAddress_PreservedAcrossRotationAndCreateOverride`.
- **B4** — При перевыпуске ключей WARP с активной платной лицензией (`account_type != "free"`) лицензия привязывается к новой регистрации до замены основного слота. Бесплатная лицензия (`account_type == "free"`) не сохраняется в данных и не переносится на новые туннели. Источник: `internal/warpscout/service.go:860-956`, тесты `TestRegister_LicenseCarriedOrOldRegistrationKept`, `TestRegisterAccount_FreeLicenseNotStoredAndNotCarriedToTunnels`.
- **B5** — Если при перевыпуске ключей WARP не удалось перенести прежнюю платную лицензию на новый аккаунт, замена отменяется и прежний аккаунт остаётся в основном слоте без потери данных. Источник: `internal/warpscout/service.go:937-956`, тест `TestRegister_LicenseCarriedOrOldRegistrationKept`.
- **B6** — При обращении к API WARP через пользовательский адрес проксирования (`relay_url`) действующий токен аккаунта на него не передаётся, ошибка разбора `relay_url` скрывает исходный адрес, учётные данные из `proxy_url` удаляются из текстов ошибок, перенаправления HTTP отклоняются, а альтернативный хост `alt_host` вычисляется независимо от переопределения основного адреса API. Источник: `internal/warpscout/account.go:91-195,385-445`, `internal/warpscout/service.go:636-789`, тесты `TestRegisterWithOptions_RelayProxyBypassAndAltHost`, `TestRegisterWithOptions_CustomRelayDoesNotSendExistingToken`, `TestNormalizeRelayBaseURL_ErrorHidesURL`, `TestApiDo_RejectsRedirectsAndDisallowedRelayIPs`, `TestAltAPIBaseFor_IndependentFromPrimaryOverride`, `TestDoAccountOpWithBase_ClosesAllFallbacks`.
- **B7** — При обращении к API WARP локальные и немаршрутизируемые адреса отклоняются для пользовательского адреса проксирования, при разрешении имени сначала пробуются адреса IPv4 и проверяется фактический удалённый адрес соединения (реализация опций на стороне `awgm-fetch` вынесена в **Q3**). Источник: `internal/warpscout/account.go:45-90`, `internal/warpscout/dial_guard.go:19-211`, тесты `TestGuardedDialContext_BlocksLiteralAndResolvedDisallowedIPs`, `TestGuardedDialContext_PinsResolvedIPv4FirstAndVerifiesRemoteAddr`, `TestRegisterWithOptions_DisallowedResolvedRelaySkipsFallbacksAndDefaultSinkholeFallsBack`, `TestIsDisallowedRelayIP_AndPostDialGuard`, `TestWarpClients_DialGuardBlocksResolvedDisallowedIPs`.
- **B8** — При импорте аккаунта WARP (`POST /api/m/freevpn/account/import`) принимаются форматы JSON (`wgcf` и Cloudflare), TOML (`wgcf-account.toml`) и WireGuard/AWG `.conf`, ключи base64 приводятся к каноническому виду, открытый ключ вычисляется из закрытого, повторный импорт идентичного аккаунта идемпотентен без перезаписи равных байтов и без снятия регистрации, а прежняя регистрация в основном слоте отбрасывается только если её ключ не используется живым туннелем. Источник: `internal/warpscout/import.go:17-504`, `internal/warpscout/service.go:958-1009`, тесты `TestParseAccountImport_Formats`, `TestParseAccountImport_CanonicalizesKeys`, `TestImportAccount_DropsUnusedReplacedRegistration`, `TestAccountKeyInUse_BlocksScanReissueDeleteImportAndWatchdog`.
- **B9** — При импорте аккаунта WARP отклоняются с кодом `400` пустые, превышающие 64 КБ и синтаксически некорректные данные, значения с управляющими символами и переводами строк, несоответствующие пары ключей (`PrivateKey`/`PublicKey`) и неверные адреса/CIDR. Если импортируемый ключ занят живым туннелем (**B18**) или учётной записью другого провайдера (межпровайдерная изоляция), возвращается `409`; при сбое списка туннелей (**B19**) или записи на диск возвращается ошибка и данные не изменяются. При замене занятого живым туннелем основного слота другим свободным ключом прежняя регистрация у Cloudflare сохраняется. Источник: `internal/warpscout/import.go:17-504`, `internal/warpscout/service.go:958-989`, тесты `TestParseAccountImport_RejectsInvalidInputs`, `TestParseAccountImport_RejectsHostileFields`, `TestAccountKeyInUse_BlocksScanReissueDeleteImportAndWatchdog`, `TestWarpScoutHandler_RegisterAndImport`.
- **B10** — Аккаунт WARP, импортированный из `.conf` без токена API, допускается для локального создания туннеля и экспорта, но запросы к API Cloudflare (привязка лицензии, удалённая ротация) для него отклоняются с доменной ошибкой `freevpn.token_required`. Источник: `internal/warpscout/service.go:958-989,1217-1246`, тест `TestImportAccount_AndTokenlessGuards`.
- **B11** — Установка и снятие лицензии WARP+ (`POST /api/m/freevpn/account/license`) выполняются в две фазы (`PUT /account` и подтверждающий `GET /account` с восстановлением статуса при обрыве после `PUT`). Ошибки лицензии (неверный ключ, лимит 5 устройств, `429`) распознаются только для запроса лицензии. Для импортированного аккаунта с заполненным полем `license` без поля `account_type` лицензия считается переносимой на новые туннели. Источник: `internal/warpscout/account.go:227-340,589-663`, `internal/warpscout/service.go:860-936,1217-1246`, тесты `TestSetLicense_TwoPhaseRecoveryAndErrors`, `TestShouldCarryLicense_ImportedWithoutTier`, `TestLicenseErrorMapping_OnlyLicenseRequest`.
- **B12** — При ошибке API лицензии, отсутствии токена или сбое записи файла данных прежние параметры аккаунта WARP в памяти и на диске не изменяются. Источник: `internal/warpscout/service.go:1217-1246`, тест `TestSetLicense_TwoPhaseRecoveryAndErrors`.
- **B13** — Настройка пользовательского адреса IPv4 (`POST /api/m/freevpn/account/address`) принимает адрес IPv4 с маской `/32` или без неё, приводит его к виду `a.b.c.d/32`, сохраняет значение при перевыпуске ключей и допускает переопределение при создании туннеля. Пустая строка сбрасывает адрес на выданный при регистрации (`172.16.0.2/32`). Источник: `internal/warpscout/conf.go:162-207`, `internal/warpscout/service.go:1247-1267,1348-1391`, `internal/api/warpscout.go:447-502`, тесты `TestNormalizeTunnelIPv4`, `TestSetAccountAddress_PreservedAcrossRotationAndCreateOverride`, `TestWarpOps_AddressAndUsedIPv4`.
- **B14** — При попытке задать адрес IPv6, некорректную строку или адрес, уже занятый другим туннелем ядра, `POST /api/m/freevpn/account/address` возвращает ошибку и не меняет файл данных. При сбое записи диска прежнее значение сохраняется. Источник: `internal/warpscout/conf.go:162-207`, `internal/warpscout/service.go:1247-1267`, тест `TestWarpOps_AddressAndUsedIPv4`.
- **B15** — Локальное удаление аккаунта WARP (`POST /api/m/freevpn/account/delete`) удаляет запись из файла данных, если открытый ключ не используется ни одним туннелем (**B18**). При занятом ключе или ошибке записи диска возвращается ошибка и данные остаются без изменений. Источник: `internal/warpscout/service.go:1268-1305`, тест `TestAccountKeyInUse_BlocksScanReissueDeleteImportAndWatchdog`.
- **B16** — При создании туннеля с `reuse_account=false` модуль регистрирует отдельный аккаунт WARP без перезаписи основного слота, сохраняет его в `tunnel_accounts` и переносит платную лицензию (при ошибке переноса туннель всё равно создаётся, а в ответе возвращается предупреждение `warnings`). Если создать туннель не удалось, временная регистрация отбрасывается. Записи `tunnel_accounts` для удалённых пользователем туннелей очищаются при сверке и следующем создании. Источник: `internal/warpscout/service.go:1011-1066,1187-1215,1393-1468`, тесты `TestEnsureDistinctAccount_NeverOverwritesSlot`, `TestApplyCreate_AccountPerTunnel`, `TestApplyCreate_FailureDropsRegistration`, `TestApplyCreate_CollectsAccountsOfDeletedTunnels`, `TestApplyCreate_CarriesLicense`, `TestApplyCreate_LicenseWarnings`.
- **B17** — Офлайн-режим повторного использования основного аккаунта (`reuse_account=true`) позволяет создать ровно один туннель на ключе уже сохранённого аккаунта без обращения к API Cloudflare, но отклоняет создание второго туннеля на том же ключе. Операции над аккаунтами (`register`, `import`, `license`, `delete`), `apply` с `reuse_account=true` и захват ключа сканера выполняются последовательно под единой блокировкой. Источник: `internal/warpscout/service.go:796-805,1627-1689,2108-2260`, тесты `TestAccountOps_Serialized`, `TestApply_OfflineReuseAccountAndSecondTunnelGuard`, `TestApply_ReuseAccount_SerializedWithReissueAndConcurrentApply`, `TestScanKey_SerializedWithReuseApply`.
- **B18** — Перед сканированием, перевыпуском, импортом, удалением аккаунта и автопереключением модуль запрашивает у ядра открытые ключи всех туннелей и отклоняет операцию, если проверяемый ключ занят любым другим туннелем (включая внешний защищённый или неучтённый в `tunnel_accounts`). Источник: `internal/warpscout/service.go:1068-1158,1594-1689`, `internal/api/warpscout.go:396-445`, тесты `TestAccountKeyInUse_BlocksScanReissueDeleteImportAndWatchdog`, `TestWatchdog_SwapSkipsWhenPrimaryKeyUsedByUnrecordedSiblingTunnel`, `TestWarpTunnelOps_ProtectedExternalTunnelBlocksScanAndReissue`.
- **B19** — Если запрос списка туннелей и их ключей к ядру завершился ошибкой, проверка занятости ключа завершается отказом и зависимая операция не выполняется. Источник: `internal/warpscout/service.go:1068-1158`, `internal/api/warpscout.go:396-445`, тесты `TestAccountKeyGuard_FailsClosedOnTunnelListError`, `TestWarpTunnelOps_ListReturnsErrorOnSystemListFailure`.

### Сканирование адресов WARP и адаптивный подбор маски

- **B20** — Запуск ручного сканирования (`POST /api/m/freevpn/scan/start`) проверяет корректность эндпоинтов, подсетей CIDR, портов, `max_hits`, `max_candidates`, таймаутов, протокола и `override_awg`, выбирает сетевой интерфейс маршрута (`scan_interface`) и подбирает свободный ключ (допускается ключ единственного туннеля, если он не нарушает **B18**). Источник: `internal/warpscout/service.go:646-656,1306-1347,1470-1815,2486-2505`, тесты `TestInputValidation`, `TestValidEndpoint`, `TestEndpointIPv4`, `TestScanInterfaceRouteSelection`, `TestManualScan_FallsBackToKeyOfSingleTunnel`.
- **B21** — При некорректных параметрах `POST /api/m/freevpn/scan/start` возвращает `400`, при отсутствии пригодного аккаунта или занятом ключе — `409`, при уже работающем сканере или `find-junk` — `409` (`freevpn.scanner_busy`), а при отсутствии внешнего бинаря `awgm-warpscout` — `503` (`freevpn.scanner_unavailable`, с учётом **Q6**). Файл данных не изменяется. Источник: `internal/warpscout/service.go:1691-1755`, `internal/warpscout/engine.go:18-106`, тест `TestInputValidation`.
- **B22** — Обмен с внешним исполнителем `awgm-warpscout` идёт по фиксированному пути бинаря (переменные окружения не подменяют путь). Конфигурация и `private_key` передаются строго в `stdin` в формате JSON и никогда не попадают в `argv` и `env`. Из `stdout` читаются строки JSONL размером до 1 MiB, из `stderr` — не более 2 KiB. Источник: `internal/warpscout/engine.go:18-249`, тесты `TestBinaryRunner_LongLines`, `TestBinaryRunner_IgnoresEnv`.
- **B23** — По истечении предельного времени или при остановке процессу `awgm-warpscout` отправляется `SIGTERM` с ожиданием до 3 с, затем `SIGKILL`, после чего слот сканера гарантированно освобождается для следующего запуска. Источник: `internal/warpscout/engine.go:130-185`, тест `TestManualScan_DeadlineFreesEngine`.
- **B24** — Найденные сканером адреса (`hits`) очищаются от дубликатов, сортируются по возрастанию `rtt_ms` (записи с `rtt_ms <= 0` переносятся в конец списка), обрезаются до `max_hits`, сохраняются в памяти и публикуются в поток `freevpn.scan`. Источник: `internal/warpscout/service.go:1750-1863`, тесты `TestManualScan_CollectsSortedHits`, `TestManualScan_TrimsHitsToMaxHits`, `TestSortHits_UnmeasuredPingLast`.
- **B25** — Остановка ручного сканирования (`POST /api/m/freevpn/scan/stop`) отменяет активный прогон, завершает `awgm-warpscout` и сохраняет уже собранные результаты в памяти. Повторный вызов при отсутствии активного сканирования возвращает `200` без ошибки. Источник: `internal/warpscout/service.go:1817-1824`, `internal/api/warpscout.go:1794-1810`.
- **B26** — Преобразование шаблонов CPS (`I1`–`I5`: `<b ...>`, `<r ...>`, `<c>`, `<t>`) в байты ограничивается предельной длиной. `EnsureSignature` строит и подгоняет сигнатуру по пресету и домену (`fitSignature`), сохраняет пользовательскую сигнатуру при неизменном пресете, перегенерирует при смене пресета или домена, нормализует `content_padding` (`C1`/`C2`) и проверяет пакеты `I1`–`I5` для именованного `override_awg`. Источник: `internal/warpscout/conf.go:22-252`, `internal/warpscout/service.go:495-528,2040-2106`, тесты `TestCPSToRaw`, `TestCPSToRaw_Limit`, `TestFitSignature`, `TestValidateOverrideAWG_NamedProfileChecksPackets`, `TestNormalizeContentPadding`, `TestSaveConfig_PreservesCustomSignature`, `TestSaveConfig_SamePresetKeepsSignature`, `TestSaveConfig_SignatureDomainAndPresetRegenerates`.
- **B27** — При сборке конфигурации WARP подставляются безопасные параметры AWG, включая поля AWG 3.0 и AWG 3.1 без привязки к версии прошивки или модуля ядра (определение возможностей ядра вынесено в **Q5**). Источник: `internal/warpscout/conf.go:253-364`, тесты `TestBuildConf_WarpSafeAWG`, `TestBuildConfWithOptions_AWG3AndSafeWARP`, `TestBuildConfWithOptions_AWG31FlagsAndKernelGating`.
- **B28** — Адаптивный подбор маски (`adaptive`) включается только при `adaptive=true`, протоколе AWG и внешнем WARP. При выключенном `adaptive`, обычном `wg` или вложенном WARP выполняется единственный прогон с текущей маской. Границы параметров `adaptive` нормализуются при сохранении конфигурации. Источник: `internal/warpscout/adaptive.go:15-162`, `internal/warpscout/store.go:499-530`, тесты `TestAdaptive_OffWGOrNested_SingleRunWithCurrentMask`, `TestNormalizeFiltersAdaptiveBounds`.
- **B29** — При `adaptive=true` сначала проверяется текущая маска. Если она даёт попадания, альтернативные профили не перебираются. Если попаданий нет, последовательно проверяются альтернативные профили в пределах бюджета времени до первого сработавшего, а победившая маска прикрепляется к каждому найденному адресу и применяется при `swap`. Источник: `internal/warpscout/adaptive.go:15-162`, `internal/warpscout/service.go:1750-1805`, `internal/warpscout/watchdog.go:470-555`, тесты `TestAdaptive_CurrentMaskWorks_NoAlternatives`, `TestAdaptive_CurrentMaskBlocked_FirstWorkingAlternativeWins`, `TestAdaptive_AllBlocked_TriesEveryProfileWithinBudget`, `TestSwap_Adaptive_AppliesWinningMask`, `TestStartScan_Adaptive_HitCarriesMask`.
- **B30** — В режиме `adaptive=true` ошибка самого сканера на текущей маске прекращает поиск без перебора альтернатив, исчерпание бюджета времени завершает поиск без ошибки, а отмена родительского контекста останавливает поиск немедленно. Источник: `internal/warpscout/adaptive.go:15-162`, тесты `TestAdaptive_BudgetExpiry_StopsWithoutError`, `TestAdaptive_EngineErrorOnCurrentMask_NoAlternatives`, `TestAdaptive_ParentCancel_StopsSearch`.

### Подбор параметров маскировки `find-junk`

- **B31** — Запуск подбора параметров маскировки (`POST /api/m/freevpn/find-junk/start`) для внешнего WARP выбирает по одному кандидату из каждой подсети WARP и расширяет предельное время серии, фиксирует единый `scan_interface` на всю серию попыток, чередует домены и пресеты с учётом переопределений AWG 3.0 и 3.1 и присваивает уникальный `run_id`. Источник: `internal/warpscout/findjunk.go:65-575`, `internal/api/warpscout.go:1812-1830`, тесты `TestFindJunk_ReachesThresholdAndApplies`, `TestFindJunk_OuterWarp_SamplesOnePerAllSubnetsAndExpandsDeadline`, `TestFindJunk_PinsScanInterfaceAcrossAllAttempts`, `TestStartFindJunk_DomainRotationAndAWG31Overrides`, `TestWarpScoutHandler_FindJunkEndpoints`.
- **B32** — При некорректных параметрах `POST /api/m/freevpn/find-junk/start` возвращает `400`, при занятом сканере или отсутствии пригодного аккаунта — `409`, при отсутствии бинаря `awgm-warpscout` — `503`. Сохранённая конфигурация не изменяется. Источник: `internal/warpscout/findjunk.go:287-360`, `internal/api/warpscout.go:1812-1830`.
- **B33** — Незавершённые попытки `find-junk` (где сканер не прошёл всю выборку) не участвуют в ранжировании и не допускаются к применению. При достижении целевого порога рабочих попаданий серия завершается досрочно. Источник: `internal/warpscout/findjunk.go:200-570`, тесты `TestFindJunk_IncompleteAttempts_NotRankedOrApplied`, `TestFindJunk_ReachesThresholdAndApplies`.
- **B34** — Остановка `find-junk` (`POST /api/m/freevpn/find-junk/stop`) завершает текущий процесс сканера и сохраняет в памяти лучшую завершённую попытку вместе с `run_id` для последующего ручного применения. Источник: `internal/warpscout/findjunk.go:578-587`, `internal/api/warpscout.go:1832-1848`, тест `TestFindJunk_StopKeepsBestAndApplyWorks`.
- **B35** — Применение результата `find-junk` (`POST /api/m/freevpn/find-junk/apply`) позволяет выбрать конкретную завершённую попытку и переопределить поля AWG 3.0 и 3.1, обновляя в файле данных только раздел `awg` без изменения остальных настроек. Источник: `internal/warpscout/findjunk.go:588-704`, `internal/warpscout/store.go:350-363`, `internal/api/warpscout.go:1850-1881`, тесты `TestFindJunk_StoreTransactionalAndNarrowSetAWG`, `TestApplyFindJunkRequest_SelectsAttemptAndOverridesAWG3`, `TestWarpScoutHandler_FindJunkApply_BodyAndBackcompat`.
- **B36** — Применение результата `find-junk` отклоняется, пока подбор ещё выполняется (`409`), при несовпадении `run_id` (`409`), при отсутствии рабочих попаданий (`409`) и при ошибке записи диска (с откатом изменений в памяти). Источник: `internal/warpscout/findjunk.go:588-704`, тесты `TestFindJunk_ZeroWorking_RejectsAutoAndManualApply`, `TestFindJunk_ApplyRejectsWhileRunningAndBindsToRunID`, `TestFindJunk_StoreTransactionalAndNarrowSetAWG`.

### Конфигурация, туннели, экспорт, статистика и история

- **B37** — Сохранение конфигурации (`POST /api/m/freevpn/config`) проверяет и нормализует режим (`single` оставляет активным ровно один профиль автопилота, `multi` — несколько), `content_padding`, `allowed_countries`, `max_rtt_ms`, `auto_rename`, границы `adaptive` и профиль маскировки, сохраняет файл данных и пересогласует подписки на `PingCheck`. Источник: `internal/warpscout/store.go:336-349,499-624`, `internal/warpscout/service.go:1865-2015`, `internal/api/warpscout.go:1906-1930`, тесты `TestNormalizeConfig_SingleModeKeepsOnlyActive`, `TestSaveConfig_Validation`, `TestServiceSaveConfig_ContentPaddingValidation`, `TestWatchedTunnels_RespectsModeAndEnabled`.
- **B38** — При невалидных параметрах `POST /api/m/freevpn/config` возвращает `400` без изменения файла данных. При сбое записи диска прежняя конфигурация в памяти восстанавливается и возвращается `500`. Источник: `internal/warpscout/store.go:336-349`, `internal/warpscout/service.go:1865-1960`, тест `TestSaveConfig_Validation`.
- **B39** — Создание туннеля (`POST /api/m/freevpn/apply`, `action="create"`) формирует WireGuard/AmneziaWG конфиг (WARP или Proton), очищает имя туннеля от недопустимых символов и при `auto_rename=true` выводит имя с кодом площадки (`DeriveWarpTunnelName`), вызывает `POST /tunnels` у ядра (`tunnels.write`, `core.sock`) и записывает выданный `id` в `owned` и `tunnel_accounts`. Модуль не включает и не запускает созданный туннель — включение и удаление выполняет только пользователь. Источник: `internal/warpscout/service.go:2108-2310`, `internal/warpscout/conf.go:366-381`, `internal/api/warpscout.go:635-716,874-887`, тесты `TestApply_CreateWithAutopilotSingleMode`, `TestDeriveWarpTunnelName`, `TestSanitizeConfName`.
- **B40** — При сбое `POST /tunnels` временная регистрация WARP отбрасывается (**B16**); каскадное создание вложенного WARP в первый PR не входит (**Q11**, вариант (б)). Ошибка настройки профиля автопилота после успешного создания туннеля не отменяет создание и возвращается в предупреждениях. Источник: `internal/warpscout/service.go:2108-2310`, `internal/api/warpscout.go:635-716`, тесты `TestWarpOps_CreateCascadeRollsBackWhenViaFails`, `TestApply_AutopilotFailureIsNotAnError`.
- **B41** — Обновление туннеля (`POST /api/m/freevpn/apply`, `action="swap"`) применяется только к туннелям из `owned` (с проверкой точного совпадения `mode` и `id`, а также повторной сверкой владения, защиты и неизменности эндпоинта перед записью) через `PUT /tunnels/{id}` в форме панели (`tunnels.write`). Сохраняются посторонние поля туннеля, переносится найденная сканером маска обфускации, при `protocol="wg"` очищаются поля AWG, при `auto_rename=true` обновляется имя карточки туннеля и связанного профиля (при `auto_rename=false` имя не меняется). Незавершённые операции фиксируются в `pending_ops` до подтверждения; при неопределённом отказе ядра запись не повторяется вслепую, а восстанавливается перечитыванием состояния туннеля. Перезапуском туннеля управляет ядро (см. **Q2**). Источник: `internal/warpscout/service.go:2312-2485`, `internal/api/warpscout.go:889-1205`, тесты `TestWarpOps_ManagedProtection`, `TestWarpOps_SwapManagedKeepsForeignFields`, `TestWarpOps_Rename`, `TestWarpOps_SwapManaged_UpdatesObfuscationAndRestartsActiveTunnel`, `TestWarpOps_SwapManaged_ProtocolWGClearsKernelAndRejectsNative`, `TestApply_SwapUpdatesTunnelCardName`, `TestApply_Swap_PropagatesScannerAWGAndRejectsNativeWGWithPlainWG`, `TestAutoRenameDisabled_SkipsWatchdogAndManualRename`.
- **B42** — При попытке `swap` для чужого или защищённого туннеля (либо при несовпадении `mode`/`id`) возвращается `403`, при пустом `target_id` или несовместимом сочетании режима `native` с обычным `wg` — `400`, при наличии активной незавершённой операции `pending_ops` для того же туннеля или внешнем изменении эндпоинта во время подготовки — `409` (`freevpn.conflict`). При однозначном отказе `PUT /tunnels/{id}` маркер `pending_ops` снимается и история не сдвигается; при неопределённом сбое связи с ядром либо при сбое записи `AWGM_DATA_FILE` после уже выполненного обновления туннеля состояние остаётся под защитой `pending_ops` до сверки перечитыванием без повторного изменения туннеля. Источник: `internal/warpscout/service.go:2312-2428`, `internal/api/warpscout.go:889-1120`, тесты `TestWarpOps_SwapManagedRefusals`, `TestWarpOps_SwapManaged_ProtocolWGClearsKernelAndRejectsNative`, `TestApply_Swap_PropagatesScannerAWGAndRejectsNativeWGWithPlainWG`.
- **B43** — `GET /api/m/freevpn/targets` опрашивает каждый туннель ядра не более одного раза (без лишних обращений к другим туннелям при отсутствии `via`) и возвращает управляемые цели с метаданными источников маскировки и `via` без секретов. `GET /api/m/freevpn/state` возвращает публичные карточки аккаунтов, конфигурацию, состояние сканера и `find-junk`, историю и статистику. Источник: `internal/warpscout/service.go:413-485,594-618`, `internal/api/warpscout.go:228-395,504-547,718-866,1605-1640`, тесты `TestWarpTunnelOps_ViaMetadataAndObfuscationSources`, `TestWarpOps_GetWithoutViaQueriesOnlyItself`, `TestWarpOps_ListQueriesEachTunnelOnce`, `TestWarpTunnelOps_ObfuscationSources_AWG3AndExportHandler`.
- **B44** — При ошибке опроса списка туннелей у ядра `GET /api/m/freevpn/targets` возвращает ошибку (`502`), а не пустой список. Источник: `internal/api/warpscout.go:365-395,1621-1640`, тест `TestWarpTunnelOps_ListReturnsErrorOnSystemListFailure`.
- **B45** — Экспорт конфигурации `.conf` (`POST /api/m/freevpn/export`) по явному действию пользователя проверяет и нормализует ключи, IPv4, эндпоинт (отклоняя управляющие символы), MTU (`576..=1500`) и параметры AWG/AWG 3.0/3.1, выбирает основной слот WARP либо учётную запись конкретного собственного WARP-туннеля (`owned`/`tunnel_accounts`, изолированно от других провайдеров) и формирует текст `.conf` (включая `PrivateKey`, скрытый в `Debug`). При отсутствии аккаунта (`409`), попытке экспортировать чужой туннель (`403`) или невалидных параметрах (`400`) возвращается ошибка без изменения данных. Источник: `internal/warpscout/conf.go:253-364`, `internal/warpscout/service.go:2507-2553`, `internal/api/warpscout.go:1973-1984`, тесты `TestServiceExportConf`, `TestWarpTunnelOps_ObfuscationSources_AWG3AndExportHandler`.
- **B46** — Оперативные счётчики проверок и замеры статистики обновляются только в памяти и не вызывают записи файла данных на флеш. На диск статистика сохраняется при смене сервера или явном сбросе. Источник: `internal/warpscout/store.go:419-465`, `internal/warpscout/watchdog.go:164-260`, тесты `TestStats_ChecksDoNotWriteFile`, `TestAutopilotStats_CollectionPersistenceAndReset`.
- **B47** — Сброс статистики (`POST /api/m/freevpn/stats/reset`) обнуляет счётчики выбранного профиля или всех профилей, а очистка истории (`POST /api/m/freevpn/history/clear`) очищает буфер событий переключения с атомарной записью файла данных. Источник: `internal/warpscout/store.go:385-445`, `internal/warpscout/service.go:530-592`, `internal/api/warpscout.go:1932-1971`, тесты `TestAutopilotStats_CollectionPersistenceAndReset`, `TestWarpScoutHandler_ClearHistory`.
- **B48** — При отказе записи файла данных во время сброса статистики или очистки истории прежние значения в памяти восстанавливаются и возвращается ошибка `500`. Источник: `internal/warpscout/store.go:403-445`, `internal/warpscout/service.go:530-592`, тест `TestClearHistory_ClearsAndRollsBackOnSaveError`.

### Автопереключение по событиям `PingCheck`

- **B49** — Для активных профилей автопилота модуль подписывается на события `tunnel.check` (`PingCheck`) ядра без собственных таймеров опроса и без пауз повтора. На каждое подлинное событие `failed` (включая повторные `failed`, пока туннель лежит, с новой меткой времени или причиной) для туннеля из `owned` выполняется не более одной смены сервера без блокировки до `recovered`: для WARP запускается сканер с собственным ключом туннеля (и адаптивной маской при `adaptive=true`, с исключением текущего отказавшего эндпоинта) и вызывается `PUT /tunnels/{id}`, для Proton выбирается следующий сервер и вызывается `PUT /tunnels/{id}` с новым `Endpoint` и `Peer.PublicKey`. Точные дубликаты `failed` (та же метка времени и причина) и устаревшие события с более ранней меткой времени игнорируются и не искажают статистику; при активной незавершённой `pending`-операции или втором профиле того же туннеля замена откладывается до `pending recovery`. Разовый разбор/оценка `/cdn-cgi/trace` не запускает фоновых таймеров; автоматическое отслеживание площадки `DME`/`LED` и `max_rtt_ms` в первом PR не выполняется (**Q1**). Источник: `internal/warpscout/watchdog.go:39-115,432-643`, `internal/warpscout/proton_watch.go:18-103`, `internal/warpscout/trace.go:1-85`, `rust/crates/awgm-mod-freevpn/src/autopilot.rs`, тесты `TestReconcileWatchers`, `TestWatchdog_DMEPolymorphTriggersSwap`, `TestWatchdog_Swap_PropagatesScannerAWG`, `TestWatchdog_ProtonSwapsToNextServer`, `TestParseTrace`, `TestHTTPTraceProber_LatencyMetrics`.
- **B50** — Событие восстановления `PingCheck` фиксирует возврат туннеля в рабочее состояние и длительность простоя в памяти без записи на флеш и без переименования здорового туннеля, а также снимает флаг ожидания следующего цикла (при отсутствии незавершённой `pending`-операции). Устаревшие (с более ранней меткой времени) и дублирующие события `Recovered` игнорируются идемпотентно без повторного учёта в статистике и без сброса активного простоя. Источник: `internal/warpscout/watchdog.go:164-260,301-419`, тест `TestWatchdog_HealthyCheckDoesNotRename`.
- **B51** — Автопереключение не выполняется при неактивном WAN, для чужих, защищённых или выключенных туннелей, при несовпадении `(mode, id)` или типа провайдера, при активной незавершённой операции `pending_ops`, а также при конфликте ключа (**B18**). Включённые профили в `POST /api/m/freevpn/config` также допускают только туннели из `owned`. Во время автопереключения модуль никогда не регистрирует новый аккаунт WARP и не сканирует через WARP-туннель с его же собственным ключом (включая случай, когда `default_wan_iface` совпадает с интерфейсом заменяемого туннеля). Источник: `internal/warpscout/watchdog.go:301-419,607-642`, тесты `TestWatchdog_WANDownNoAction`, `TestWatchdog_RefusesProtectedAndForeign`, `TestWatchdog_SwapDoesNotScanThroughWarpWithItsOwnKey`, `TestWatchdog_CascadeSwapNeverRegisters`, `TestWatchdog_SwapScansWithTargetsOwnPrimaryKey`, `TestWatchdog_SwapSkipsWhenPrimaryKeyUsedByUnrecordedSiblingTunnel`.
- **B52** — Если при автопереключении сканер не нашёл рабочих адресов, туннель был остановлен, удалён, защищён, утратил владение или сменил эндпоинт внешне по ходу операции либо `PUT /tunnels/{id}` завершился ошибкой, то туннель не переводится в несогласованное состояние, а таймер повторной попытки не запускается (модуль ждёт восстановления `PingCheck` или ручного действия пользователя). При неопределённом сбое связи с ядром (`TunnelsUnavailable`) либо при сбое сохранения `AWGM_DATA_FILE` после уже выполненного обновления туннеля операция фиксируется как `pending` (`PendingRecovery`), блокирует наложение повторных замен и восстанавливается перечитыванием состояния туннеля у ядра без слепой повторной отправки `PUT /tunnels/{id}`. Источник: `internal/warpscout/watchdog.go:555-686`, тесты `TestWatchdog_PostSwapTunnelStoppedOrGetError`, `TestWatchdog_SwapErrorBacksOff`, `TestWatchdog_NoHitsBackoff`.

### Провайдер ProtonVPN

- **B53** — Подключение ProtonVPN (`POST /api/m/freevpn/proton/connect`) работает напрямую с официальным API `https://vpn-api.proton.me` без стороннего сервиса и без согласия третьей стороны (см. **Q7**), создаёт 32-байтовый `seed`, выводит из него ключ Ed25519 (PEM для сертификата) и ключ WireGuard X25519, получает официальную гостевую сессию (`/auth/v4/sessions` + `/auth/v4/credentialless`), запрашивает клиентский сертификат (`/vpn/v1/certificate`) и список бесплатных серверов (`/vpn/v2/logicals?WithEntriesForProtocols=WireGuardUDP&WithState=true`) через `awgm-fetch request` (лимит 16 МиБ/60 с, потоковый разбор), сохраняет аккаунт и серверы и возвращает публичную сводку без секретов; повторный вызов при существующей Free-сессии не сжигает новую гостевую сессию старым ключом (`409 conflict`/`key_in_use`). Источник: `internal/warpscout/proton.go:95-430`, `internal/warpscout/proton_ops.go:73-153`, `internal/api/warpscout_proton.go:32-52`; официальный гостевой поток по `MODULES.md` §9.
- **B54** — При некорректном имени сетевого интерфейса (`interface`/`ifname`) `POST /api/m/freevpn/proton/connect` возвращает `400` (`freevpn.invalid_input`) без сетевых вызовов. При сетевой ошибке, неполной сессии, отказе API или сбое записи файла данных возвращается ошибка без изменения данных. Источник: `internal/warpscout/proton_ops.go:73-153`, `internal/api/warpscout_proton.go:32-52`.
- **B55** — Импорт конфигурации ProtonVPN (`POST /api/m/freevpn/proton/import`) разбирает стандартный `.conf` ProtonVPN (`PrivateKey`, `Address`, `Peer.PublicKey`, `Endpoint`, опциональные параметры), сохраняет аккаунт без токенов сессии и запись сервера. При невалидном `.conf` (`400`) или ошибке записи диска (`500`) файл данных не изменяется. Источник: `internal/warpscout/proton.go:432-541`, `internal/warpscout/proton_ops.go:203-240`, `internal/api/warpscout_proton.go:54-74`, тест `TestParseProtonConf`.
- **B56** — Обновление серверов и сертификата ProtonVPN (`POST /api/m/freevpn/proton/refresh`) по явному запросу пользователя обновляет список серверов (`/vpn/v2/logicals?WithEntriesForProtocols=WireGuardUDP&WithState=true`) и сертификат (`/vpn/v1/certificate`) в `https://vpn-api.proton.me`. При ответе `401` однократно обновляет `access_token` через `/auth/v4/refresh` по сохранённому `refresh_token`, атомарно сохраняет ротацию токенов до повтора и повторяет запрос. Источник: `internal/warpscout/proton.go:290-360`, `internal/warpscout/proton_ops.go:155-201`, `internal/api/warpscout_proton.go:76-96`, тест `TestProtonRefresh_ExpiredTokenRefreshedAtProton`.
- **B57** — При вызове `POST /api/m/freevpn/proton/refresh` для импортированного аккаунта без токенов возвращается `409` (`freevpn.proton_no_session`). При сетевом сбое, отказе обновления токена или ошибке записи диска прежние данные аккаунта и списка серверов сохраняются. Источник: `internal/warpscout/proton_ops.go:155-201`, `internal/api/warpscout_proton.go:76-96`.
- **B58** — Измерение задержки серверов ProtonVPN (`POST /api/m/freevpn/proton/ping`) в первый PR не входит (**Q8**, вариант (б)): маршрут не регистрируется (фейковый `503` не возвращается), а замер RTT серверов Proton без межмодульного вызова `icmpprobe` остаётся на будущее после появления механизма в ядре. Источник: `internal/warpscout/proton_ops.go:242-269`, `internal/api/warpscout_proton.go:98-117`.
- **B59** — Удаление аккаунта ProtonVPN (`POST /api/m/freevpn/proton/delete`) проверяет, что открытый ключ Proton не занят ни одним туннелем (**B18**), и удаляет аккаунт вместе со списком серверов. При занятом ключе (`409`) или сбое записи диска (`500`) данные остаются без изменений. Источник: `internal/warpscout/proton_ops.go:271-322`, `internal/api/warpscout_proton.go:119-129`.
- **B60** — Создание и переключение туннеля ProtonVPN (`apply` с `provider="proton"`): при `create` создаётся туннель через `POST /tunnels` с ключом аккаунта Proton и параметрами выбранного сервера, а при `swap` через `PUT /tunnels/{id}` обновляются одновременно и `Endpoint`, и `Peer.PublicKey` нового сервера. При ошибке запроса к ядру данные модуля не изменяются. Источник: `internal/warpscout/service.go:2190-2260,2375-2428`, `internal/api/warpscout.go:63-67,1065-1105`, тесты `TestApply_ProtonCreateAndSwap`, `TestWarpOps_ProtonSwapChangesPeerKey`.

### Вложенный WARP (вне объёма первого PR, Q11)

- **B61** — Вне объёма первого PR (решение **Q11**, вариант (б)): вложенный WARP, слот `inner_account`, `via_tunnel` и `nestedSignatureMax` в коде отсутствуют и не заявляются; возврат функции потребует отдельного решения и подтверждения формы `connect.via` (**Q10**).

### Жизненный цикл модуля и защита секретов

- **B62** — При старте модуль читает `AWGM_DATA_FILE`, завершает возможные осиротевшие процессы `awgm-warpscout` по пути исполняемого файла, сверяет `owned`, `tunnel_accounts` и незавершённые `pending_ops` со списком туннелей ядра (удаляя ссылки на туннели, удалённые пользователем, и восстанавливая `pending_ops` перечитыванием без слепого повтора записей), восстанавливает подписки на события `PingCheck` и публикует `freevpn.state`. Источник: `internal/warpscout/service.go:334-368`, `internal/warpscout/store.go:95-145`, `MODULES.md` §3, §5, §6.
- **B63** — Если `AWGM_DATA_FILE` содержит повреждённый JSON или неподдерживаемую версию схемы, модуль немедленно завершается с кодом `78` без модификации файла и без переноса его в карантин (см. **Q4**). Источник: `internal/warpscout/store.go:103-145`, `MODULES.md` §5, §6.
- **B64** — При остановке (`SIGTERM`) модуль выставляет флаг отмены активных запросов `awgm-fetch` (дочерний процесс завершается и переиспользуется; на Linux дополнительно защищён `PR_SET_PDEATHSIG`), отменяет активные задачи сканера и `find-junk`, завершает дочерний процесс `awgm-warpscout` (`SIGTERM`, до 3 с, затем `SIGKILL`), закрывает сокет и завершается с кодом `0`. Пользовательские туннели в ядре и NDMS не отключаются и не удаляются. Источник: `internal/warpscout/engine.go:130-185`, `internal/warpscout/service.go:369-387`, `MODULES.md` §6.
- **B65** — При удалении модуля или старте без файла данных модуль находит и завершает осиротевшие процессы `awgm-warpscout` по `/proc/<pid>/exe`, а при удалении дополнительно очищает собственные каталоги данных и временных файлов. Пользовательские туннели в NDMS не удаляются. Источник: `internal/warpscout/engine.go:18-106`, `MODULES.md` §6.
- **B66** — Поля `token`, `private_key`, `license` (WARP) и `seed`, `private_key`, `uid`, `access_token`, `refresh_token` (Proton) исключены из всех ответов `GET /state`, `GET /targets`, событий `resources`/`streams` и журналов. Единственная точка раскрытия `private_key` — явный пользовательский запрос `POST /api/m/freevpn/export` (**B45**). Источник: `internal/warpscout/types.go:65-81`, `internal/warpscout/proton.go:75-92`, `internal/warpscout/account.go:91-170`, `internal/warpscout/service.go:2507-2553`, тест `TestServiceExportConf`.

## Старт, остановка, удаление

- **Старт (полное приведение к желаемому состоянию)**:
  1. Читает `AWGM_DATA_FILE`. Если файла нет — инициализирует пустое состояние (`schema_version: 1`). Если файл повреждён или имеет неподдерживаемую версию — немедленно завершается с кодом **`78`** без изменения файла и без переноса в карантин (**B63**, **Q4**).
  2. Проверяет связь с ядром (`core.sock`), наличие выданных прав (`capabilities`) и обязательных исполнителей (`awgm-fetch`, а также `awgm-warpscout`, если по **Q6** выбран выход `69`).
  3. Находит и завершает возможные осиротевшие процессы `awgm-warpscout` по `/proc/<pid>/exe` на фиксированный путь бинаря (**B62**).
  4. Сверяет `owned` и `tunnel_accounts` со списком туннелей ядра, удаляя ссылки на туннели, удалённые пользователем, и при изменении сохраняет `AWGM_DATA_FILE` атомарно (временный файл, `fsync`, `rename`).
  5. Подписывается на события `PingCheck` ядра для активных профилей автопилота и публикует начальный снимок `freevpn.state`.
- **Поиск своего в системе без файла данных**:
  - Процессы `awgm-warpscout` находятся по `/proc/<pid>/exe`, совпадающему с фиксированным путём бинаря сканера.
  - Созданные модулем туннели опознаются ядром по метке создателя (`tunnels.write`). При отсутствии файла данных модуль не удаляет и не отключает туннели пользователя.
- **Остановка (`SIGTERM`)**: выставляет флаг отмены активных запросов `awgm-fetch` (дочерний процесс завершается немедленно и дополнительно защищён `PR_SET_PDEATHSIG` на Linux при аварийной гибели модуля), отменяет задачи сканера и `find-junk`, завершает дочерний процесс `awgm-warpscout` (`SIGTERM`, до 3 с, затем `SIGKILL`), закрывает сокет и завершается с кодом **`0`**. Туннели пользователя и их состояние в NDMS и ядре не изменяются (**B64**).
- **Удаление модуля**: хук `awgm-mod-freevpn uninstall` выходит с кодом `0` без сокета и без изменения данных/туннелей; `AWGM_RUN_DIR` и (при удалении с настройками) `AWGM_DATA_FILE` очищает ядро (`MODULES.md §4–§5, §9`). Туннели пользователя в NDMS не удаляются — туннелями владеет ядро, удаляет их только пользователь (**B65**).
- **Коды выхода**:
  - `0` — штатное завершение по `SIGTERM`/`SIGINT` или успешный хук `uninstall`.
  - `69` — зарезервирован под обязательные зависимости (`MODULES.md §4`); текущая реализация модуля стартует без `POST /blocked`, честно отражая доступность транспорта и сканера полями `fetchAvailable` / `scannerAvailable` в `GET /state`.
  - `75` — временный сбой окружения на старте (недоступен `core.sock`, занят сокет модуля — супервизор может повторить запуск).
  - `78` — неисправимая ошибка конфигурации или повреждённый `AWGM_DATA_FILE` (автоматический перезапуск запрещён).

## Данные

- **Файл данных (`AWGM_DATA_FILE`, права `0600`)**:
  - `schema_version`: `1` (по умолчанию `1`).
  - `account`: основной слот WARP (`id`, `device_id`, `public_key`, `ipv4`, `ipv6`, `custom_ipv4`, `peer_pub`, `account_type`, `warp_plus`, `created_at`, `updated_at`, секреты `token`, `private_key`, `license`). По умолчанию `null`.
  - `tunnel_accounts`: массив индивидуальных аккаунтов WARP, привязанных к `tunnel_id` (секреты `token`, `private_key`, `license`). По умолчанию `[]`.
  - `proton`: аккаунт ProtonVPN (`public_key`, `cert_pem`, `cert_expires_at`, `servers` с полями `name`, `entry_ip`, `exit_ip`, `country`, `public_key`, `load`, `imported`, секреты `seed`, `private_key`, `uid`, `access_token`, `refresh_token`). По умолчанию `null`.
  - `config`: настройки модуля — `mode` (`"single"` по умолчанию или `"multi"`), `auto_rename` (`bool`, по умолчанию `true`), `awg` (`preset`, `domain`, `jc`, `jmin`, `jmax`, `s1`–`s4`, `h1`–`h4`, `i1`–`i5`, `c1`, `c2`, поля AWG 3.1), `filters` (`allowed_countries` `[]`, `excluded_colos` `["DME","LED"]`, `max_rtt_ms` `0`, `adaptive` с границами времени и попыток), `profiles` (`id`, `tunnel_id`, `provider`, `enabled`, `name`).
  - `owned`: список идентификаторов туннелей ядра, созданных модулем `freevpn`. По умолчанию `[]`.
  - `pending_ops` (`pendingOps`): необязательный список незавершённых/неподтверждённых операций создания или обновления туннелей без секретов (`kind`, `targetMode`, `targetId`, `profileId`, `oldEndpoint`, `targetEndpoint`, `targetPeerPublicKey`, `targetName`, `startedAtUnix`, `tunnelApplied`), пропускается при сериализации когда пуст. По умолчанию `[]`.
  - `history`: кольцевой буфер событий переключения (предел из Go `maxHistory = 100`, `internal/warpscout/store.go:40`). По умолчанию `[]`.
  - `stats`: сохраняемая статистика по профилям (счётчики переключений и простоя, пишется на диск только при смене сервера или сбросе). По умолчанию `{}`.
- **`owned`**:
  - Список идентификаторов туннелей, созданных модулем через `POST /tunnels` (`tunnels.write`). Модуль в основном объёме не создаёт собственных правил `iptables`, маршрутов, задач `cron` или системных интерфейсов NDMS напрямую.
- **Только в памяти (наблюдаемое)**:
  - Текущее состояние и прогресс сканера (`running`, `checked`, `total`, `hits`, `started_at`, `error`).
  - Текущее состояние, `run_id` и завершённые попытки `find-junk`.
  - Оперативные счётчики проверок, замеры задержек и `rtt_ms` серверов Proton после `proton/ping`.
  - Состояние подписок `PingCheck` и признак ожидания нового события после выполненной смены сервера.
  - Признак доступности внешнего бинаря `awgm-warpscout`.
- **Секреты**:
  - WARP: `token`, `private_key`, `license` (во всех слотах и `tunnel_accounts`).
  - Proton: `seed`, `private_key`, `uid`, `access_token`, `refresh_token`.
  - Временные параметры запросов: учётные данные в `proxy_url` (редактируются) и `relay_url` (скрывается в ошибке разбора).
  - В ответах списков, карточек (`GET /state`, `GET /targets`), событиях `resources`/`streams` и журналах секреты не передаются (**B66**).
  - Единственная ручка раскрытия секрета в основном объёме — явный запрос пользователя `POST /api/m/freevpn/export`, возвращающий `.conf` с `PrivateKey` (**B45**).

## API и события

В исходной ветке Go все 22 маршрута зарегистрированы точными путями без вложенных поддеревьев в `internal/server/server_routes.go:877-898` под префиксом `/api/warpscout/*`. В 3.0 они переносятся под `/api/m/freevpn/*` с прямым JSON-ответом (без Go-обёртки `{success, data}`) и ошибками `{"code":"freevpn.<snake_case>","message":"...","details":{...}}` (`MODULES.md` §2). Авторизацию выполняет ядро.

### Ручки `/api/m/freevpn/...` (основной объём)

| Go-путь (`server_routes.go`) | 3.0 метод и путь | Тело запроса | Успешный ответ | Доменные коды ошибок | Пункт |
|---|---|---|---|---|---|
| `/api/warpscout/state` (`:877`) | `GET /api/m/freevpn/state` | — | Снимок состояния без секретов (аккаунты, конфиг, сканер, `find-junk`, история, статистика, статус `awgm-warpscout`) | — | **B43**, **B66** |
| `/api/warpscout/targets` (`:878`) | `GET /api/m/freevpn/targets` | — | `{targets: [...], obfuscationSources: [...]}` | `freevpn.tunnels_unavailable` (502) | **B43**, **B44** |
| `/api/warpscout/account/register` (`:879`) | `POST /api/m/freevpn/account/register` | `{force?, slot?, relayUrl?, proxyUrl?, bypassDpi?, ifname?/interface?, dns?}` (`proxyUrl`/`bypassDpi` → `400`; `altHost` не принимается) | Публичная карточка аккаунта WARP (`tokenOrigin`) | `freevpn.invalid_input` (400), `freevpn.key_in_use` (409), `freevpn.upstream_error` (502), `freevpn.storage_error` (500) | **B1**–**B7**, **B18**, **B19** |
| `/api/warpscout/account/import` (`:880`) | `POST /api/m/freevpn/account/import` | `{raw, slot?, ifname?/interface?, dns?}` | Публичная карточка импортированного аккаунта | `freevpn.invalid_input` (400), `freevpn.key_in_use` (409), `freevpn.storage_error` (500) | **B8**–**B10**, **B18**, **B19** |
| `/api/warpscout/account/license` (`:881`) | `POST /api/m/freevpn/account/license` | `{license, ifname?/interface?, dns?}` (пустая — снятие) | Обновлённая карточка аккаунта | `freevpn.invalid_input` (400), `freevpn.token_required` (409), `freevpn.conflict` (409 при `tokenOrigin="unknown"`), `freevpn.invalid_license` (400), `freevpn.license_device_limit` (409), `freevpn.rate_limited` (429), `freevpn.upstream_error` (502), `freevpn.storage_error` (500) | **B10**–**B12** |
| `/api/warpscout/account/address` (`:882`) | `POST /api/m/freevpn/account/address` | `{address}` (IPv4/CIDR или `""`) | Обновлённая карточка аккаунта | `freevpn.invalid_input` (400), `freevpn.address_in_use` (409), `freevpn.storage_error` (500) | **B13**, **B14** |
| `/api/warpscout/account/delete` (`:883`) | `POST /api/m/freevpn/account/delete` | `{slot?, ifname?/interface?, dns?}` | `{deleted: true}` | `freevpn.key_in_use` (409), `freevpn.storage_error` (500) | **B15**, **B18**, **B19** |
| `/api/warpscout/scan/start` (`:884`) | `POST /api/m/freevpn/scan/start` | `{endpoints?, ports?, maxHits?, maxCandidates?, timeoutMs?, protocol?, interface?, viaTunnel?, overrideAwg?, adaptive?}` | `{started: true}` | `freevpn.invalid_input` (400), `freevpn.no_account` (409), `freevpn.key_in_use` (409), `freevpn.scanner_busy` (409), `freevpn.scanner_unavailable` (503) | **B20**–**B24**, **B28**–**B30** |
| `/api/warpscout/scan/stop` (`:885`) | `POST /api/m/freevpn/scan/stop` | — | `{stopped: true}` | — | **B25** |
| `/api/warpscout/find-junk/start` (`:886`) | `POST /api/m/freevpn/find-junk/start` | `{interface?, viaTunnel?, domains?, presets?, awgOverrides?, targetHits?}` | `{runId, started: true}` | `freevpn.invalid_input` (400), `freevpn.no_account` (409), `freevpn.key_in_use` (409), `freevpn.scanner_busy` (409), `freevpn.scanner_unavailable` (503) | **B31**–**B33** |
| `/api/warpscout/find-junk/stop` (`:887`) | `POST /api/m/freevpn/find-junk/stop` | — | `{stopped: true}` | — | **B34** |
| `/api/warpscout/find-junk/apply` (`:888`) | `POST /api/m/freevpn/find-junk/apply` | `{runId, attemptIndex?, awgOverrides?}` | Применённые `AwgParams` | `freevpn.invalid_input` (400), `freevpn.scanner_busy` (409), `freevpn.run_id_mismatch` (409), `freevpn.no_working_attempt` (409), `freevpn.storage_error` (500) | **B35**, **B36** |
| `/api/warpscout/apply` (`:889`) | `POST /api/m/freevpn/apply` | `{action: "create"\|"swap", provider?, mode?, targetId?, name?, endpoint, colo?, protocol?, awg?, addressV4?/customIpv4?, reuseAccount?, enableAutopilot?, filters?, ifname?/interface?, dns?}` | `{tunnelId, name, endpoint, profileId, accountReused, warnings?}` | `freevpn.invalid_input` (400), `freevpn.not_owned` (403), `freevpn.no_account` (409), `freevpn.key_in_use` (409), `freevpn.conflict` (409), `freevpn.incompatible_protocol` (400), `freevpn.tunnels_unavailable` (502) | **B16**, **B17**, **B39**–**B42**, **B60** |
| `/api/warpscout/export` (`:890`) | `POST /api/m/freevpn/export` | `{provider?, endpoint, colo?, protocol?, mtu?, awg?, targetId?, mode?}` | `{filename, content}` (содержит `PrivateKey` по явному запросу) | `freevpn.invalid_input` (400), `freevpn.not_owned` (403), `freevpn.no_account` (409) | **B45**, **B66** |
| `/api/warpscout/config` (`:891`) | `POST /api/m/freevpn/config` | Объект `FreeVpnConfig` | Нормализованный `FreeVpnConfig` | `freevpn.invalid_input` (400), `freevpn.storage_error` (500) | **B37**, **B38** |
| `/api/warpscout/stats/reset` (`:892`) | `POST /api/m/freevpn/stats/reset` | `{profileId?}` | `{reset: true}` | `freevpn.storage_error` (500) | **B47**, **B48** |
| `/api/warpscout/history/clear` (`:893`) | `POST /api/m/freevpn/history/clear` | — | `{cleared: true}` | `freevpn.storage_error` (500) | **B47**, **B48** |
| `/api/warpscout/proton/connect` (`:894`) | `POST /api/m/freevpn/proton/connect` | `{ifname?/interface?, dns?}` (тело необязательно; официальный `vpn-api.proton.me`, неизвестные поля отклоняются `400`) | Публичная карточка Proton и список серверов | `freevpn.invalid_input` (400), `freevpn.upstream_error` (502), `freevpn.storage_error` (500) | **B53**, **B54**, **Q7** |
| `/api/warpscout/proton/import` (`:895`) | `POST /api/m/freevpn/proton/import` | `{raw?, confs?}` | Публичная карточка Proton | `freevpn.invalid_input` (400), `freevpn.storage_error` (500) | **B55** |
| `/api/warpscout/proton/refresh` (`:896`) | `POST /api/m/freevpn/proton/refresh` | `{ifname?/interface?, dns?}` | Обновлённая карточка Proton и список серверов | `freevpn.invalid_input` (400), `freevpn.no_account` (409), `freevpn.proton_no_session` (409), `freevpn.upstream_error` (502), `freevpn.storage_error` (500) | **B56**, **B57** |
| `/api/warpscout/proton/ping` (`:897`) | *(отложено до **Q8**; маршрут не зарегистрирован)* | — | — | — | **B58**, **Q8** |
| `/api/warpscout/proton/delete` (`:898`) | `POST /api/m/freevpn/proton/delete` | — | `{deleted: true}` | `freevpn.key_in_use` (409), `freevpn.storage_error` (500) | **B59**, **B18**, **B19** |

*Проверка поддеревьев*: все 22 маршрута в `internal/server/server_routes.go:877-898` зарегистрированы без завершающего `/` и не имеют вложенных подмаршрутов.

### `resources` и `streams`

- **`resources`** (последний снимок состояния):
  - `freevpn.state` — публикуется на старте и после любого изменения аккаунтов WARP и Proton, конфигурации, списка серверов Proton, сброса статистики, очистки истории или завершения `apply` (без секретов).
  - `freevpn.watch` — публикуется при получении отказа или восстановления `PingCheck`, смене сервера или ошибке автопереключения.
- **`streams`** (поток событий без кэширования снимка):
  - `freevpn.scan` — публикуется при старте, каждом `progress` и `hit` от `awgm-warpscout`, остановке, ошибке или завершении сканирования.
  - `freevpn.find_junk` — публикуется при старте, каждой завершённой попытке, остановке и завершении `find-junk`.
  - `freevpn.swap` — публикуется при каждой ручной или автоматической смене эндпоинта и при отказе переключения.

### Пути `public`

нет (все ручки модуля требуют стандартной авторизации панели, выполняемой ядром).

## Что нужно от ядра

### Права (`capabilities`)

- `tunnels.read` — чтение списка туннелей, их открытых ключей (**B18**, **B19**), занятых адресов IPv4 (**B13**, **B14**), метаданных маскировки и `via` (**B43**) и состояния WAN перед переключением (**B51**).
- `tunnels.write` — создание туннелей (`POST /tunnels`) и обновление конфигов только созданных модулем `freevpn` туннелей (`PUT /tunnels/{id}` в форме панели) через `core.sock` (**B39**–**B42**, **B60**).
- Подписка на события `PingCheck` ядра (отказ и восстановление по `tunnel_id`) — выполнение ровно одной смены сервера на отказ без собственных таймеров (**B49**–**B52**).
- Запуск `awgm-fetch` — все исходящие HTTP/HTTPS-запросы через `stdin` JSON `{method, headers, body}` и `stdout` JSON `{status, headers, body}` без секретов в `argv` и без встроенного TLS в модуле (**Q3**).
- Разрешение запуска внешнего исполнителя `awgm-warpscout` для UDP-сканирования WARP (**B22**, **Q6**).
- *(Условно, по итогам **Q8**)* механизм измерения задержки серверов ProtonVPN без межмодульных вызовов.
- Прямые права `rci.write` модулю в основном объёме не требуются, поскольку все изменения туннелей проходят через `tunnels.write`.

### Формы RCI

В целевой архитектуре 3.0 модуль `freevpn` не отправляет команды RCI напрямую — ими оперирует ядро при обработке `POST /tunnels` и `PUT /tunnels/{id}`. Ниже приведена сводка форм RCI из Go-источника (`internal/ndms/command/wireguard.go`, `internal/api/warpscout.go:1207-1350`) для проверки покрытия на стороне ядра:

| Операция | Payload RCI | Терпимые отказы (`tolerate`) | Статус подтверждения |
|---|---|---|---|
| Импорт конфига WireGuard | `{"interface":{"wireguard":{"import":"<b64>","name":"","filename":"<name>.conf"}}}` | нет | Подтверждена (`rust/crates/awgm-core/src/ndms/forms.rs:17`, фикстура 5.01.A.x в `internal/ndms/command/wireguard.go:105`) |
| Описание интерфейса | `{"interface":{"<N>":{"description":"<name>"}}}` | нет | Подтверждена на 5.02.C.2 (`rust/crates/awgm-core/src/tunnel/own/forms.rs:42`) |
| Включение и выключение интерфейса | `{"interface":{"<N>":{"up":true\|false}}}` | нет | Подтверждена на 5.02.C.2 (`rust/crates/awgm-core/src/tunnel/own/forms.rs:47`) |
| Установка параметров ASC (AWG 1 и 2) | `{"interface":{"<N>":{"wireguard":{"asc":{...}}}}}` | нет | Подтверждена на 5.02.C.2 (`rust/crates/awgm-core/src/tunnel/own/forms.rs:73`) |
| Сброс параметров ASC | `{"parse":"interface <N> no wireguard asc"}` | нет | Подтверждена на 5.02.C.2 (`rust/crates/awgm-core/src/tunnel/own/forms.rs:77`) |
| Удаление интерфейса | `{"interface":{"<N>":{"no":true}}}` | `"unable to find interface"` | Подтверждена на 5.02.C.2 (`rust/crates/awgm-core/src/tunnel/own/forms.rs:59`) |
| Частичное обновление `endpoint` пира с сохранением `comment` | `{"interface":{"<N>":{"wireguard":{"peer":[{"key":"<pub>","endpoint":{"address":"<ip:port>"},"comment":"..."}]}}}}` | нет | **Не подтверждена на стенде 3.0** (только Go `internal/ndms/command/wireguard.go:339`) |
| Привязка `connect via` пира | `{"interface":{"<N>":{"wireguard":{"peer":[{"key":"<pub>","connect":{"via":"<iface>"}}]}}}}` | нет | **Не подтверждена на стенде 3.0** (только Go `internal/ndms/command/wireguard.go:370`) |
| Поля ASC AWG 3.0 и 3.1 (`content-padding-addition-start/end`, `rekey-after-time-start/end`, `random-trailers`, `disable-cookies`) | `{"interface":{"<N>":{"wireguard":{"asc":{...}}}}}` | нет | **Не подтверждена на стенде 3.0** (только Go `internal/api/warpscout.go:1005-1055,1259-1272`) |

### Что модуль пишет вне своих каталогов

нет (модуль пишет только в `AWGM_DATA_FILE` и `AWGM_RUN_DIR`; побочные файлы рядом с `AWGM_DATA_FILE` запрещены, `MODULES.md` §0, §5).

### Исполнители

1. **`awgm-warpscout`** (внешний сканер WARP): получает конфиг и `private_key` строго в `stdin` JSON, возвращает JSONL в `stdout` (до 1 MiB на строку) и диагностику в `stderr` (до 2 KiB), постоянных серверных портов не слушает. Встраивание в пакет и автозагрузка не предполагаются (**Q6**).
2. **`awgm-fetch`** (системный сетевой исполнитель ядра; `awgm-fetch request` в базе с PR #1483): получает одну строку JSON в `stdin` `{method,url,headers?,body?,max?,timeoutSec?,redirects?,interface?,dns?}` (секреты никогда не в `argv`), печатает первой строкой `stdout` `{"status":n,"headers":{...}}`, далее тело; коды выхода `2`/`10`/`14`, портов не слушает (**Q3**, `MODULES.md` §9).

## Отбрасывается (совместимость, legacy)

- **Старые пути `/api/warpscout/*` и Go-обёртка ответов `{success, data}` и `{error, code}`** — заменены на `/api/m/freevpn/*` с прямым JSON и доменными кодами `freevpn.*` (`internal/server/server_routes.go:877-898`, `internal/api/warpscout.go:1571-1604`).
- **Поле `Config.AutoRename *bool` с подстановкой `nil` в `true`** — в 3.0 используется обычный `bool` со значением по умолчанию `true` (`internal/warpscout/types.go:187,193-195`).
- **Обход старого состояния `account_type="free"` с непустым `License`** — в 3.0 бесплатная лицензия изначально не сохраняется (`internal/warpscout/service.go:869-871`).
- **Поддержка пустого тела запроса** в `POST /find-junk/apply` и `POST /account/register` — в 3.0 принимается явный JSON-объект (`internal/api/warpscout.go:1648,1856`).
- **Карантин повреждённых файлов `storage.QuarantineCorrupt`** для `warpscout.json` и `.warpscout-key` — в 3.0 повреждённый `AWGM_DATA_FILE` даёт выход `78` без модификации файла (`internal/warpscout/store.go:114`, `internal/warpscout/cipher.go:79`, см. **Q4**).
- **Заморозка хранилища `Store.Frozen` и маркер `backup.HasPostRestoreMarker`** — в 3.0 восстановление из резервной копии координируется ядром через остановку и запуск модуля (`internal/server/server_warpscout.go:62-66`, `internal/warpscout/store.go:78,178`).
- **Старый запасной режим общего ключа из единственного слота `Account` на несколько туннелей** — в 3.0 каждый созданный туннель получает свой аккаунт (**B16**), а `reuse_account` ограничен одним туннелем (**B17**) (`internal/warpscout/service.go:1662-1681`, `internal/warpscout/warpscout_test.go:3944`).
- **Прямое изменение системных туннелей `WireguardN` (`TargetSystem`), чужих туннелей и автозапуск при создании** — отброшено по принятому решению о `tunnels.write`, владении жизненным циклом ядром и запуске/удалении туннелей только пользователем (`internal/api/warpscout.go:36-60,635-714,889-1351`, `internal/warpscout/service.go:2108-2428`).
- **Таймерный цикл опроса Go-watchdog (`CheckIntervalSec`, `FailThreshold`, `CooldownSec`, `backoffSteps`, `verifyAfterSwap`)** — отброшено по принятому решению о событиях `PingCheck` ядра (`internal/warpscout/watchdog.go:17-31,122-136,301-418,644-686`).
- **Встроенный Go HTTP/TLS-клиент (`http.Transport`, `tls_split.go`) в самом модуле** — отброшено по принятому решению об `awgm-fetch` без встроенного TLS в модуле (`internal/warpscout/tls_split.go:1-119`, `internal/api/warpscout.go:1380-1446`).
- **Межмодульные вызовы `deviceproxy.Service` и `downloader.Service` (`WarpFallbackClients`) и подмешивание статуса `WarpAutopilotProvider` в ответы ядра `/api/tunnels` и `/api/system-tunnels`** — запрещены изоляцией модулей в 3.0 (`internal/api/warpscout.go:90-110,1448-1556`, `internal/server/server_warpscout.go:99-104`, `internal/api/snapshot_warp_test.go:56-160`, см. **Q9**).
- **Ограничение параметров AWG 3.0 и AWG 3.1 по строке версии прошивки KeeneticOS (`SupportsASC3`) и версии `kmod` (`SupportsKernelAWG31`)** — противоречит правилу не привязывать поведение к версии прошивки (`internal/server/server_warpscout.go:67-86`, `internal/server/server_warpscout_test.go:35-58`, см. **Q5**).

## Спорные места

### Основной объём `freevpn` (WARP и Proton)

- **Q1** — **Проверка площадки Anycast (`DME`/`LED`) и порога задержки `max_rtt_ms` через `/cdn-cgi/trace` при событийном автопереключении `PingCheck`**.
  Где: `internal/warpscout/trace.go:1-85`, `internal/warpscout/watchdog.go:262-355`.
  Чем грозит: событийная модель `PingCheck` ядра без таймеров уже принята и покрывает потерю связности, однако `PingCheck` не видит тихого переключения Anycast-площадки WARP на `DME` или `LED` и не проверяет `max_rtt_ms` по `/cdn-cgi/trace`.
  Варианты:
  - (а) Опираться только на события отказа и восстановления `PingCheck`, а разовый запрос `/cdn-cgi/trace` выполнять по кнопке пользователя и один раз при получении события восстановления `PingCheck` (без таймеров). Цена: смена площадки без обрыва связности не обнаруживается автоматически, зато сохраняется простая событийная модель без доработок ядра.
  - (б) Расширить `PingCheck` в ядре поддержкой HTTP-пробы `/cdn-cgi/trace` с передачей площадки и задержки в событии. Цена: усложнение подсистемы `PingCheck` в ядре ради особенностей одного провайдера.
  Рекомендация: вариант (а).
  Решение: (а) — поведение строится на событиях `PingCheck` без таймеров; разовый разбор/оценка `/cdn-cgi/trace` не запускает фоновых опросов, а автоматическое отслеживание площадки `DME`/`LED` и `max_rtt_ms` в первом PR не выполняется.

- **Q2** — **Сброс локального порта и мягкий перезапуск в ядре при `PUT /tunnels/{id}`, а также привязка существующего туннеля пользователя**.
  Где: `internal/api/warpscout.go:1058-1145,1353-1379`, `internal/warpscout/service.go:2312-2428`.
  Чем грозит: граница `tunnels.write` (только созданные модулем туннели, управление жизненным циклом и перезапуском в ядре, включение и удаление только пользователем) уже принята, но остаются два открытых вопроса: выполняет ли ядро само сброс локального порта (`listen-port 0`) и мягкий перезапуск активного туннеля при `PUT /tunnels/{id}`, и нужен ли в будущем отдельный явный жест пользователя для передачи ранее созданного туннеля под управление модуля.
  Варианты:
  - (а) Зафиксировать мягкий перезапуск и ротацию локального порта при смене эндпоинта или AWG как штатное поведение ядра при обработке `PUT /tunnels/{id}`, а привязку существующих туннелей не вводить (пользователь создаёт туннель через `freevpn`). Цена: минимальный контракт ядра, существующие туннели не переводятся под автопилот без пересоздания.
  - (б) Добавить в ядро отдельный явный пользовательский механизм передачи существующего туннеля модулю. Цена: усложнение модели владения туннелями в ядре.
  Рекомендация: вариант (а).
  Решение: (а) — мягкий перезапуск и ротация локального порта при `PUT /tunnels/{id}` выполняются ядром; отдельный механизм привязки существующих туннелей пользователя в первом PR не вводится.

- **Q3** — **Состав дополнительных транспортных опций `awgm-fetch request` (`MODULES.md §9`, #1477, PR #1483 смержен в `32afc762`)**.
  Где: `internal/warpscout/account.go:45-195,385-445`, `internal/warpscout/dial_guard.go:19-211`, `internal/warpscout/tls_split.go:1-119`, `internal/warpscout/proton.go:170-250`, `rust/crates/awgm-mod-freevpn/src/transport.rs`.
  Чем грозит: в ответе #1477 и `MODULES.md §9` закреплена подкоманда `awgm-fetch request` (одна строка JSON в stdin, первой строкой stdout `{"status","headers"}` + тело, лимит ответа до 16 МиБ, `timeoutSec` до 300 с, обязательная пара `interface` + `dns` без прямого отката, коды 2/10/14, без `rejectPrivateIps`); `bypassDpi` и `proxyUrl` в контракт не входят и отклоняются с `400`.
  Решение: **решено в #1477 / `MODULES.md §9`; `awgm-fetch request` смержен в `32afc762` (PR #1483)** — используется `awgm-fetch request` с парой `(interface, dns)` без `rejectPrivateIps`, `bypassDpi` и `proxyUrl`.

- **Q4** — **Хранение секретов в едином файле `AWGM_DATA_FILE` (`0600`) против отдельного файла ключа `.warpscout-key`**.
  Где: `internal/warpscout/cipher.go:19-120`, `internal/warpscout/store.go:113-116,177-191`.
  Чем грозит: Go-реализация создаёт второй файл `.warpscout-key` для локального шифрования секретов и переносит повреждённые файлы в карантин (`QuarantineCorrupt`). В `MODULES.md` §0 и §5 предусмотрен единый файл `AWGM_DATA_FILE` с правами `0600` (отдельного `AWGM_DATA_DIR` нет) и выход с кодом `78` без модификации файла при повреждении.
  Варианты:
  - (а) Хранить все данные и секреты в одном файле `AWGM_DATA_FILE` (`0600`) без `.warpscout-key` и без карантина, завершаясь с кодом `78` при повреждённом файле. Цена: прямое соответствие `MODULES.md` и простое резервное копирование.
  - (б) Ввести второй файл ключа, но убрать карантин. Цена: противоречит `MODULES.md §5`.
  Рекомендация: вариант (а).
  Решение: (а) — зафиксировано контрактом `MODULES.md §0, §5` (единый `AWGM_DATA_FILE`, `schema: 1`, права `0600`, код `78` без карантина).

- **Q5** — **Определение поддерживаемых полей AWG 3.0 и AWG 3.1 без привязки к версии прошивки и модуля ядра**.
  Где: `internal/server/server_warpscout.go:67-76,85-86`, `internal/api/warpscout.go:1084-1086,1245`, `internal/warpscout/service.go:2230-2231`.
  Чем грозит: Go-код включает поля AWG 3.0 по строке версии прошивки KeeneticOS и поля AWG 3.1 по версии `kmod`, что прямо запрещено `AGENTS.md:124`.
  Варианты:
  - (а) Передавать запрошенные пользователем поля AWG в ядро через `POST`/`PUT /tunnels` без проверок версий в `freevpn`, а неподдерживаемые поля диагностировать по фактическому ответу ядра. Цена: отсутствие хрупких сравнений версий, потребуется понятная диагностика отказа в ядре.
  - (б) Получать от ядра перечень поддерживаемых полей туннеля в метаданных API (без строк версий прошивок), чтобы интерфейс панели заранее показывал доступные настройки. Цена: небольшое расширение схемы ответа API туннелей ядра.
  Рекомендация: вариант (а) на этапе переноса, с возможностью добавить метаданные по варианту (б).
  Решение: (а) — проверки версий в модуле запрещены; возможные метаданные ядра (б) в первом PR не требуются.

- **Q6** — **Поведение модуля при отсутствии внешнего исполнителя `awgm-warpscout`**.
  Где: `internal/warpscout/engine.go:18-106`, `MODULES.md` §6.
  Чем грозит: бинарь `awgm-warpscout` не встраивается в пакет модуля и не загружается автоматически. Нужно выбрать реакцию на его отсутствие при старте.
  Варианты:
  - (а) Запускаться в ограниченном режиме: сообщать `scannerAvailable: false` в `GET /state`, возвращать `503` (`freevpn.scanner_unavailable`) на `/scan/start`, `/find-junk/start` и автопереключение WARP, сохраняя работу ProtonVPN, импорта и экспорта WARP и ручного создания туннеля по известному адресу. Цена: код `69` не используется для `awgm-warpscout`, зато ProtonVPN работает независимо от сканера WARP.
  - (б) Завершаться при старте с кодом `69` и `dep="awgm-warpscout"`. Цена: модуль целиком недоступен без бинаря сканера, включая ProtonVPN.
  Рекомендация: вариант (а) (код `69` оставить для `dep="awgm-fetch"`).
  Решение: (а) — при отсутствии `awgm-warpscout` модуль стартует в ограниченном режиме: `scannerAvailable: false` в `GET /state`, `503 freevpn.scanner_unavailable` на `/scan/start` и `/find-junk/start`, без кода `69`; ProtonVPN и остальной WARP-функционал продолжают работать.

- **Q7** — **Официальный гостевой поток ProtonVPN (`vpn-api.proton.me`) без стороннего `warp-api.cfd` и отказ от суточного таймера обновления серверов**.
  Где: `internal/warpscout/proton.go:41-56,274-384`, `internal/warpscout/proton_ops.go:155-201`, `rust/crates/awgm-mod-freevpn/src/proton_http.rs`.
  Чем грозит: в Go подключение в один клик обращалось к стороннему сервису `https://warp-api.cfd/api/proton/session` (с обязательным `accept_third_party=true`) и обновляло серверы по суточному таймеру. В 3.0 реализован официальный гостевой поток `https://vpn-api.proton.me` (`/auth/v4/sessions` + `/auth/v4/credentialless` + `/vpn/v1/certificate` + `/vpn/v2/logicals`), сторонний сервис не используется, а обновление серверов/сертификата выполняется только по явному `POST /proton/refresh` или событию отказа `PingCheck` без таймеров.
  Варианты:
  - (а) Сохранить официальный гостевой поток `https://vpn-api.proton.me` без стороннего сервиса и без согласия третьей стороны, без суточного таймера и TTL-кэша.
  - (б) Оставить только импорт `.conf` (`POST /proton/import`).
  Рекомендация: вариант (а).
  Решение: (а) — официальный гостевой поток `vpn-api.proton.me` без стороннего сервиса и без таймеров.

- **Q8** — **Способ измерения задержки серверов ProtonVPN (`POST /api/m/freevpn/proton/ping`) без межмодульного вызова `icmpprobe`**.
  Где: `internal/server/server_warpscout.go:105-107`, `internal/warpscout/proton_ops.go:242-269`.
  Чем грозит: в Go модуль вызывал `icmpprobe.BatchByInterface` напрямую, что запрещено в 3.0.
  Варианты:
  - (а) Измерять задержку через штатную системную утилиту `ping` (без `CAP_NET_RAW` в самом модуле) либо через предоставляемую ядром службу проверки, если она появится в `core.sock`. Цена: зависимость от системной утилиты или контракта ядра.
  - (б) Исключить `proton/ping` до появления общего механизма проверки задержки в ядре. Цена: в списке серверов ProtonVPN временно отсутствует столбец RTT.
  Рекомендация: вариант (а) через системную утилиту `ping` либо вариант (б), если ядро планирует общий сервис замеров.
  Решение: (б) — `POST /api/m/freevpn/proton/ping` в первом PR не регистрируется (без фейкового `503`), замер задержек серверов Proton остаётся на будущее после появления механизма в ядре.

- **Q9** — **Отображение статуса автопилота в списке туннелей панели без вмешательства в ответы ядра `/api/tunnels`**.
  Где: `internal/api/warpscout.go:90-110`, `internal/api/snapshot_warp_test.go:56-160`.
  Чем грозит: в Go обработчик `warpscout` подмешивал метки автопилота в ответы `/api/tunnels` и `/api/system-tunnels`, что нарушает изоляцию модулей.
  Варианты:
  - (а) Получать статус автопилота на стороне интерфейса панели из `freevpn.watch` и `GET /api/m/freevpn/state`, сопоставляя записи по `tunnel_id`. Цена: небольшая доработка интерфейса панели, зато полная независимость ядра от модулей.
  - (б) Добавить в API ядра механизм чтения сторонних меток модулей в карточке туннеля. Цена: усложнение контракта ядра.
  Рекомендация: вариант (а).
  Решение: (а) — зафиксировано контрактом изоляции `MODULES.md §0, §2` (`freevpn.state` и `freevpn.watch`, без вмешательства в `/api/tunnels`).

- **Q10** — **Неподтверждённые на стенде 3.0 формы RCI для `awgm-core`**.
  Где: `internal/ndms/command/wireguard.go:325-390`, `internal/api/warpscout.go:1005-1055,1259-1272`, `rust/crates/awgm-core/src/tunnel/own/forms.rs:1-91`.
  Чем грозит: в `awgm-core` подтверждены на 5.02.C.2 базовые формы WireGuard и ASC 1–2, но не подтверждены частичное обновление `peer`, `connect.via` и поля ASC 3.0/3.1. Без проверки на живом роутере ядро может некорректно применить `PUT /tunnels/{id}`.
  Варианты:
  - (а) Снять дампы RCI на стенде Keenetic и закрепить их фикстурами в `awgm-core` до реализации `PUT /tunnels/{id}` с AWG 3.0/3.1 и `via`. Цена: требует проверки на роутере до написания кода, зато исключает несовместимость форм.
  - (б) В первой версии 3.0 поддерживать в `PUT /tunnels/{id}` только уже подтверждённые на 5.02.C.2 поля (полный `peer` и ASC 1–2), отложив AWG 3.0/3.1 и `via`. Цена: временное сокращение поддерживаемых полей.
  Рекомендация: вариант (а).
  Решение: (а) — модуль не отправляет RCI-команды и работает только через контракт `POST`/`PUT /tunnels` ядра; подтверждение форм RCI (частичный `peer`, `connect.via`, поля ASC AWG 3.0/3.1) выполняется в `awgm-core` и на живом стенде отдельно, в первом PR эти формы не заявляются проверенными.

- **Q11** — **Включение вложенного WARP (WARP-in-WARP, B61) в объём `freevpn` 3.0**.
  Где: `internal/warpscout/conf.go:130-160,366-381`, `internal/warpscout/service.go:1470-1565,2130-2285`, `internal/warpscout/watchdog.go:310-370`, `internal/api/warpscout.go:549-634`.
  Чем грозит: вложенный WARP требует отдельного слота `inner_account`, `MTU=1220`, ограничения длины сигнатуры `1200` байт, `concurrency=1`, поля `via` в контракте `tunnels.write` ядра и координации автопереключения внутреннего туннеля с внешним. По условиям переноса вложенный WARP требует явного утверждения сопровождающего.
  Варианты:
  - (а) Включить **B61** в `freevpn` 3.0 при условии поддержки поля `via` в `POST`/`PUT /tunnels` ядра и подтверждения формы `connect.via` (**Q10**). Цена: дополнительная сложность в модуле и ядре, зато сохраняется сценарий двойного WARP.
  - (б) Исключить вложенный WARP из первой версии 3.0 (убрать `inner_account`, `via_tunnel`, `nestedSignatureMax`). Цена: проще модуль и ядро, но сценарий WARP-in-WARP отсутствует.
  Рекомендация: вариант (б) для первой итерации 3.0 с возвратом **B61** после подтверждения `via` в ядре (**Q10**).
  Решение: (б) — вложенный WARP (`inner_account`, `via_tunnel`, `nestedSignatureMax`) исключён из первого PR; код и поля данных отсутствуют, B61 не заявляется.

- **Q12** — **Статус протокола MASQUE в рамках WARP**.
  Где: в Go-ветке `internal/warpscout/*` реализация MASQUE отсутствует.
  Чем грозит: MASQUE требует внешнего клиента (HTTP/3 и CONNECT-UDP поверх QUIC), которого нет в исходной ветке. Модуль не предполагает встраивания, распространения или автозагрузки внешних исполнителей и не встраивает собственный TLS/QUIC.
  Варианты:
  - (а) Оставить MASQUE вне текущего объёма `freevpn` 3.0 до отдельного выбора внешнего исполнителя и его контракта. Цена: нет MASQUE в первом релизе, зато нет неспецифицированных допущений.
  - (б) Подготовить отдельное описание поведения для MASQUE после утверждения внешнего исполнителя. Цена: дополнительный этап проектирования.
  Рекомендация: вариант (а).
  Решение: (а) — MASQUE остаётся вне объёма первого PR; в исходной ветке и в коде реализации нет.

## Учёт Go-тестов

| Go-тест | Итог |
|---|---|
| `internal/api/warpscout_proton_test.go:TestWarpOps_ProtonSwapChangesPeerKey` | перенесён: B60 (Rust: `proton_lifecycle.rs`, `pingcheck_orchestration.rs`) |
| `internal/api/warpscout_test.go:TestWarpOps_ManagedProtection` | перенесён: B41 (Rust: `warp_and_store.rs`, `pingcheck_orchestration.rs`) |
| `internal/api/warpscout_test.go:TestWarpOps_SystemProtection` | не нужен: системные `WireguardN` (`TargetSystem`) не изменяются модулем по принятому решению о `tunnels.write` |
| `internal/api/warpscout_test.go:TestSanitizeConfName` | перенесён: B39 |
| `internal/api/warpscout_test.go:TestWarpFallbackClients_DeviceProxy` | не нужен: межмодульный вызов `deviceproxy.Service` запрещён в 3.0 (см. Отбрасывается) |
| `internal/api/warpscout_test.go:TestWarpOps_SwapManagedRestartsOnlyStalledKernel` | не нужен: перезапуск туннелей и сброс локального порта принадлежат ядру, а не модулю (см. Q2) |
| `internal/api/warpscout_test.go:TestWarpOps_SwapManagedSkipsRestartOfDisabledTunnel` | не нужен: управление запуском и перезапуском туннелей принадлежит ядру по принятому решению |
| `internal/api/warpscout_test.go:TestWarpOps_SwapManagedKeepsForeignFields` | перенесён: B41 |
| `internal/api/warpscout_test.go:TestWarpOps_SwapManagedRefusals` | перенесён: B42 (Rust: `warp_and_store.rs`, `pingcheck_orchestration.rs`) |
| `internal/api/warpscout_test.go:TestWarpOps_AddressAndUsedIPv4` | перенесён: B13, B14 |
| `internal/api/warpscout_test.go:TestWarpOps_Rename` | перенесён: B41 |
| `internal/api/warpscout_test.go:TestWarpTunnelOps_ViaMetadataAndObfuscationSources` | перенесён: B43 |
| `internal/api/warpscout_test.go:TestWarpOps_CreateCascadeRollsBackWhenViaFails` | не нужен: вложенный WARP исключён из первого PR (Q11, вариант (б)); откат регистрации при сбое `POST /tunnels` покрыт **B16** |
| `internal/api/warpscout_test.go:TestWarpOps_GetWithoutViaQueriesOnlyItself` | перенесён: B43 |
| `internal/api/warpscout_test.go:TestWarpOps_ListQueriesEachTunnelOnce` | перенесён: B43 |
| `internal/api/warpscout_test.go:TestWarpScoutHandler_FindJunkEndpoints` | перенесён: B31 |
| `internal/api/warpscout_test.go:TestWarpScoutHandler_ClearHistory` | перенесён: B47 |
| `internal/api/warpscout_test.go:TestWarpOps_SwapManaged_UpdatesObfuscationAndRestartsActiveTunnel` | перенесён: B41 (перезапуск выполняется ядром, см. Q2) |
| `internal/api/warpscout_test.go:TestWarpOps_SwapManaged_ProtocolWGClearsKernelAndRejectsNative` | перенесён: B41, B42 |
| `internal/api/warpscout_test.go:TestWarpOps_SwapSystem_RecoversInterfaceUpWhenRequestCanceled` | не нужен: прямое изменение системных `WireguardN` и `InterfaceDown`/`Up` отброшены по принятому решению о `tunnels.write` |
| `internal/api/warpscout_test.go:TestWarpOps_SwapManaged_AWG3FirmwareGating` | не нужен: ограничение поведения по версии прошивки запрещено в 3.0 (см. Отбрасывается, Q5) |
| `internal/api/warpscout_test.go:TestWarpOps_SwapSystem_AWG3Gating` | не нужен: системные `WireguardN` и ограничение по версии прошивки отброшены (см. Отбрасывается, Q5) |
| `internal/api/warpscout_test.go:TestWarpTunnelOps_ObfuscationSources_AWG3AndExportHandler` | перенесён: B43, B45 |
| `internal/api/warpscout_test.go:TestWarpScoutHandler_FindJunkApply_BodyAndBackcompat` | перенесён: B35 (обратная совместимость с пустым телом отброшена) |
| `internal/api/warpscout_test.go:TestWarpProxyHTTPClient` | не нужен: встроенный Go HTTP/TLS прокси-клиент заменяется на `awgm-fetch` по принятому решению (см. Q3) |
| `internal/api/warpscout_test.go:TestWarpFallbackClients_DownloaderLeasesAndCancel` | не нужен: межмодульный вызов `downloader.Service` запрещён в 3.0 (см. Отбрасывается) |
| `internal/api/warpscout_test.go:TestWarpClientFactories_PostDialProdBranch` | не нужен: встроенный Go `http.Transport` заменяется на `awgm-fetch` по принятому решению (см. Q3) |
| `internal/api/warpscout_test.go:TestWarpScoutHandler_RegisterAndImport` | перенесён: B1, B9 |
| `internal/api/warpscout_test.go:TestWarpClients_DialGuardBlocksResolvedDisallowedIPs` | перенесён: B7 (опция фильтра адресов в `awgm-fetch`, см. Q3) |
| `internal/api/warpscout_test.go:TestWarpTunnelOps_ListReturnsErrorOnSystemListFailure` | перенесён: B19, B44 |
| `internal/api/warpscout_test.go:TestWarpTunnelOps_ProtectedExternalTunnelBlocksScanAndReissue` | перенесён: B18 |
| `internal/api/snapshot_warp_test.go:TestTunnelsAndSnapshot_WarpAutopilotOverlay` | не нужен: подмешивание статуса `WarpAutopilotProvider` в ответы ядра `/api/tunnels` и `/api/system-tunnels` запрещено изоляцией модулей (см. Q9) |
| `internal/server/server_warpscout_test.go:TestWarpScout_NoWritesAfterRestore` | не нужен: старая заморозка `Store.Frozen` и маркер `backup.HasPostRestoreMarker` отброшены в 3.0 |
| `internal/server/server_warpscout_test.go:TestKmodVersionAtLeast` | не нужен: ограничение поведения по версии модуля ядра `kmod` отброшено (см. Отбрасывается, Q5) |
| `internal/warpscout/adaptive_test.go:TestAdaptive_OffWGOrNested_SingleRunWithCurrentMask` | перенесён: B28 |
| `internal/warpscout/adaptive_test.go:TestAdaptive_CurrentMaskWorks_NoAlternatives` | перенесён: B29 |
| `internal/warpscout/adaptive_test.go:TestAdaptive_CurrentMaskBlocked_FirstWorkingAlternativeWins` | перенесён: B29 |
| `internal/warpscout/adaptive_test.go:TestAdaptive_AllBlocked_TriesEveryProfileWithinBudget` | перенесён: B29 |
| `internal/warpscout/adaptive_test.go:TestAdaptive_BudgetExpiry_StopsWithoutError` | перенесён: B30 |
| `internal/warpscout/adaptive_test.go:TestAdaptive_EngineErrorOnCurrentMask_NoAlternatives` | перенесён: B30 |
| `internal/warpscout/adaptive_test.go:TestAdaptive_ParentCancel_StopsSearch` | перенесён: B30 |
| `internal/warpscout/adaptive_test.go:TestNormalizeFiltersAdaptiveBounds` | перенесён: B28 |
| `internal/warpscout/adaptive_test.go:TestSwap_Adaptive_AppliesWinningMask` | перенесён: B29 |
| `internal/warpscout/adaptive_test.go:TestStartScan_Adaptive_HitCarriesMask` | перенесён: B29 |
| `internal/warpscout/dial_guard_test.go:TestGuardedDialContext_BlocksLiteralAndResolvedDisallowedIPs` | перенесён: B7 (транспорт `awgm-fetch`, см. Q3) |
| `internal/warpscout/dial_guard_test.go:TestGuardedDialContext_PinsResolvedIPv4FirstAndVerifiesRemoteAddr` | перенесён: B7 (транспорт `awgm-fetch`, см. Q3) |
| `internal/warpscout/dial_guard_test.go:TestRegisterWithOptions_DisallowedResolvedRelaySkipsFallbacksAndDefaultSinkholeFallsBack` | перенесён: B7 |
| `internal/warpscout/dial_guard_test.go:TestIsDisallowedRelayIP_AndPostDialGuard` | перенесён: B7 |
| `internal/warpscout/findjunk_test.go:TestFindJunk_ReachesThresholdAndApplies` | перенесён: B31, B33 |
| `internal/warpscout/findjunk_test.go:TestFindJunk_StopKeepsBestAndApplyWorks` | перенесён: B34 |
| `internal/warpscout/findjunk_test.go:TestFindJunk_ZeroWorking_RejectsAutoAndManualApply` | перенесён: B36 |
| `internal/warpscout/findjunk_test.go:TestFindJunk_IncompleteAttempts_NotRankedOrApplied` | перенесён: B33 |
| `internal/warpscout/findjunk_test.go:TestFindJunk_OuterWarp_SamplesOnePerAllSubnetsAndExpandsDeadline` | перенесён: B31 |
| `internal/warpscout/findjunk_test.go:TestFindJunk_StoreTransactionalAndNarrowSetAWG` | перенесён: B35, B36 |
| `internal/warpscout/findjunk_test.go:TestFindJunk_ApplyRejectsWhileRunningAndBindsToRunID` | перенесён: B36 |
| `internal/warpscout/findjunk_test.go:TestClearHistory_ClearsAndRollsBackOnSaveError` | перенесён: B48 |
| `internal/warpscout/findjunk_test.go:TestFindJunk_PinsScanInterfaceAcrossAllAttempts` | перенесён: B31 |
| `internal/warpscout/findjunk_test.go:TestApplyFindJunkRequest_SelectsAttemptAndOverridesAWG3` | перенесён: B35 |
| `internal/warpscout/findjunk_test.go:TestStartFindJunk_DomainRotationAndAWG31Overrides` | перенесён: B31 |
| `internal/warpscout/import_test.go:TestParseAccountImport_Formats` | перенесён: B8 (Rust: `warp_and_store.rs`, `go_parity.rs`) |
| `internal/warpscout/import_test.go:TestParseAccountImport_RejectsInvalidInputs` | перенесён: B9 (Rust: `warp_and_store.rs`, `go_parity.rs`) |
| `internal/warpscout/import_test.go:TestParseAccountImport_CanonicalizesKeys` | перенесён: B8 (Rust: `warp_and_store.rs`, `go_parity.rs`) |
| `internal/warpscout/import_test.go:TestParseAccountImport_RejectsHostileFields` | перенесён: B9 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/import_test.go:TestRegisterAccount_RejectsMalformedResponse` | перенесён: B2 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/leak_test.go:TestMain` | не нужен: Go-обвязка `goleak.VerifyTestMain` для контроля горутин в тестах Go |
| `internal/warpscout/live_test.go:TestLive_RegisterAndScan` | не нужен: ручной живой сетевой тест с выходом в интернет и внешним бинарём |
| `internal/warpscout/proton_test.go:TestProtonKeys_WGKeyAndCertKeyFromOneSeed` | перенесён: B53 |
| `internal/warpscout/proton_test.go:TestParseProtonConf` | перенесён: B55 |
| `internal/warpscout/proton_test.go:TestProtonConnect_SessionFromServiceRestFromProton` | перенесён: B53 |
| `internal/warpscout/proton_test.go:TestProtonRefresh_ExpiredTokenRefreshedAtProton` | перенесён: B56 |
| `internal/warpscout/proton_test.go:TestApply_ProtonCreateAndSwap` | перенесён: B60 (Rust: `proton_lifecycle.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/proton_test.go:TestWatchdog_ProtonSwapsToNextServer` | перенесён: B49 (Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/proton_test.go:TestProtonDo_TriesNextAddress` | перенесён: B53 (перебор IPv4 в `awgm-fetch`, см. Q3) |
| `internal/warpscout/tls_split_test.go:TestSplitHelloConn_SplitsSNIAcrossTwoTLSRecords` | не нужен: встроенный TLS в модуле отброшен по принятому решению (опция разбиения в `awgm-fetch` вынесена в Q3) |
| `internal/warpscout/tls_split_test.go:TestSplitTLSDialer_MixedCaseHostSplitsSNI` | не нужен: встроенный TLS в модуле отброшен по принятому решению (см. Q3) |
| `internal/warpscout/tls_split_test.go:TestNewSplitTLSDialer_CompletesRealTLSHandshake` | не нужен: встроенный TLS в модуле отброшен по принятому решению (см. Q3) |
| `internal/warpscout/warpscout_test.go:TestStore_AccountEncryptedRoundTrip` | перенесён: B62, B66 (единый `AWGM_DATA_FILE` без `.warpscout-key` — см. Q4) |
| `internal/warpscout/warpscout_test.go:TestNormalizeConfig_SingleModeKeepsOnlyActive` | перенесён: B37 |
| `internal/warpscout/warpscout_test.go:TestCPSToRaw` | перенесён: B26 |
| `internal/warpscout/warpscout_test.go:TestBuildConf_WarpSafeAWG` | перенесён: B27 |
| `internal/warpscout/warpscout_test.go:TestParseTrace` | перенесён: B49 (разбор `/cdn-cgi/trace`, см. Q1) |
| `internal/warpscout/warpscout_test.go:TestWatchdog_DMEPolymorphTriggersSwap` | перенесён: B49 (условие вызова проверки площадки вынесено в Q1) |
| `internal/warpscout/warpscout_test.go:TestWatchdog_SingleFlapIsNotSwapped` | не нужен: счётчик последовательных тиков `FailThreshold` и таймерный опрос заменены событиями `PingCheck` ядра |
| `internal/warpscout/warpscout_test.go:TestWatchdog_TimeoutNeedsThreshold` | не нужен: таймерный порог отказов `FailThreshold` относится к `PingCheck` ядра, а не к модулю |
| `internal/warpscout/warpscout_test.go:TestWatchdog_WANDownNoAction` | перенесён: B51 (Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestWatchdog_NoHitsBackoff` | перенесён: B52 (таймерная пауза удалена по принятому решению, сохраняется отказ без изменения туннеля; Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestWatchdog_RefusesProtectedAndForeign` | перенесён: B51 (Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestSaveConfig_Validation` | перенесён: B37, B38 (Rust: `warp_and_store.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestApply_CreateWithAutopilotSingleMode` | перенесён: B39 |
| `internal/warpscout/warpscout_test.go:TestManualScan_CollectsSortedHits` | перенесён: B24 |
| `internal/warpscout/warpscout_test.go:TestManualScan_TrimsHitsToMaxHits` | перенесён: B24 |
| `internal/warpscout/warpscout_test.go:TestWatchdog_PostSwapTunnelStoppedOrGetError` | перенесён: B52 (Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestWatchdog_MaxRTTEnforced` | перенесён: B49 (проверка `max_rtt_ms` через trace вынесена в Q1) |
| `internal/warpscout/warpscout_test.go:TestWatchdog_PostSwapVerifyFailsBacksOff` | не нужен: таймерная проверка после смены `verifyAfterSwap` и паузы повтора отброшены по принятому решению о `PingCheck` |
| `internal/warpscout/warpscout_test.go:TestWatchdog_SwapErrorBacksOff` | перенесён: B52 (обработка ошибки смены без таймерной паузы повтора; Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestStats_ChecksDoNotWriteFile` | перенесён: B46 (Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestStore_FrozenRefusesWrites` | не нужен: устаревший флаг `Store.Frozen` отброшен в 3.0 |
| `internal/warpscout/warpscout_test.go:TestAccountOps_Serialized` | перенесён: B17 |
| `internal/warpscout/warpscout_test.go:TestValidEndpoint` | перенесён: B20 |
| `internal/warpscout/warpscout_test.go:TestInputValidation` | перенесён: B20, B21 |
| `internal/warpscout/warpscout_test.go:TestManualScan_DeadlineFreesEngine` | перенесён: B23 |
| `internal/warpscout/warpscout_test.go:TestBinaryRunner_LongLines` | перенесён: B22 |
| `internal/warpscout/warpscout_test.go:TestBinaryRunner_IgnoresEnv` | перенесён: B22 |
| `internal/warpscout/warpscout_test.go:TestReconcileWatchers` | перенесён: B49 (Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestApply_AutopilotFailureIsNotAnError` | перенесён: B40 |
| `internal/warpscout/warpscout_test.go:TestHTTPTraceProber_LatencyMetrics` | перенесён: B49 (проверка через `awgm-fetch` и trace вынесена в Q1 и Q3) |
| `internal/warpscout/warpscout_test.go:TestRegisterAccount_V0a4005FlowAndWarpPlusSemantics` | перенесён: B1 (Rust: `warp_and_store.rs`, `go_parity.rs`) |
| `internal/warpscout/warpscout_test.go:TestService_RegisterFallbackAndKeyRotation` | перенесён: B3 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestScanInterfaceRouteSelection` | перенесён: B20 |
| `internal/warpscout/warpscout_test.go:TestAutopilotStats_CollectionPersistenceAndReset` | перенесён: B46, B47 |
| `internal/warpscout/warpscout_test.go:TestLocalCipher_RoundTripAndWrongKey` | не нужен: локальное шифрование отдельным файлом `.warpscout-key` и карантин не переносятся без решения по Q4 |
| `internal/warpscout/warpscout_test.go:TestSortHits_UnmeasuredPingLast` | перенесён: B24 |
| `internal/warpscout/warpscout_test.go:TestNormalizeTunnelIPv4` | перенесён: B13 |
| `internal/warpscout/warpscout_test.go:TestSetAccountAddress_PreservedAcrossRotationAndCreateOverride` | перенесён: B3, B13 |
| `internal/warpscout/warpscout_test.go:TestDeriveWarpTunnelName` | перенесён: B39 |
| `internal/warpscout/warpscout_test.go:TestApply_SwapUpdatesTunnelCardName` | перенесён: B41 (Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestStore_InnerAccountRoundTrip` | не нужен: вложенный WARP исключён из первого PR (Q11, вариант (б)) |
| `internal/warpscout/warpscout_test.go:TestDeriveWarpTunnelName_WarpInWarp` | не нужен: вложенный WARP исключён из первого PR (Q11, вариант (б)) |
| `internal/warpscout/warpscout_test.go:TestSaveConfig_PreservesCustomSignature` | перенесён: B26 |
| `internal/warpscout/warpscout_test.go:TestStartScan_ViaWarpTunnel_UsesInnerAccountAndConcurrency1` | не нужен: вложенный WARP исключён из первого PR (Q11, вариант (б)) |
| `internal/warpscout/warpscout_test.go:TestApplyCreate_WarpInWarp_MTU1220AndMultiAutopilot` | не нужен: вложенный WARP исключён из первого PR (Q11, вариант (б)) |
| `internal/warpscout/warpscout_test.go:TestWatchdog_WarpInWarp_WaitsForOuterAndScansViaOuter` | не нужен: вложенный WARP исключён из первого PR (Q11, вариант (б)) |
| `internal/warpscout/warpscout_test.go:TestEndpointIPv4` | перенесён: B20 |
| `internal/warpscout/warpscout_test.go:TestCPSToRaw_Limit` | перенесён: B26 |
| `internal/warpscout/warpscout_test.go:TestWatchdog_HealthyCheckDoesNotRename` | перенесён: B50 (Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestWatchdog_SwapDoesNotScanThroughWarpWithItsOwnKey` | перенесён: B51 |
| `internal/warpscout/warpscout_test.go:TestFitSignature` | перенесён: B26 |
| `internal/warpscout/warpscout_test.go:TestValidateOverrideAWG_NamedProfileChecksPackets` | перенесён: B26 |
| `internal/warpscout/warpscout_test.go:TestSaveConfig_SamePresetKeepsSignature` | перенесён: B26 |
| `internal/warpscout/warpscout_test.go:TestEnsureDistinctAccount_NeverOverwritesSlot` | перенесён: B16 |
| `internal/warpscout/warpscout_test.go:TestWatchdog_CascadeSwapNeverRegisters` | перенесён: B51 |
| `internal/warpscout/warpscout_test.go:TestApplyCreate_AccountPerTunnel` | перенесён: B16 |
| `internal/warpscout/warpscout_test.go:TestApplyCreate_FailureDropsRegistration` | перенесён: B16 |
| `internal/warpscout/warpscout_test.go:TestApplyCreate_CollectsAccountsOfDeletedTunnels` | перенесён: B16 (Rust: `warp_and_store.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestApplyCreate_CarriesLicense` | перенесён: B16 |
| `internal/warpscout/warpscout_test.go:TestApply_Swap_PropagatesScannerAWGAndRejectsNativeWGWithPlainWG` | перенесён: B41, B42 |
| `internal/warpscout/warpscout_test.go:TestWatchdog_Swap_PropagatesScannerAWG` | перенесён: B49 |
| `internal/warpscout/warpscout_test.go:TestNormalizeContentPadding` | перенесён: B26 |
| `internal/warpscout/warpscout_test.go:TestBuildConfWithOptions_AWG3AndSafeWARP` | перенесён: B27 |
| `internal/warpscout/warpscout_test.go:TestServiceApplyCreate_AWG3FirmwareGating` | не нужен: ограничение поведения по версии прошивки запрещено в 3.0 (см. Отбрасывается, Q5) |
| `internal/warpscout/warpscout_test.go:TestServiceSaveConfig_ContentPaddingValidation` | перенесён: B37 |
| `internal/warpscout/warpscout_test.go:TestServiceExportConf` | перенесён: B45, B66 (Rust: `warp_and_store.rs`, `go_parity.rs`) |
| `internal/warpscout/warpscout_test.go:TestBuildConfWithOptions_AWG31FlagsAndKernelGating` | перенесён: B27 (проверка версии `kmod` отброшена, см. Q5) |
| `internal/warpscout/warpscout_test.go:TestServiceSaveConfig_SignatureDomainAndPresetRegenerates` | перенесён: B26 |
| `internal/warpscout/warpscout_test.go:TestAutoRenameDisabled_SkipsWatchdogAndManualRename` | перенесён: B41 |
| `internal/warpscout/warpscout_test.go:TestWatchedTunnels_RespectsModeAndEnabled` | перенесён: B37 (Rust: `scanner_and_autopilot.rs`, `pingcheck_orchestration.rs`) |
| `internal/warpscout/warpscout_test.go:TestRegisterWithOptions_RelayProxyBypassAndAltHost` | перенесён: B6 |
| `internal/warpscout/warpscout_test.go:TestImportAccount_AndTokenlessGuards` | перенесён: B10 |
| `internal/warpscout/warpscout_test.go:TestApply_OfflineReuseAccountAndSecondTunnelGuard` | перенесён: B17 |
| `internal/warpscout/warpscout_test.go:TestDoAccountOpWithBase_ClosesAllFallbacks` | перенесён: B6 |
| `internal/warpscout/warpscout_test.go:TestRegisterWithOptions_CustomRelayDoesNotSendExistingToken` | перенесён: B6 |
| `internal/warpscout/warpscout_test.go:TestApiDo_RejectsRedirectsAndDisallowedRelayIPs` | перенесён: B6 |
| `internal/warpscout/warpscout_test.go:TestAltAPIBaseFor_IndependentFromPrimaryOverride` | перенесён: B6 |
| `internal/warpscout/warpscout_test.go:TestAccountKeyInUse_BlocksScanReissueDeleteImportAndWatchdog` | перенесён: B8, B9, B15, B18 (Rust: `warp_and_store.rs`, `scanner_and_autopilot.rs`) |
| `internal/warpscout/warpscout_test.go:TestImportAccount_DropsUnusedReplacedRegistration` | перенесён: B8 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestWatchdog_SwapSkipsWhenPrimaryKeyUsedByUnrecordedSiblingTunnel` | перенесён: B18, B51 (Rust: `scanner_and_autopilot.rs`) |
| `internal/warpscout/warpscout_test.go:TestAccountKeyGuard_FailsClosedOnTunnelListError` | перенесён: B19 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestApply_ReuseAccount_SerializedWithReissueAndConcurrentApply` | перенесён: B17 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestWatchdog_SwapScansWithTargetsOwnPrimaryKey` | перенесён: B51 (Rust: `scanner_and_autopilot.rs`) |
| `internal/warpscout/warpscout_test.go:TestManualScan_FallsBackToKeyOfSingleTunnel` | перенесён: B20 (Rust: `warp_and_store.rs`, `scanner_and_autopilot.rs`) |
| `internal/warpscout/warpscout_test.go:TestScanKey_SerializedWithReuseApply` | перенесён: B17 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestRegister_LicenseCarriedOrOldRegistrationKept` | перенесён: B4, B5 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestNormalizeRelayBaseURL_ErrorHidesURL` | перенесён: B6 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestSetLicense_TwoPhaseRecoveryAndErrors` | перенесён: B11, B12 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestRegisterAccount_FreeLicenseNotStoredAndNotCarriedToTunnels` | перенесён: B4 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestApplyCreate_LicenseWarnings` | перенесён: B16 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestShouldCarryLicense_ImportedWithoutTier` | перенесён: B11 (Rust: `warp_and_store.rs`) |
| `internal/warpscout/warpscout_test.go:TestLicenseErrorMapping_OnlyLicenseRequest` | перенесён: B11 (Rust: `warp_and_store.rs`) |
