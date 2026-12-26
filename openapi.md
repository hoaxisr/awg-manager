# OpenAPI / Swagger: краткий гайд

Проект генерирует OpenAPI (Swagger) YAML из Go-аннотаций через `swag`.

## 1) Как аннотировать хендлеры

- Добавляй swagger-комментарии над именованными функциями/методами в `internal/api/*`.
- Типичный блок:
  - `@Summary`, `@Tags`
  - `@Accept` / `@Produce`
  - `@Param` (query/path/body)
  - `@Success` / `@Failure`
  - `@Security CookieAuth` для защищенных роутов
  - `@Router /path [method]`
- Глобальные метаданные API и схема cookie-безопасности находятся в `cmd/awg-manager/docs.go`.

Пример:

```go
// GetSystemInfo godoc
// @Summary      Системная информация
// @Tags         system
// @Produce      json
// @Security     CookieAuth
// @Success      200 {object} map[string]interface{}
// @Failure      500 {object} response.ErrorResponse
// @Router       /system/info [get]
func (h *SystemHandler) Info(w http.ResponseWriter, r *http.Request) {
	// handler logic
}
```

## 2) Где раздается YAML

- Runtime-эндпоинт: `GET /api/openapi.yaml`
- Регистрируется в `internal/server/server.go`.
- Файл вшивается из `internal/openapi/swagger.yaml` через `internal/openapi/embed.go`.

## 3) Где взять спеку

- Демон отдаёт её по `/api/openapi.yaml`; открыть можно в любом внешнем просмотрщике OpenAPI.

## 4) Как собрать/пересобрать OpenAPI YAML

Из корня репозитория:

```bash
go generate ./cmd/awg-manager
```

Команда запускает зафиксированную версию `swag` из `cmd/awg-manager/docs.go` и перезаписывает:

- `internal/openapi/swagger.yaml`

Запускай это перед коммитом, если менялись API-аннотации.

## 5) Фронт при разработке

Mock-сервера по спеке нет: фронт ходит в живое ядро 3.0, Vite проксирует туда весь `/api`.

```bash
cd frontend
VITE_CORE_TARGET=http://127.0.0.1:8090 npm run dev
```

Адрес можно записать в `frontend/.env` (образец — `.env.example`); без него прокси нет. Как поднять ядро без роутера — [`rust/MODULES.md`](rust/MODULES.md), §7.
