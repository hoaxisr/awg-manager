# AWGM Route (firc) — описание поведения

Go-источник: `internal/fircpkg`, `internal/api/fircpkg_handler.go`,
`cmd/awg-manager/wiring_firc*.go`, `internal/backup`, связанные подсистемы;
внешний сервис — `hoaxisr/firc`. Статус: на решении; B3–B4 приняты
для PR-1, B34 принят для PR-3, B35 предложен для PR-4, остальные пункты
ждут решений по Q1–Q10.

## Назначение

Модуль ставит, обновляет и контролирует существующий standalone-сервис FIRC
из панели AWG Manager. Конфигурацию, DNS, правила, netfilter, туннели и NDMS
по-прежнему ведёт C-демон `fircd`. Rust-модуль отвечает только за интеграцию
с ядром AWGM: пакет, процесс, статус, прокси API, инвалидации, страницы и
участие в общем резервном копировании.

## Поведение

- **B1 — FIRC остаётся C-сервисом.** Источник: ответы сопровождающего 1–4;
  upstream `README.md`, `src/backend-c`. Результат: Rust-модуль не содержит
  DNS-прокси, netfilter, разбора правил, туннелей и NDMS; пользовательский
  трафик через него не идёт. Отказы: недоступность `fircd` означает
  отсутствие маршрутизации FIRC; Rust не поднимает запасной тракт.

- **B2 — Конфигурация и секреты FIRC принадлежат `fircd`.** Источник: ответ 4;
  `/opt/etc/firc`, `/opt/var/lib/firc`. Результат: модуль не хранит правила,
  туннели, ключи, URL подписок и не правит `firc.conf`, `groups.yaml`,
  `tunnels.yaml`; изменения идут только существующим API демона. Отказы:
  ошибка API возвращается как ошибка операции; модуль не исправляет файлы в
  обход демона.

- **B3 — Один существующий `opkg`-пакет FIRC.** Источник: ответ 1; upstream
  `files/entware*`. Результат: модуль использует установленный пакет `firc`
  и его данные; отдельной managed-копии, путей и бинаря нет. Standalone
  остаётся работоспособным. Отказы: второй экземпляр `fircd` не запускается.

- **B4 — Состояние и версия пакета определяются по установке.** Источник:
  `internal/fircpkg/state.go`. Результат: различаются «нет пакета», «готов»,
  «неподдерживаемая версия/бинарь без пакета»; сравнение версий учитывает
  ревизию и `~`. Отказы: нечитаемый каталог `opkg` — ошибка состояния, не
  «пакет отсутствует». Минимальная версия задаётся явно и не кэшируется по
  времени.

- **B5 — Модуль может владеть процессом существующего `fircd`.** Источник:
  ответ 2; контракт модулей, §4. Результат: штатно модуль запускает
  `/opt/sbin/fircd` как дочерний foreground-процесс под супервизором ядра,
  без S99. Отказы: пакет не установлен — состояние «не установлен», модуль
  не падает; бинарь отсутствует при установленном пакете — ошибка готовности
  FIRC с предложением переустановки.

- **B6 — Процессы FIRC остаются в группе супервизора.** Источник: контракт
  модулей, §4; upstream `util/spawn.c`, PR firc #89. Результат: `fircd`,
  `tunvless` и потомки наследуют группу модуля; отсоединённый перезапуск и
  самообновление внутри демона отключены меткой `disabled`, присутствующей
  при старте. Отказы: штатная остановка — SIGTERM и ожидание; после срока
  ядро убивает всю группу. Процесс с другим `pgid` — ошибка
  conformance-теста.

- **B7 — Взаимоисключение с sing-box принадлежит ядру.** Источник: ответ 5.
  Результат: модуль не управляет sing-box и запускает/останавливает FIRC
  только по решению ядра. Отказы: без разрешения ядра `fircd` не стартует;
  отказ ядра не меняет ни FIRC, ни sing-box. API аренды — Q1.

- **B8 — Остановка FIRC не переключает движок молча.** Источник:
  `internal/fircpkg/contract/contract.go`, lifecycle-тесты. Результат: после
  остановки FIRC sing-box сам не запускается; прямой режим или другой движок
  выбирает ядро/пользователь. Отказы: повторного запуска по таймеру нет;
  незавершённый процесс снимается группой.

- **B9 — Модуль доступен без установленного FIRC.** Источник:
  `internal/api/fircpkg_handler.go`, `internal/fircpkg/pkgops.go`. Результат:
  модуль запускается, показывает состояние пакета и позволяет установить
  FIRC. `fircd` стартует только при готовом пакете и разрешении ядра. Отказы:
  готовность модуля не подменяет готовность FIRC.

- **B10 — Запуск, остановка и перезапуск используют существующий бинарь и
  API.** Источник: `internal/fircpkg/daemon.go`; upstream `main.c`. Результат:
  запуск — `fircd --config /opt/etc/firc/firc.conf --output-floor error` в
  foreground; сокет `/tmp/firc/firc.sock`; остановка — SIGTERM; перезапуск —
  остановка и новый запуск. Отказы: ошибка запуска содержит последнюю
  безопасную диагностику; запуск не удался — второй экземпляр не создаётся.

- **B11 — Падение `fircd` не приводит к тихому прямому выходу.** Источник:
  `contract.go`, `engine.go`. Результат: модуль замечает смерть дочернего
  процесса и сообщает ядру; ядро применяет один немедленный перезапуск или
  переводит модуль в `failed`. Отказы: автоматического перехода к sing-box
  или direct нет. Очистка правил после аварии — Q5.

- **B12 — В Rust-модуле нет опроса по таймеру, TTL-кэшей и фоновых повторов.**
  Источник: `rust/AGENTS.md`. Результат: пакет читается в момент решения,
  процесс наблюдается через `wait`, ядро — через события, изменения — через
  действия и существующие потоки. Отказы: неопределённый исход требует
  перечитать состояние, а не «полечить через секунду».

- **B13 — Файл данных модуля содержит только служебные данные AWGM.**
  Источник: контракт модулей, §5; ответ 4. Результат: `schema: 1` и только
  принадлежащее модулю состояние, например прежнее наличие метки S99 для её
  возврата. Конфигурации FIRC и секретов там нет. Отказы: битый/неизвестный
  файл или большая схема — 78 без исправления.

- **B14 — Изменения FIRC идут только через существующий API демона.**
  Источник: ответы 3–4. Результат: модуль не правит файлы FIRC; самообновление
  и self-restart отключаются существующей меткой `/opt/etc/firc/disabled` на
  старте (Q9), а не редактированием конфигурации. Отказы: недоступное
  API-действие не обходится записью в файл.

- **B15 — Существующий API FIRC переиспользуется через прокси.** Источник:
  ответ 3; upstream `docs/swagger.yaml`. Результат: группы, правила,
  списки, туннели, настройки, статистика, захват и журнал не реализуются
  заново в Rust; панель обращается к ним через модуль. Отказы: неизвестный
  маршрут не становится новой доменной функцией модуля; ошибки и секреты —
  по Q2.

- **B16 — API FIRC доступен только через аутентифицированный контур AWGM.**
  Источник: `internal/api/fircpkg_handler.go`; контракт модулей, §8.
  Результат: модуль слушает только свой сокет; ядро проверяет сессию; Cookie
  и Authorization панели демону не уходят, `Set-Cookie` демона не
  возвращается; обход каталога и закодированные разделители отклоняются до
  сокета. Отказы: неверный путь — 400; недоступный демон — 502/503; прямого
  доступа браузера к сокету нет.

- **B17 — Модуль не логирует секреты и тела API.** Источник: контракт
  модулей, §8; `client_test.go`. Результат: ссылки, URL, заголовки и ключи не
  попадают в журнал, диагностику и события; ошибки прокси не повторяют тело
  с секретом. Отказы: неразобранный ответ не пересылается как текст ошибки.

- **B18 — Инвалидация означает «перечитать», а не «успех».** Источник:
  `internal/api/fircpkg_handler_test.go`. Результат: после успешной мутации,
  ошибки, таймаута или неопределённого исхода модуль инвалидирует затронутые
  ресурсы. До изменения — неверный путь, нет пакета, нет права, занятость —
  события нет. Отказы: UI не считает HTTP-успех доказательством применения.

- **B19 — Изменяющие маршруты сопоставлены ресурсам.** Источник:
  `internal/api/fircpkg_handler.go:503-511,577-586`. Результат: известные
  мутации инвалидируют `firc.data`; чтения, предпросмотр, проба и проверки —
  нет. Неизвестный изменяющий маршрут инвалидирует общий ключ, а не считается
  чтением по имени метода. Отказы: ошибка после возможной мутации также
  инвалидирует.

- **B20 — Потоки только при зрителе и только существующие.** Источник:
  контракт модулей, §2; upstream SSE синхронизации списков. Результат:
  существующий SSE проксируется как `firc.sync`, пока есть зритель; обрыв
  закрывает поток. Отказы: UI перечитывает снимок при переподключении.

- **B21 — Страницы FIRC не опрашивают демон по таймеру.** Источник:
  контракт модулей, §6. Результат: данные читаются при открытии, после
  действий, по инвалидации и существующим SSE. Периодические таймеры
  удаляются. Отказы: функция без потока показывает снимок с явным
  обновлением либо получает минимальный поток upstream по Q3.

- **B22 — MCP обращается к FIRC только через ядро.** Источник: ответ 6.
  Результат: отдельный MCP-модуль не открывает сокет FIRC, не читает его
  файлы и не общается с FIRC-модулем напрямую. Отказы: без механизма ядра
  интеграция MCP не реализуется. Механизм — Q8.

- **B23 — Потребители получают только нужные срезы.** Источник:
  `internal/diagnostics/firc.go`, connections, fpclient, serverwizard.
  Результат: диагностика — состояние и счётчики; connections — имена групп
  по меткам; fpclient — используемые SOCKS-ссылки без секретов; серверный
  ingress — только конкретные туннели FIRC, без `firc:router`. Отказы:
  потребитель не сканирует файлы FIRC; недоступный туннель не заменяется
  direct.

- **B24 — Fail-closed групп остаётся внутри `fircd`.** Источник: upstream
  reject-маршруты, барьер `FORWARD`, reject-правила пула. Результат: Rust не
  вмешивается в правила и не ослабляет fail-closed. Отказы: модуль не снимает
  барьер в обход ядра.

- **B25 — SIGTERM и освобождение правил — разные операции.** Источник:
  upstream `prerm`, `--purge`; саморевью. Результат: остановка процесса не
  доказывает удаление правил: после stop барьер/reject-маршруты могут
  остаться. Перед другим движком или direct ядро требует подтверждённого
  освобождения трафика FIRC. Отказы: без подтверждения новый движок не
  активируется. Нужная минимальная операция upstream — Q5.

- **B26 — NDMS и туннели FIRC не переносятся в ядро.** Источник: ответ 3;
  upstream `interfaces/opkgtun.c`, `interfaces/keenetic_rci.c`. Результат:
  `fircd` сам читает RCI, создаёт/снимает `OpkgTun`, ведёт токен и сохраняет
  конфигурацию роутера; ядро AWGM эти объекты не ведёт. Отказы: модуль не
  удаляет интерфейсы FIRC через NDMS-API ядра.

- **B27 — Удаление Rust-модуля не удаляет FIRC.** Источник: ответ 4;
  standalone-требование. Результат: удаляются API/UI и служебные данные
  модуля, останавливается принадлежащий ему процесс, возвращается метка
  автозапуска по Q4; пакет, конфигурация и туннели остаются. Удаление пакета
  — отдельное действие пользователя, разрешённое только при неактивной FIRC;
  очистку делает `prerm`/`purge` FIRC. Отказы: без остановки и очистки пакет
  не удаляется.

- **B28 — После аварии очистка не зависит от штатного выхода.** Источник:
  `fircd --purge`, очистка при старте. Результат: после SIGKILL правила
  могут остаться; следующий запуск или штатная очистка пакета приводят
  систему к согласованному состоянию. Отказы: если модуль не может очистить
  правила, ядро не активирует другой движок. Способ очистки без живого
  модуля — Q5.

- **B29 — Быстрый тракт FIRC не меняется.** Источник: upstream замеры;
  `rust/AGENTS.md`. Результат: используется тот же бинарь и оптимизации;
  Rust не стоит на DNS, пакетах, правилах и туннелях. Накладные расходы
  модуля, старта, остановки и флеша измеряются отдельно для AArch64, MIPS и
  MIPSEL. Отказы: перенос логики движка в Rust или ухудшение сверх
  согласованных порогов блокирует выпуск. Пороги — Q10.

- **B30 — Конфигурация FIRC входит в общий бэкап AWGM.** Источник: ответ 4;
  `internal/backup`. Результат: в архив входят `firc.conf`, `groups.yaml`,
  `tunnels.yaml`, `v6-pool-prefix` и `auth_secret` из `/opt/etc/firc`;
  кэши, `hwid`, RCI-токен, `opkgtun`-состояние, `/tmp/firc` и метка S99 не
  входят. Экспорт выполняется при остановленном `fircd` и без одновременных
  изменений; секреты сохраняются только внутри защищённого архива и не
  логируются. Восстановление идёт только при остановленной FIRC, в допустимый
  набор файлов и с откатом/остановкой службы при ошибке. Отказы: нельзя
  остановить FIRC или записать файл — бэкап/восстановление завершаются
  ошибкой без запуска службы поверх частично заменённых данных. Точка
  интеграции с ядром — Q7.

- **B31 — Пакетные операции согласованы с супервизором и S99.** Источник:
  `pkgops.go`, upstream `postinst`/`prerm`/S99. Результат: перед установкой
  и обновлением ставится существующая метка `/opt/etc/firc/disabled`, дочерний
  `fircd` штатно останавливается, затем вызывается `opkg`; `postinst` и S99
  не поднимают второй демон. После успеха модуль запускает существующий
  бинарь, если FIRC должен работать. Отказы: сбой `opkg` не оставляет
  запущенную смесь версий; ранее работавшая FIRC восстанавливается или
  переводится в явно наблюдаемое состояние ошибки; метка не теряется.

- **B32 — Двойной запуск исключён, внешний экземпляр учитывается.**
  Источник: upstream instance lock, S99 `disabled`. Результат: при владении
  модулем метка S99 остаётся, поэтому загрузка и `postinst` не запускают
  демон. Уже работающий standalone-`fircd` обнаруживается; при активации
  FIRC модуль останавливает его существующим способом, убеждается в
  отсутствии процесса и только затем запускает дочерний экземпляр. Отказы:
  внешний экземпляр не остановился — второй не запускается; без активации
  FIRC модуль чужой процесс не трогает.

- **B33 — Изменяющие операции модуля последовательны.** Источник:
  `internal/fircpkg/engine.go`, `pkgops.go`. Результат: установка, обновление,
  удаление, запуск, остановка и перезапуск не выполняются одновременно;
  вторая операция получает 409 и ничего не меняет. Чтения статуса доступны.
  Отказы: обрыв HTTP-клиента не отменяет уже начатую системную операцию.

- **B34 — Локальный разбор пакета и метаданных не имеет побочных эффектов.**
  Источник: `internal/fircpkg/pkgops.go`, `pkgops_test.go`. Результат: модуль
  читает версию из `control.tar.gz/control` локального `.ipk`, разбирает
  записи `opkg info` и выбирает самую новую запись с `Filename`, проверяет
  локальный файл потоковым SHA-256 и необязательным размером. Вложенный
  `control` и `control.tar.gz` читаются не более 1 MiB каждый; внешний
  `data.tar.gz` не распаковывается, но байты tar до `control.tar.gz`
  пропускаются потоково (реальная раскладка Entware: `data.tar.gz` идёт
  раньше). Суммарный распакованный поток ограничен 8 MiB для внешнего
  архива и 4 MiB для вложенного `control.tar.gz`, включая пропущенные
  данные до целевого члена. Сырые tar-заголовки, включая расширенные,
  ограничены 1024; один расширенный заголовок — 8 KiB; GNU longname и PAX
  `path` поддерживаются в этих пределах, PAX `size`, глобальный PAX и
  разреженные члены отклоняются. Целевой член должен быть обычным файлом;
  обрезанная запись, неверная контрольная сумма заголовка и некорректный
  PAX — ошибка архива. Отказы: ошибка I/O, отсутствие члена архива,
  превышение лимита, повреждённый gzip/tar, отсутствие `Version`, неверный
  формат SHA-256, несовпадение размера или хеша возвращаются разными
  ошибками без изменения файлов. Размер отсутствует только как `None`;
  отрицательный `Size` из Go также даёт `None`.
  Чтение фидов, построение URL, `DownloadCandidate`, вызовы `opkg`, сеть и
  загрузка не входят в B34. Намеренные отличия от Go: число tar-заголовков
  и распакованный объём ограничены; нечисловой `Size` — ошибка разбора;
  неверный формат SHA-256 отклоняется отдельной ошибкой до чтения файла;
  файл проверяется потоково, без чтения целиком в память; размер представлен
  только `Option`.

- **B35 — Библиотечный слой владеет дочерним `fircd`.** Источник:
  `internal/fircpkg/daemon.go`; upstream `main.c`, PR firc #89 и #90. Результат:
  запуск разрешён только для установленного пакета версии не ниже 0.9.3 по
  метаданным пакета; сам бинарь не опрашивается. 0.9.3 должен содержать и
  `disabled` (#89), и readiness-FD (#90); пока релиз не выпущен, включая
  сборочные `0.9.3~git…`, production-запуск закрыт. Запускается существующий
  foreground-бинарь с `--config`, `--output-floor error` и `--ready-fd <fd>`;
  stdin, stdout и stderr — `/dev/null`, поэтому вывод не занимает память, не
  логируется и не используется как признак жизни или готовности; готовность
  по сокету или логам не определяется. Readiness-FD — отдельный pipe: в
  дочернем процессе write-end переносится на fd 3 (>= 3), CLOEXEC снимается
  только с него перед exec, в родителе остаётся read-end; write-end
  закрывается сразу после spawn, read-end — после исхода ожидания или в `Drop`. Новая сессия и группа
  процессов не создаются. `spawn` подтверждает только запуск.
  `wait_ready(deadline)` потребляет владение и событийно ждёт готовность через
  `poll(2)` с оставшимся сроком (EINTR пересчитывается, без таймерного
  опроса): сообщение читается до EOF в пределах срока; ровно один байт `'1'`
  до EOF — готовность и возврат владения, повторный `wait_ready` после неё
  безопасен и сразу возвращает владение; иной байт или лишние байты после
  `'1'` до EOF — ошибка протокола; EOF без байта — `ExitedBeforeReady`, если
  процесс уже перехвачен, иначе `Closed`; отсутствие EOF после `'1'` до срока
  или истёкший срок — `Timeout`; ошибка poll/read — `Io`. При любом неуспехе
  readiness-FD закрывается, процессу best-effort посылается SIGTERM только `fircd`,
  выполняются неблокирующие проверки `try_wait` (до и после SIGTERM), а не
  завершившийся процесс перехватывается временным фоновым reaper; `wait_ready`
  не ждёт teardown и не блокируется на процессе, игнорирующем SIGTERM. Бесконечное ожидание в штатном пути
  недопустимо; групповое добивание после бюджета ядра остаётся супервизору.
  После успешного `wait_ready` владелец обязан завершить владение через
  `wait` или `shutdown`: они потребляют значение, дожидаются процесса и
  перехватывают его; `terminate` только посылает SIGTERM. `Drop` не ждёт:
  неблокирующе проверяет уже завершившийся процесс, живому посылает SIGTERM
  best-effort и передаёт перехват временному потоку; статус выхода при этом
  теряется. Если поток создать не удалось, перехват не гарантируется. Закрытие
  stdout не считается завершением. Отказы: несовместимая версия или неготовый
  пакет отклоняются до spawn; ошибка запуска, ранний выход, сигнал и exit
  status различаются. Метка `disabled` в этом слое не создаётся и не
  проверяется, групповое завершение остаётся последующему этапу; последняя
  безопасная диагностика в этом слое не собирается.

## Старт, остановка, удаление

- **Старт модуля.** Прочитать служебный файл, открыть сокет, дождаться
  `connected` ядра, определить состояние пакета и наличие внешнего `fircd`.
  Модуль доступен без установленного FIRC. При разрешении ядра и готовом
  пакете обеспечить единственный экземпляр: остановить внешний, если он
  есть, выставить метку S99, запустить `/opt/sbin/fircd` как дочерний процесс.
  S99firc не используется как штатный супервизор.
- **Остановка модуля.** Остановить принадлежащий модулю процесс, дождаться
  завершения; ядро по сроку убивает всю группу. Метка S99, пакет,
  конфигурация и NDMS-данные FIRC не удаляются; правила не считаются
  освобождёнными.
- **Удаление модуля.** Удалить сокет и служебный файл, остановить процесс,
  вернуть метку автозапуска, чтобы standalone мог снова работать по S99.
  Пакет, конфигурация и туннели остаются.
- **Коды выхода.** 78 — битый/более новый файл модуля или обязательная
  настройка запуска невозможна; отсутствие пакета FIRC — не 78. 69 — не
  используется. 75 — потеряно ядро. 0 — штатная остановка. Иное падение до
  `ready` — `failed`; после `ready` — один немедленный перезапуск ядром.

## Данные

- Файл модуля: `AWGM_DATA_FILE`, 0600, `schema: 1`; только служебные данные
  AWGM: прежнее состояние метки S99 и минимальные настройки модуля, если они
  появятся по принятому Q4. Конфигурации FIRC и секретов нет.
- `owned`: дочерний процесс, метка S99 и её прежнее состояние. Объекты NDMS
  FIRC модулю не принадлежат.
- Только в памяти: состояние пакета/операции, дочерний процесс, подключения
  UI, активные потоки.
- Секреты FIRC находятся в файлах демона и общем бэкапе; модуль их не хранит
  и не логирует.

## API и события

- Собственные ручки модуля: статус интеграции; операции пакета
  `install/upgrade/uninstall/check`; действия процесса, разрешённые ядром.
  Выбор и активация движка — API ядра по Q1.
- Доменный API FIRC — существующие маршруты `/api/v1/...` через
  `/api/m/firc/v1/...`. Модуль не переписывает семантику групп, правил,
  списков, туннелей, DNS, статистики и захвата. `public` путей нет; доступ
  только через сессию панели и ядро.
- Разрешённые семейства: `/groups*`, `/tunnels*`, `/system/settings`,
  `/system/dnsproxy`, `/system/hosts`, `/system/pool`, `/system/policies`,
  `/system/resolvers`, `/system/netfilter`, `/system/autolist*`,
  `/system/dnsstats`, `/system/capture`, `/system/interfaces`,
  `/system/config/save`, `/system/events*`; потоковые — существующие SSE
  синхронизации. Запрещены `/auth*`, `/system/restart`, `/system/update*`,
  `/system/hooks/*`: аутентификация принадлежит ядру, перезапуск и
  самообновление — владельцу процесса, внутренние хуки не вызываются из
  панели.
- Успешные ответы и доменные ошибки существующего API для `/v1/*`
  сохраняются, чтобы работал штатный интерфейс FIRC; ошибки самого прокси
  возвращаются в формате AWGM с кодом `firc.*`. Допустимость передачи
  секретных ответов через аутентифицированный прокси и объём минимальной
  редакции — Q2.
- Предлагаемые `resources`: `firc.status` — пакет, процесс, доступность;
  `firc.data` — изменения данных/состояния FIRC. `streams`: `firc.sync` —
  мост существующего SSE синхронизации. Публикация только при зрителе.
- Инвалидация `firc.data` публикуется после любой операции, которая могла
  изменить данные FIRC, включая ошибку после отправки запроса и
  неопределённый исход; при отказе до отправки — не публикуется.

## Что нужно от ядра

- Арбитраж и способ активации/деактивации FIRC (Q1). Модуль не получает прав
  на sing-box и NDMS.
- Разрешение управлять процессом внешнего `/opt/sbin/fircd` из
  `opkg`-пакета и выполнять пакетные операции (исключения контракта).
- Механизм доступа MCP-модуля к операциям FIRC (Q8).
- Точка интеграции бэкапа с внешними файлами FIRC (Q7).
- Никаких новых NDMS-прав, хранилища конфигурации FIRC, managed-протокола
  `fircd`, динамической нумерации `OpkgTun` и защитных барьеров не требуется,
  пока необходимость не доказана Q5.

## Отбрасывается (совместимость, legacy)

- Managed-профиль `fircd`, снимки конфигурации, NDMS-адаптер, передача
  конфигурации/кэшей в Rust — отклонены ответами сопровождающего 1–4.
- Повторная реализация групп, правил, туннелей, DNS, списков и статистики.
- Прямая правка `firc.conf`, если нужное действие доступно через API
  демона или существующий механизм (Q9).
- `.awgm-conflict`, разрешение стартового конфликта эвристиками, молчаливое
  принятие чужого демона и нормализация старых значений движка.
- `/proc`-скан, TTL отсутствия процесса, опрос сокета по таймеру, прореживание
  прогресса по времени.
- Совместимость `firc:router → direct`, переносы маршрутов 2.x и очистка
  «при удалении панели».
- Самостоятельное использование `tunvless` вне FIRC — отдельное направление,
  в объём миграции не входит.

## Спорные места

- **Q1 — Механизм арбитража движка.** Где: `internal/fircpkg/engine.go`,
  `cmd/awg-manager/wiring_firc.go`; в `MODULES.md` права на управление
  движком нет. Чем грозит: модуль не может сам останавливать sing-box и
  читать выбор движка. Варианты: (а) модуль управляет sing-box — последствие:
  межмодульная гонка и нарушение контракта; (б) ядро владеет выбором и
  вызывает типизированную активацию/деактивацию FIRC — последствие: нужна
  согласованная точка API ядра, зато один владелец; (в) привязывать запуск
  модуля к выбору движка — последствие: нельзя управлять пакетом и FIRC без
  активного движка. Рекомендация: (б). Решение: — .

- **Q2 — Минимальная адаптация прокси к контракту.** Где:
  `internal/api/fircpkg_handler.go`, upstream `docs/swagger.yaml`, контракт
  модулей §0/§8. Чем грозит: прямой прокси возвращает секреты и ошибки в
  форме демона. Варианты: (а) сохранить успешные и доменные ответы, явно
  оговорив исключение для секретных ручек, а ошибки прокси отдавать в формате
  AWGM; (б) оставить форму успеха, но добавить минимальный opt-in redaction
  upstream для списков и журнала и secret-preserving запись; (в) построить
  полную типизированную копию API в Rust — последствие: дублирование
  функциональности. Рекомендация: (а), если сопровождающий принимает
  исключение по секретам; иначе (б). Решение: — .

- **Q3 — События без периодического опроса.** Где: текущий
  `frontend/src/lib/firc-ui`, upstream SSE синхронизации. Чем грозит:
  периодический опрос запрещён, общего потока изменений нет; самостоятельный
  WebUI может менять состояние в обход модуля. Варианты: (а) использовать
  существующий SSE и инвалидации действий, а остальные экраны обновлять
  снимком при открытии/действии — последствие: меньше «живости», без нового
  кода upstream; (б) добавить минимальный поток уведомлений `fircd` —
  последствие: изменение upstream и протокола; (в) разрешить опрос — не
  соответствует правилам. Рекомендация: начать с (а), (б) только для
  доказанно необходимых экранов. Решение: — .

- **Q4 — Владение процессом и переходы standalone.** Где: upstream `main.c`,
  `S99firc`, контракт модулей §4. Чем грозит: без события готовности
  придётся опрашивать сокет; teardown туннелей допускает до 5 с; внешний
  экземпляр и удаление модуля могут оставить неверную метку S99. Варианты:
  (а) событийное наблюдение за сокетом, takeover через остановку внешнего
  процесса, хук удаления/возврат метки в ядре — последствие: немного работы
  ядра для uninstall; (б) минимальный сигнал готовности и uninstall-хук
  upstream/ядра — последствие: изменение контракта; (в) оставить S99 —
  противоречит ответу 2. Рекомендация: (а) плюс (б) только для готовности,
  если событийного способа недостаточно. Решение: — .

- **Q5 — Освобождение трафика и очистка после аварии.** Где: upstream
  `prerm`, `--purge`, `netfilter/cleaner.c`. Чем грозит: stop оставляет
  барьер/reject-маршруты; `--purge` дополнительно удаляет RCI-токен и
  OpkgTun-записи, что слишком широко для переключения движка. Варианты:
  (а) всегда использовать `--purge` — последствие: теряются NDMS-объекты
  FIRC при обычном переключении; (б) минимальная команда upstream «снять
  трафик, сохранить конфигурацию и NDMS» — последствие: узкое изменение
  control plane; (в) новый барьер ядра — последствие: перепроектирование
  ядра без доказанной необходимости. Рекомендация: (б) после подтверждения
  на роутере. Решение: — .

- **Q6 — Пакетная сеть и проверка (закрыт частично).** Где:
  `internal/fircpkg/pkgops.go`, `internal/updater`, `MODULES.md` §8.
  Решено: пакет загружается через `awgm-fetch`; отдельный сетевой загрузчик
  внутри Rust-модуля и старый `wget` fallback не переносятся. Открыто:
  семантика обновления индексов `opkg` и получения зависимостей пакета.
  Решение по открытой части: — .

- **Q7 — Бэкап внешних файлов.** Где: `internal/backup/backup.go`,
  `internal/api/backup.go`. Чем грозит: backup ядра умеет только каталог
  данных AWGM и не знает внешние файлы FIRC. Варианты: (а) модуль объявляет
  ядру пути и участвует в quiesce, ядро читает/пишет файлы — последствие:
  владение конфигурацией остаётся у демона, нужна точка расширения backup;
  (б) модуль сам отдаёт tar-фрагмент и принимает восстановление — последствие:
  модуль временно читает/пишет файлы FIRC; (в) жёстко зашить пути в ядре —
  последствие: ядро знает детали FIRC. Рекомендация: (а). Решение: — .

- **Q8 — Доступ отдельного MCP-модуля через ядро.** Где:
  `internal/mcp`, `MODULES.md` §0. Чем грозит: прямого канала модуль ↔
  модуль нет; MCP не должен открывать сокет `fircd` или файлы. Варианты:
  (а) общий типизированный вызов операций модуля через ядро с проверкой права
  вызывающего — последствие: инфраструктура ядра; (б) разрешить позднее
  прямой доступ MCP к FIRC-модулю — последствие: отдельная модель доверия;
  (в) встроить FIRC-инструменты в ядро — противоречит отдельному MCP-
  модулю. Рекомендация: (а). Решение: — .

- **Q9 — Отключение self-update и self-restart (решено).** Где: upstream
  `paths.h`, `util/disabled_flag.c`, `main.c`, `settings_api.c`. Решение:
  новый launch-флаг не вводится. Существующая метка `/opt/etc/firc/disabled`
  проверяется один раз при старте через `stat` (семантика shell `-e`;
  ошибка `stat`, кроме `ENOENT`, тоже считается наличием метки): при наличии
  метки updater, его worker и таймер не создаются, а
  `/api/v1/system/restart` отвечает 403 до побочных эффектов одинаково для
  Unix API и TCP WebUI. Создание или удаление метки во время работы не меняет
  решение до следующего запуска; без метки поведение standalone прежнее.
  Реализовано в PR firc #89.

- **Q10 — Приёмочные пороги производительности.** Где: `rust/AGENTS.md`,
  upstream замеры. Чем грозит: без измеримых критериев регресс на MIPS/
  MIPSEL/AArch64 останется незамеченным. Варианты: (а) относительные пороги
  к standalone того же коммита на том же роутере плюс пределы RSS/CPU/флеша
  модуля — последствие: нужны стенды трёх архитектур; (б) абсолютные числа
  из одного роутера — последствие: неприменимы к другим моделям.
  Рекомендация: (а). Решение: — .

## Учёт Go-тестов

Обозначения: **B…** — поведение модуля; **ядро** — тест переезжает в контракт
ядра; **proxy** — проверка прокси/существующего API; **MCP** — тест отдельного
MCP-модуля; **не нужен** — удалённая совместимость/подмена владения.

### `internal/fircpkg/client_test.go`

| Go-тест | Итог |
|---|---|
| `TestClient_Groups_MarkAndLive` | proxy: B15 |
| `TestClient_TunnelsAndState` | B15; секреты Q2 |
| `TestClient_HTTPErrorIsError` | proxy: B15/Q2 |
| `TestClient_TimeoutIsError` | B10, B15 |
| `TestClient_DaemonDownIsError` | B9, B15 |
| `TestClient_GroupsWithRules` | B15 |
| `TestClient_GroupDefaultsWhenFieldsAreAbsent` | B15: семантику сохраняет `fircd` |
| `TestClient_ResponseTooLargeIsItsOwnError` | B15/Q2 |
| `TestClient_Events` | B15, B17 |
| `TestClient_TunnelsCarrySourcesWithoutAddresses` | B15, B17/Q2 |
| `TestClient_WritesSendWhatTheInterfaceSends` | B15: существующий API |
| `TestClient_WritesRefuseMalformedIDs` | B15: проверяет демон |
| `TestClient_WriteRefusalIsAStatusError` | B15/Q2 |
| `TestClient_CreateGroupReturnsID` | B15 |
| `TestClient_CreateGroupErrorCarriesDaemonText` | B15/Q2 |
| `TestClient_Interfaces` | B15 |
| `TestClient_GroupWritesPaths` | B15 |
| `TestClient_AddGroupRuleNoSaveRefusalText` | B15/Q2 |

### `internal/fircpkg/daemon_test.go`

| Go-тест | Итог |
|---|---|
| `TestInitDaemon_AutostartIsFlagFile` | B32 |
| `TestInitDaemon_SetAutostartCreatesDirAndIsAtomic` | B31, B32 |
| `TestInitDaemon_StartRemovesFlagFirstAndRestoresOnFailure` | B31, B32 |
| `TestInitDaemon_StartFailureWithoutFlagLeavesNoFlag` | B31 |
| `TestInitDaemon_RunningBySocketOrPid` | B5, B32; без `/proc`-скана, внешний экземпляр — Q4 |
| `TestInitDaemon_NoProcessCachedUntilStartStop` | не нужен: TTL-кэш запрещён, B12 |
| `TestInitDaemon_FlagUnreadableMeansDisabled` | B32 |
| `TestInitDaemon_Stop` | B5, B6, B25: S99 заменён дочерним процессом |
| `TestInitDaemon_StartRestoresFlagWhenRemovalFails` | B31 |

### `internal/fircpkg/state_test.go`

| Go-тест | Итог |
|---|---|
| `TestDetect_Absent` | B4, B9 |
| `TestDetect_Ready` | B4 |
| `TestDetect_UnsupportedOlder` | B4 |
| `TestDetect_UnsupportedBinaryWithoutPackage` | B3, B4 |
| `TestDetect_UnreadableInfoDirIsError` | B4 |
| `TestSupported` | B4 |
| `TestMinVersion_Pinned` | B4 |

### `internal/fircpkg/engine_test.go` и `contract/contract.go`

| Go-тест | Итог |
|---|---|
| `TestContract_NewEngine/EnableRefusedWhileSingboxBusy` | ядро + B7 |
| `TestContract_NewEngine/EnableStartsParksCommits` | ядро + B7 |
| `TestContract_NewEngine/EnableFailureRollsBack` | ядро + Q1 |
| `TestContract_NewEngine/EnableFailureKeepsAlreadyEnabled` | ядро + B11 |
| `TestContract_NewEngine/DisableStopsAndReleases` | ядро + B8 |
| `TestContract_NewEngine/DisableWhenNotEnabledLeavesSingbox` | ядро + B8 |
| `TestContract_NewEngine/CrashedDaemonStaysEnabled` | ядро + B11 |
| `TestContract_NewEngine/RestartRefusedWhenNotEnabled` | ядро + B7 |
| `TestContract_NewEngine/RestartRestartsEnabled` | ядро + B10 |
| `TestContract_NewEngine/StartupEnabledParksAndStarts` | ядро + B7 |
| `TestContract_NewEngine/StartupEnabledButStoppedBecomesOff` | не нужен: legacy-эвристика |
| `TestContract_NewEngine/StartupOffLeavesDaemonAlone` | B7 |
| `TestEnable_NotReadyRefused` | B9 |
| `TestDisable_AllowedInUnsupported` | B8, B25 |
| `TestStartup_RunningFircAndBusySingboxIsConflict` | ядро + B32 |
| `TestStartup_StoppedWithoutFlagIsOffWhenSingboxBusy` | не нужен: метка как выбор движка |
| `TestStartup_UnresolvedConflictSurvivesReboot` | не нужен: `.awgm-conflict` удалён |
| `TestStartup_ConflictMarkNotRewritten` | не нужен |
| `TestStartup_RunningFircFreeSingboxIsAdopted` | ядро + B32: takeover внешнего экземпляра |
| `TestResolve_KeepFirc` | не нужен: конфликт решает ядро/Q1 |
| `TestResolve_KeepSingboxStopsAndSetsFlag` | не нужен |
| `TestResolve_WithoutConflictRefused` | не нужен |
| `TestResolve_KeepFircStartsStoppedDaemon` | не нужен |
| `TestEnable_WhileLockedIsBusy` | B33 |
| `TestStartup_OffSetsFlag` | B32 |
| `TestStartup_OffKeepsExistingFlag` | B32 |
| `TestEnable_LegacyMihomoEngineAccepted` | не нужен: legacy-значение |
| `TestEnable_RollbackFailureStaysEnabledAndReparks` | ядро + Q1 |
| `TestStartup_AbsentWhileSelectedFallsBackToSingbox` | ядро |
| `TestDisable_ForeignDaemonKeepsSingboxBlocked` | B32 + ядро |
| `TestDisable_StrayDaemonWhileSingboxSelected` | B32 |

### `internal/fircpkg/pkgops_test.go`

| Go-тест | Итог |
|---|---|
| `TestInstall_SetsFlagBeforeOpkg` | B31, B32 |
| `TestInstall_FreshTurnsWebUIOffBeforeFirstStart` | не нужен: прямая правка конфигурации/Q3 |
| `TestInstall_KeepsExistingConf` | B2, B31 |
| `TestInstall_UpdateFailureDoesNotAbort` | B4, B31 |
| `TestInstall_InstallFailureCarriesUpdateError` | B4, B31 |
| `TestInstall_EngineOffLeavesFlagAndDaemonDown` | B31, B32 |
| `TestInstall_VersionBelowMinReportsUnsupportedAndStaysDown` | B4, B31 |
| `TestUpgrade_SyncsFlagToEngineStateFirst` | B31, B32 |
| `TestUpgrade_UnsupportedRunningAcceptedWhenSingboxFree` | ядро + B32 |
| `TestUpgrade_UnsupportedRunningConflictWhenSingboxBusy` | ядро + B32 |
| `TestUpgrade_UnsupportedStoppedStaysDown` | B31 |
| `TestUpgrade_NothingNewerLeavesDaemonAlone` | B4, B31 |
| `TestUpgrade_StillUnsupportedRunningKeepsRunning` | B4, B31 |
| `TestInstall_UnreadableTunnelsYAML` | не нужен: проверку делает пакет/демон |
| `TestInstall_RefusedOverOldFormat` | не нужен: миграции 2.x исключены |
| `TestUninstall_RefusedWhileEnabled` | B27, B33 |
| `TestUninstall_RefusedWhenEngineUnknown` | ядро + B27 |
| `TestUninstall_KeepsConfigs` | B27 |
| `TestOps_FailureAndRefusalLogged` | B17, B33 |
| `TestOps_RefusedInWrongState` | B4, B33 |
| `TestOps_SecondOpIsBusy` | B33 |
| `TestOps_OnFinishedCalledOnErrorToo` | B18, B33 |
| `TestOpkgAvailable` | частично: локальный выбор записи — B34; запуск `opkg info` — Q6/PR-7 |
| `TestOpkgDownload_PrimaryNoVersion` | частично: отсутствие Version — B34; загрузка и удаление файла — Q6/PR-7 |
| `TestOpkgDownload_Primary` | частично: IPKVersion — B34; `opkg download` — Q6/PR-7 |
| `TestOpkgDownload_FallbackByFilename` | не перенесён: фиды и URL отложены; пакет загружается через `awgm-fetch`, fallback не нужен |
| `TestOpkgDownload_FallbackChecksSum` | частично: локальная проверка SHA-256/размера — B34; `wget` и перебор фидов не переносятся |
| `TestOpkgDownload_NotInFeeds` | частично: отсутствие подходящей записи — B34; загрузка по фидам — Q6/PR-7 |
| `TestOpkgDownload_FallbackRejectsPathInFilename` | не перенесён: имя из фида и его проверка относятся к отложенному fallback |
| `TestManager_ProgressPublishThrottled` | не нужен: время-зависимое прореживание запрещено; B18/B20 |

### `internal/fircpkg/webui_test.go`

| Go-тест | Итог |
|---|---|
| `TestSetWebUIEnabled_ChangesOnlyThatLine` | не нужен: модуль не правит `firc.conf` |
| `TestSetWebUIEnabled_KeepsTrailingComment` | не нужен |
| `TestSetWebUIEnabled_AddsKeyWhenAbsent` | не нужен |
| `TestSetWebUIEnabled_MalformedConfIsError` | не нужен |
| `TestWebUIEnabled_Defaults` | не нужен: WebUI — Q3 |
| `TestSetWebUI_StopsEditsStartsOnlyIfWasRunning` | не нужен |
| `TestSetWebUI_EditFailureStillRestarts` | не нужен |
| `TestClip_KeepsValidUTF8` | B17: безопасная обрезка без секретов |
| `TestSetWebUI_RefusedUnlessReadyOrBusy` | не нужен |

### `internal/api/fircpkg_handler_test.go`

| Go-тест | Итог |
|---|---|
| `TestStatus_ShapePerState` | B4, B9, B15/ядро Q1 |
| `TestControl_StartRefusedWhileSingboxBusy` | ядро + B7 |
| `TestControl_NotReady` | B7, B9 |
| `TestControl_KeepFircAndKeepSingbox` | не нужен: конфликт решает ядро |
| `TestControl_StartSurvivesDroppedRequest` | B33 |
| `TestControl_PublishesInvalidation` | B18, B19 |
| `TestPackageOps_UninstallRefusedWhileSelected` | B27, B33 |
| `TestV1Proxy_ClosedUnlessReady` | B16, Q2 |
| `TestV1Proxy_PassesBodyAndStatusUntouched` | B15, Q2 |
| `TestV1Proxy_StripsPanelCookie` | B16 |
| `TestV1Proxy_StreamsChunks` | B20 |
| `TestV1Proxy_MutationPublishesInvalidation` | B18, B19 |
| `TestV1Proxy_RejectsPathTraversal` | B16 |
| `TestWebUI_Put` | не нужен/Q3 |
| `TestWebUI_PutSurvivesDroppedRequest` | не нужен/Q3 |
| `TestCheck_UpdateAvailableOnlyWhenNewer` | B4, Q6 |

### `cmd/awg-manager/wiring_fircpkg_test.go` и lifecycle

| Go-тест | Итог |
|---|---|
| `TestStartFircInBackground_DoesNotBlockAndEndsWithShutdown` | B9, Q4 |
| `TestMarkFircWebUIOff_WritesSettings` | не нужен |
| `TestFircReadyReader_EmptyOutsideReady` | B16 |
| `TestRemoveFircMigrationLeftovers` | не нужен: legacy 2.x |
| `TestFircLifecycle_StartRefusedWhileSingboxRuns` | ядро + B7 |
| `TestFircLifecycle_StartRefusedWhileSingboxWouldAutostart` | ядро |
| `TestFircLifecycle_StartHoldsSingboxAcrossRestart` | ядро + B7 |
| `TestFircLifecycle_StopLeavesSingboxStoppedUntilUserStartsIt` | ядро + B8 |
| `TestFircLifecycle_FailedStartLeavesEverythingOff` | заменяется ядром по Q1/Q5: без тихого direct |
| `TestFircStartup_SelectedButStoppedBecomesOff` | не нужен: legacy-выбор |
| `TestFircStartup_ReleasesStaleSingboxBlock` | ядро |
| `TestFircLifecycle_StopHoldsRouterOnlySingbox` | ядро + B8 |
| `TestFircStartup_SelectedButStoppedStopsStandbySingbox` | не нужен: legacy |
| `TestFircStartup_SelectedAndEnabledStopsStandbySingbox` | ядро + B7 |
| `TestFircEngineLifecycle_StopEngineSerializesWithInflightColdStart` | ядро |
| `TestFircEngineLifecycle_Proxy0AndConfigsPreservedAcrossFircStartAndRestart` | ядро + B1 |

### Связанные тесты вне `internal/fircpkg`

| Файл и тесты | Итог |
|---|---|
| `internal/singbox/router/external_engine_test.go`: `TestExternalEngine_Park_AllModes`, `TestExternalEngine_GuardsAllReconcileSyncAndMutationPathsWhileFircActive`, `TestExternalEngine_ConcurrentReconcileAndPark_Race` | ядро; парковка должна учитывать Q1/Q5 |
| `internal/api/singbox_router_test.go::TestRouterSwitchMode_RefusedWhileFircEnabled` | ядро + B7 |
| `internal/serverwizard/egress/adapter_test.go`: `TestAdapter_ListOptions`, `TestAdapter_Resolve`, `TestAdapter_FircTunnelsListAndResolve`; `internal/serverwizard/acceptance_test.go::TestWizardAcceptance_FircFailClosedReadiness`, `TestEgressResolutionAndApplication` | B23: только конкретные туннели, `firc:router` отклоняется, недоступный — отказ |
| `internal/server/server_routes_firc_egress_test.go`: `TestServerListFircEgressTunnels`, `TestServerListFircEgressTunnels_ReaderErrorIsEmpty`; `internal/server/firc_routes_test.go::TestRegisterSingboxRoutes_FircPkgHandler` | B15, B23; старые пути `/api/firc/*` заменяются |
| `internal/connections/firc_groups_test.go::TestList_FircGroupFromMark` | B23 + инвалидация B18 |
| `internal/fpclient/manager_test.go::TestReconcileReferenced` в FIRC-части | B23: ссылки через API/события, без чтения YAML |
| `internal/diagnostics/firc_test.go`: `TestCollectFirc_MergesBriefAndCounts`, `TestCollectFirc_Unavailable`, `TestCollectFirc_PackageState`, `TestCollectFirc_NilDep`, `TestAnonymize_FircGroupHostname` | B23, B17 |
| `internal/mcp/localdeps/firc_test.go` (32 теста), `internal/mcp/tools_firc_reads_test.go` (18), `internal/mcp/tools_firc_rules_test.go` (10), `tools_firc_test.go`, `compact_test.go`, `server_test.go`, `tools_explain_test.go`, `tools_singbox_observe_test.go` в FIRC-части | MCP: переносятся в отдельный MCP-модуль; доступ через ядро, B22/Q8 |
| `cmd/awg-manager/cleanup_firc_test.go` (8 тестов) | не нужны: удаление панели/legacy WebUI |
| `internal/api/routesmigrate_test.go`, `internal/routesmigrate/*_test.go` в FIRC-части | не нужны: миграции 2.x |
| `internal/sys/opkg/install_test.go`, `internal/updater/checker_test.go` в FIRC-части | B4/B31/Q6; не дублировать `opkg` |
| `internal/storage/settings_test.go`, `internal/storage/patch_test.go` в старых полях FIRC | не нужны: старые поля движка/WebUI |
| `internal/vlessserver/service_test.go::TestService_RouterOutboundModeBecomesDirect`, `internal/serveringress/reset_test.go::TestTopologyForXrayConfig_RouterIsDirect`, `internal/api/vless_reality_test.go` в части `firc:router` | не нужны: никакого `firc:router → direct`; свежая конфигурация отклоняется, B23 |
| `internal/backup/*_test.go` | расширяются тестами B30: набор файлов, quiesce, секреты, откат |
