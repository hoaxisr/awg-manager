# `freevpn` (WARP) — описание поведения

Go-источник: `internal/warpscout/{account.go,conf.go,import.go,service.go,store.go}`, `internal/api/warpscout.go` (справочник).
Статус: **принято (первый PR — только Cloudflare WARP; сканер, подбор маскировки, ProtonVPN и автопереключение вынесены в следующие PR)**.

## Назначение

Модуль `freevpn` управляет учётной записью Cloudflare WARP (регистрация, перевыпуск, импорт, лицензия WARP+, локальный IPv4, удаление), настройками маскировки AmneziaWG (`none` / `custom` до переноса `internal/signature`), созданием и ручной сменой эндпоинта собственных WARP-туннелей через API ядра (`tunnels.write`) и экспортом `.conf`. Включение, выключение и удаление туннелей выполняет пользователь. Все исходящие HTTPS-запросы идут через `awgm-fetch request` из `AWGM_FETCH` (`MODULES.md` §8) со сроком запроса 15 с (как в 2.x), без встроенного TLS и без отката с выделенного интерфейса на прямой путь. Маршрут берётся из параметров запроса либо из `config.warpApiRoute`. Штатный выпуск (`scripts/build-rust.sh`, `scripts/pack-modules.sh`) пока не собирает этот модуль — добавление в выпуск на стороне сопровождающего.

## Поведение

### Аккаунт Cloudflare WARP
- **B1** — `POST /api/m/freevpn/account/register` выполняется в отдельной задаче (`tokio::spawn`) и переживает обрыв HTTP-запроса клиентом. На пустом слоте создаёт пару X25519, вызывает `POST /reg`, записывает полученную регистрацию на диск сразу после ответа Cloudflare, при `warp_enabled=false` вызывает `PATCH /reg/{id} {"warp_enabled":true}` через `awgm-fetch request`, проверяет `id`, `token`, `peer_pub`, IPv4/IPv6 и `client_id`, обновляет запись и возвращает `PublicWarpAccount` без секретов. Источник: `account.go:513-549`, тесты `warp_b1_b2_b4_register_flow_and_malformed_rollback`, `freevpn_client_disconnect_completes_mutations`.
- **B2** — При некорректном ответе API (нет `id`/`token`, неверный ключ пира или IP) или сбое `PATCH warp_enabled` регистрация откатывается (`DELETE /reg/{id}`), прежнее состояние файла данных восстанавливается. Источник: `account.go:476-549`, тест `warp_b1_b2_b4_register_flow_and_malformed_rollback`.
- **B3** — При `force=false` на заполненном слоте возвращается текущий аккаунт без сети. При `force=true` проверяется, что ключ не занят известным собственным туннелем (**B18**), новая ключевая пара пишется на диск **до** `PATCH /reg/{id}` (успешный `PATCH` с пустым телом принимается; при определённом отказе прежний ключ восстанавливается, при неопределённом сбое новый ключ сохраняется на диске) либо при `404` создаётся новая регистрация с переносом пользовательского `addressV4`. Источник: `account.go:551-586`, `service.go:859-921`, тест `warp_b3_b4_b5_rotation_and_paid_license_carry`.
- **B4** — Бесплатная лицензия (`account_type == "free"`) не сохраняется. Платная лицензия (`account_type != "free"` или импортированный ключ лицензии) переносится на новую регистрацию после её сохранения. Источник: `account.go:455-462`, `service.go:902-937`, тест `warp_b3_b4_b5_rotation_and_paid_license_carry`.
- **B5** — Если перенос платной лицензии на новую регистрацию не удался (включая исчерпанный предел устройств `1014`, отсутствие ключа или регистрацию через пользовательский relay), новый аккаунт сохраняется в слоте, а прежняя регистрация у Cloudflare не снимается (предупреждение в журнал). Источник: `service.go:902-918`, тест `warp_b3_b4_b5_rotation_and_paid_license_carry`.
- **B6** — Новая регистрация (`POST /reg`, включая создание отдельного аккаунта для туннеля) и все официальные операции переходят с `api.devices.cloudflare.com/v0a4005` на запасной хост `api.cloudflareclient.com/v0a4005` при сетевом сбое, ошибке TLS, `403` (кроме явного отказа лицензии), `429` и `5xx`. При `400`/`401`/`404`/`422` или пользовательском `relayUrl` перехода нет. Источник: `account.go:339-354`, `service.go:803-818`, тесты `warp_item5_new_registration_and_create_fallback_to_alt_host`, `warp_item5_patch_failure_rolls_back_then_falls_back_to_alt`.
- **B7** — Пользовательский `relayUrl` обязан быть чистым `https://` без userinfo (`@`), query (`?`), fragment (`#`), пробелов, управляющих символов и `\`, с валидным хостом (без `%`, при `[...]` — валидный IPv6) и портом `1..=65535`, не `localhost`/`*.localhost` и не литеральным IP из запрещённых диапазонов (unspecified, loopback, private/ULA, CGNAT `100.64.0.0/10`, link-local, multicast, broadcast, включая IPv4-mapped IPv6); ошибка разбора скрывает URL. Проверка IP после DNS-резолва в `awgm-fetch` не выполняется (в 3.0 `rejectPrivateIps` отброшен). Действующий токен аккаунта на пользовательский relay не отправляется, а токен, полученный через relay (`CustomRelay`), не отправляется на официальные хосты Cloudflare. Источник: `account.go:55-205`, тест `warp_b6_b7_relay_guard_and_no_token_leak`.
- **B8** — `POST /api/m/freevpn/account/import` принимает JSON (`warpscout-account.json`, ответ `/reg`), TOML (`wgcf-account.toml`) и WireGuard/AWG `.conf` (≤ 64 КиБ), канонизирует ключи base64, выводит открытый ключ из закрытого; повторный импорт того же аккаунта сохраняет `createdAtUnix` без лишней записи; указанный при импорте маршрут `(ifname, dns)` сохраняется в `config.warpApiRoute`; прежняя неиспользуемая регистрация с токеном снимается у Cloudflare после сохранения. Источник: `import.go:35-504`, `service.go:1022-1051`, тест `warp_b8_b9_b10_item7_import_with_token_allows_license_and_delete`.
- **B9** — При импорте отклоняются (`400`) пустые/невалидные данные, управляющие символы, несовпадающая пара `PrivateKey`/`PublicKey`, неверные IP/CIDR. При занятом известным туннелем ключе возвращается `409 freevpn.key_in_use`. Источник: `import.go:35-504`, тест `warp_b8_b9_b10_item7_import_with_token_allows_license_and_delete`.
- **B10** — Импортированный аккаунт с `id` и `token` получает `hasToken=true` и `tokenOrigin="official"` — ему доступны привязка лицензии и снятие регистрации у Cloudflare (как в 2.x). Импортированный `.conf` без токена (`hasToken=false`) допускает локальное создание туннеля и экспорт, но `POST /account/license` отклоняется `409 freevpn.token_required`, а `POST /account/delete` удаляет запись локально. Источник: `service.go:1022-1051,1282-1309`, тест `warp_b8_b9_b10_item7_import_with_token_allows_license_and_delete`.
- **B11** — `POST /api/m/freevpn/account/license` отклоняет пустой ключ ошибкой `400 freevpn.invalid_input` (как в 2.x); при непустом выполняет `PUT /reg/{id}/account`, сразу сохраняет ключ локально с `licenseUnverified=true`, затем выполняет подтверждающий `GET /reg/{id}/account` (с немедленным повтором `GET` на запасном хосте при сетевом/5xx сбое; если `GET` не удался, ключ остаётся с `licenseUnverified=true`). Код `1014` → `409 freevpn.license_device_limit`, `1046` → `400 freevpn.invalid_license`, `429` → `429 freevpn.rate_limited`. Источник: `account.go:301-337,588-661`, `service.go:939-996,1282-1309`, тест `warp_b11_b12_two_phase_license_recovery_and_warnings`.
- **B12** — При отказе `PUT /account`, отсутствии токена или сбое записи диска прежний аккаунт не меняется. Источник: `service.go:1282-1309`, тест `warp_b11_b12_two_phase_license_recovery_and_warnings`.
- **B13** — `POST /api/m/freevpn/account/address` нормализует IPv4 (`172.16.0.3/32` → `172.16.0.3`), пустая строка сбрасывает на `172.16.0.2`. Источник: `conf.go:159-193`, тест `warp_b13_b14_set_address_validation_and_conflict`.
- **B14** — IPv6, невалидные/служебные IPv4 и адреса, уже занятые любым туннелем ядра, отклоняются (`400` / `409 freevpn.address_in_use`) без изменения файла данных (включая явный `addressV4` при создании туннеля). Источник: `conf.go:162-193`, тест `warp_b13_b14_set_address_validation_and_conflict`.
- **B15** — `POST /api/m/freevpn/account/delete` удаляет основной аккаунт, если его ключ не занят известным собственным туннелем (**B18**), и снимает регистрацию у Cloudflare после записи файла (если `hasToken=true`). Источник: `service.go:1320-1360`, тест `freevpn_http_api_end_to_end_warp`.
- **B16** — `POST /api/m/freevpn/apply` (`action="create"`, `reuseAccount=false`) выполняется в `tokio::spawn`, проверяет явный `addressV4` на занятость до обращения к Cloudflare, регистрирует отдельный аккаунт (с переходом на запасной хост — **B6**), сразу записывает `pendingCreate` на диск после `POST /reg`, переносит платную лицензию лучшим усилием (`warnings`), собирает тело `POST /tunnels` напрямую, при определённом отказе откатывает регистрацию и снимает `pendingCreate`, при успехе фиксирует `owned` и `tunnelAccounts`. При неопределённом сбое перечитывает ядро без повторного `POST /tunnels` и ищет новый туннель по `createdBy == "freevpn"` и отсутствию в известных ID; если на диске остался хвост `pendingCreate` от прошлого сбоя, он сводится в начале следующего создания вместо ложного `409`. Источник: `service.go:1070-1111`, тесты `freevpn_apply_create_dedicated_rollback_ambiguous_and_crash_recovery`, `freevpn_converge_waits_for_op_lock_without_blocking_events`.
- **B17** — `action="create"` с `reuseAccount=true` создаёт не более одного туннеля на ключе основного аккаунта без сети; повторная попытка на занятом ключе отклоняется `409 freevpn.key_in_use`. Мутации, сведение (`converge`) и обработка `tunnel.deleted` сериализуются единым `op_lock`; `/export` работает без `op_lock`. Источник: `service.go:2108-2260`, тесты `freevpn_http_api_end_to_end_warp`, `freevpn_converge_waits_for_op_lock_without_blocking_events`.
- **B18** — Перед перевыпуском, импортом, удалением аккаунта и созданием с `reuseAccount=true` модуль сверяет занятость ключа по известным собственным WARP-туннелям из `tunnel_accounts` и `GET /tunnels` (собственным туннелям без записи в `tunnel_accounts` ключ основного аккаунта не приписывается). **Ограничение ядра:** ядро пока не отдаёт открытый ключ интерфейса туннеля, поэтому ключ, занятый туннелем другого модуля или созданным вручную, увидеть нельзя. Источник: комментарий автора PR #1486 («Что делаем мы»).
- **B19** — При ошибке `GET /tunnels` проверка занятости ключа завершается отказом `502 freevpn.tunnels_unavailable` (fail-closed). Источник: `service.go:1133-1159`.

### Маскировка, настройки, туннели и экспорт
- **B26** — До переноса `internal/signature` из 2.x поле `awg.signatureProfile` по умолчанию равно `"none"` и принимает только `"none"` (очищает `i1..i5`) и `"custom"` (проверяет `i1..i5` через CPS-парсер: суммарно ≤ 3500 символов, сырой пакет ≤ 1500 байт, теги `b`/`r`/`rc`/`rd`/`t`/`c`, запрет отрицательных длин и переводов строк). Остальные профили (`quic_initial`, `stun`, `dns`, `dtls`, `sip` и др.) отклоняются `400 freevpn.invalid_input`. `contentPadding` нормализуется как `0..65535` или `min-max`. Источник: `conf.go:19-58,209-242`, `signature/generate.go:239-282`, тест `warp_item6_signature_none_and_custom_only`.
- **B27** — Сборка `.conf` подставляет безопасные для WARP параметры (`S1=0`, `S2=0`, `H1..H4=1..4`, AWG 3.0/3.1 без привязки к версии прошивки); при `protocol="wg"` поля AWG не добавляются. Источник: `conf.go:273-335`, тест `warp_b27_b39_b45_conf_export_and_secret_redaction`.
- **B37** — `POST /api/m/freevpn/config` выполняет **частичное обновление**: присваиваются только присланные поля (`autoRename`, `warpApiRoute`, `awg` и поля внутри `awg`), неуказанные поля сохраняются. `warpApiRoute: null` явно сбрасывает сохранённый маршрут. Источник: комментарий автора п. 4, тесты `warp_item4_partial_config_patch`, `freevpn_http_api_end_to_end_warp`.
- **B39** — `POST /api/m/freevpn/apply` (`action="create"`) создаёт туннель выключенным через `POST /tunnels`, при `autoRename=true` и валидном 3-буквенном коде обновляет стандартное имя (`WARP` → `WARP HEL`), пользовательские имена не трогает. Источник: `conf.go:366-381`, тесты `warp_b27_b39_b45_conf_export_and_secret_redaction`, `freevpn_http_api_end_to_end_warp`.
- **B41** — `POST /api/m/freevpn/apply` (`action="swap"`) обновляет только собственные (`owned`) WARP-туннели через `PUT /tunnels/{id}` под `op_lock`, сохраняя посторонние поля туннеля, включая `qlen`; `native` + `wg` отклоняется `400 freevpn.incompatible_protocol`, чужой/защищённый — `403 freevpn.not_owned`. Источник: `api/warpscout.go:889-1120`, тест `freevpn_http_api_end_to_end_warp`.
- **B43** — `GET /api/m/freevpn/targets` возвращает туннели ядра (без секретов, с `iface = link.kernel` для привязки `awgm-fetch`), `obfuscationSources` и `usedIpv4`; при сбое чтения ядра возвращает `502 freevpn.tunnels_unavailable`. Источник: `api/warpscout.go:365-395`, тест `freevpn_http_api_end_to_end_warp`.
- **B45** — `POST /api/m/freevpn/export` формирует `.conf` без захвата `op_lock` (единственная точка явного показа `PrivateKey` по действию пользователя); в `Debug` и журнал содержимое не попадает. Источник: `api/warpscout.go:1979-2035`, тест `warp_b27_b39_b45_conf_export_and_secret_redaction`.

### Сеть (`awgm-fetch`) и жизненный цикл
- **B60** — Исходящие HTTPS-запросы выполняются через `awgm-fetch request` из переменной окружения `AWGM_FETCH` (без поиска по `PATH`), со сроком запроса 15 с, из задачи рантайма через `tokio::process` и `tokio::select!` (не более одного дочернего процесса одновременно, без `spawn_blocking`, без опроса и без `process_group(0)`). При отказе показывается реальная причина из stderr `awgm-fetch`. При остановке модуля активный запрос немедленно прерывается. Источник: `MODULES.md` §8, тест `fetch_items_18_19_21_tokio_process_stderr_reason_and_cancel`.
- **B62** — На старте сведение выполняется под `op_lock` до `POST /ready`. После `POST /ready` чтение `/events` не ждёт `op_lock`, `converge` и `tunnel.deleted` — они выполняются последовательным фоновым обработчиком событий. Выделенные регистрации удалённых туннелей (`reconcile_owned`, `remove_deleted_tunnel`) и брошенного `pendingCreate` снимаются у Cloudflare фоновой очередью **вне `op_lock`, строго после `POST /ready` и вне цикла событий**, с актуальным `config.warpApiRoute`; регистрация основного слота при удалении туннеля с `reuseAccount=true` не снимается. Источник: `MODULES.md` §4, тест `freevpn_items_1_2_retire_after_ready_and_on_tunnel_deleted`.

## Старт, остановка, удаление

- **Старт (`MODULES.md` §4):** чтение `Env` → загрузка `AWGM_DATA_FILE` (`schema: 1`, без создания файла до первой правки) → прослушивание `AWGM_MODULE_SOCK` (`0600`, старый файл сокета снимается) → `GET /events` до `connected` → идемпотентное сведение `converge` под `op_lock` без сетевых вызовов Cloudflare → `POST /ready` → запуск фоновой очереди снятия регистраций и фонового обработчика событий → инвалидация `freevpn.state`.
- **Остановка (`SIGTERM`/`SIGINT`):** отмена активных запросов `awgm-fetch` через `watch`, остановка обработчика событий и фоновой очереди, закрытие сокета (файл сокета остаётся за ядром), выход с кодом `0`. Туннели пользователя не трогаются.
- **Удаление (`awgm-mod-freevpn uninstall`):** немедленный выход с кодом `0` — вне своих каталогов модуль ничего не создаёт.
- **Коды выхода:** `0` — штатно; `78` — нет переменной окружения, повреждён или новее `AWGM_DATA_FILE` (файл не трогается), либо `POST /ready` вернул `409`; `75` — обрыв `/events` без восстановления или не-409 отказ `POST /ready`.

## Данные

- Файл `AWGM_DATA_FILE` (`0600`, `"schema": 1`, `deny_unknown_fields`):
  - `account?: WarpAccount` (основной слот)
  - `tunnelAccounts: TunnelAccount[]` (выделенные аккаунты созданных туннелей)
  - `config: { autoRename: bool, warpApiRoute?: { ifname, dns }, awg: AwgParams }`
  - `owned: string[]` (идентификаторы туннелей, созданных модулем)
  - `pendingCreate?: PendingCreate` (незавершённое создание туннеля: защита от потери токена и восстановление после сбоя `POST /tunnels`)
- **Только в памяти:** готовность, блокировка `op_lock`, сериализация `awgm-fetch`, очередь фонового снятия регистраций, обработчик событий.
- **Секреты:** `token`, `privateKey`, `license` в `WarpAccount`; отсутствуют в `PublicWarpAccount`, ответах `GET /state`/`GET /targets`, событиях и журнале (`Debug` скрывает, `Drop` затирает `zeroize`). Единственное раскрытие `PrivateKey` — по явному запросу `POST /api/m/freevpn/export`.

## API и события

- Маршруты `/api/m/freevpn/*`: `GET /status`, `GET /state`, `GET /targets`, `POST /config`, `POST /account/register`, `POST /account/import`, `POST /account/license`, `POST /account/address`, `POST /account/delete`, `POST /apply`, `POST /export`.
- `resources`: `["freevpn.state"]` (инвалидируется после `ready`, событий ядра и успешных мутаций).
- `streams`: нет (`[]`).
- `public`: нет (`[]`).

## Что нужно от ядра

- Права (`capabilities`): `tunnels.read` (`GET /tunnels`), `tunnels.write` (`POST /tunnels`, `PUT /tunnels/{id}`).
- Формы RCI: нет (NDMS не используется).
- Файлы вне своих каталогов: нет.
- Внешние исполнители (`executors`): нет (`[]`). Для HTTPS используется системный `AWGM_FETCH`.

## Отбрасывается (совместимость, legacy)

- Формат `TargetSystem` (системный WireGuard 2.x) — в 3.0 все туннели ведутся ядром (`kernel`/`nativewg`).
- Прямой HTTP-клиент, `proxyUrl`, `bypassDpi` (TLS-split) и post-dial `rejectPrivateIps` — заменены на `awgm-fetch request` с опциональной парой `(interface, dns)` без отката на прямой путь (`MODULES.md` §8).
- Поиск `awgm-fetch` по `PATH` — ядро передаёт `AWGM_FETCH` всегда (`MODULES.md` §0).
- Миграция файлов 2.x и карантин повреждённого файла данных — запрещены (`MODULES.md` §5).
- Локальный генератор фальшивых сигнатур `I1` — убран до переноса `internal/signature` из 2.x.

## Спорные места

Открытых `Q` нет; решения по разбиению PR, `I1`, импортированным аккаунтам с токеном, `AWGM_FETCH`, B5, B7 и ограничению B18 зафиксированы сопровождающим в PR #1486 и #1487.

## Учёт Go-тестов (подсистема WARP)

| Go-тест | Итог |
|---|---|
| `TestRegisterAccount_V0a4005FlowAndWarpPlusSemantics` | перенесён: `warp_b1_b2_b4_register_flow_and_malformed_rollback` (B1, B4) |
| `TestRegisterAccount_RejectsMalformedResponse` | перенесён: `warp_b1_b2_b4_register_flow_and_malformed_rollback` (B2) |
| `TestService_RegisterFallbackAndKeyRotation` | перенесён: `warp_item5_new_registration_and_create_fallback_to_alt_host`, `warp_b3_b4_b5_rotation_and_paid_license_carry` (B3, B6) |
| `TestRegister_LicenseCarriedOrOldRegistrationKept` | перенесён: `warp_b3_b4_b5_rotation_and_paid_license_carry` (B4, B5) |
| `TestRegisterAccount_FreeLicenseNotStoredAndNotCarriedToTunnels` | перенесён: `warp_b1_b2_b4_register_flow_and_malformed_rollback` (B4) |
| `TestRegisterWithOptions_CustomRelayDoesNotSendExistingToken` | перенесён: `warp_b6_b7_relay_guard_and_no_token_leak` (B7) |
| `TestNormalizeRelayBaseURL_ErrorHidesURL` | перенесён: `warp_b6_b7_relay_guard_and_no_token_leak` (B7) |
| `TestIsDisallowedRelayIP_AndPostDialGuard` | перенесён (литеральные IP и `localhost`): `warp_b6_b7_relay_guard_and_no_token_leak` (B7); post-dial проверка после DNS-резолва в 3.0 не выполняется (`awgm-fetch` без `rejectPrivateIps`) |
| `TestParseAccountImport_Formats`, `_CanonicalizesKeys`, `_RejectsInvalidInputs`, `_RejectsHostileFields` | перенесён: `warp_b8_b9_b10_item7_import_with_token_allows_license_and_delete` (B8, B9) |
| `TestImportAccount_AndTokenlessGuards`, `_DropsUnusedReplacedRegistration` | перенесён: `warp_b8_b9_b10_item7_import_with_token_allows_license_and_delete` (B8, B10) |
| `TestSetLicense_TwoPhaseRecoveryAndErrors`, `TestShouldCarryLicense_ImportedWithoutTier`, `TestLicenseErrorMapping_OnlyLicenseRequest` | перенесён: `warp_b11_b12_two_phase_license_recovery_and_warnings` (B11, B12) |
| `TestNormalizeTunnelIPv4`, `TestSetAccountAddress_PreservedAcrossRotationAndCreateOverride`, `TestWarpOps_AddressAndUsedIPv4` | перенесён: `warp_b13_b14_set_address_validation_and_conflict`, `warp_b3_b4_b5_rotation_and_paid_license_carry` (B3, B13, B14) |
| `TestApplyCreate_AccountPerTunnel`, `_FailureDropsRegistration`, `_CollectsAccountsOfDeletedTunnels`, `_CarriesLicense`, `_LicenseWarnings` | перенесён: `warp_item5_new_registration_and_create_fallback_to_alt_host`, `warp_b11_b12_two_phase_license_recovery_and_warnings`, `data_item2_retire_deleted_tunnel_accounts_keeps_primary`, `freevpn_items_1_2_retire_after_ready_and_on_tunnel_deleted`, `freevpn_apply_create_dedicated_rollback_ambiguous_and_crash_recovery` (B16, B62) |
| `TestApply_OfflineReuseAccountAndSecondTunnelGuard`, `TestAccountOps_Serialized` | перенесён: `freevpn_http_api_end_to_end_warp`, `freevpn_converge_waits_for_op_lock_without_blocking_events` (B17) |
| `TestAccountKeyInUse_BlocksScanReissueDeleteImportAndWatchdog` | перенесён (для собственных туннелей, с оговоркой B18): `freevpn_http_api_end_to_end_warp` (B15, B18) |
| `TestCPSToRaw`, `TestCPSToRaw_Limit`, `TestNormalizeContentPadding` | перенесён: `warp_item6_signature_none_and_custom_only` (B26) |
| `TestBuildConf_WarpSafeAWG`, `TestBuildConfWithOptions_AWG3AndSafeWARP`, `TestDeriveWarpTunnelName` | перенесён: `warp_b27_b39_b45_conf_export_and_secret_redaction` (B27, B39) |
| `TestWarpOps_ManagedProtection`, `_SwapManagedRefusals`, `_SwapManagedKeepsForeignFields` | перенесён: `freevpn_http_api_end_to_end_warp` (B41) |
| Тесты сканера, `find-junk`, адаптивного поиска, ProtonVPN и автопереключения | вынесены в последующие PR (вне объёма WARP-only PR) |
| Тесты прямого `http.Client`/прокси/TLS-split и миграций 2.x | не нужны: отброшены в 3.0 (`MODULES.md` §5, §8) |
