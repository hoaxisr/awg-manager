package api

import (
	"context"
	"errors"
	"net/http"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/routesmigrate"
)

// routesMigrationRunner — *routesmigrate.Runner.
type routesMigrationRunner interface {
	Pending() bool
	Preview(ctx context.Context) ([]routesmigrate.RuleResult, error)
	LastReport() (*routesmigrate.Report, error)
	Run(ctx context.Context) (routesmigrate.Report, error)
	Decline(ctx context.Context) (routesmigrate.Report, error)
}

// RoutesMigrationState — тело GET /api/routes-migration.
type RoutesMigrationState struct {
	Pending bool `json:"pending"`
	// FircBlocked — AWGM Route не запустится: работает или запустится sing-box.
	FircBlocked bool                       `json:"fircBlocked"`
	Rules       []routesmigrate.RuleResult `json:"rules"`
	Report      *routesmigrate.Report      `json:"report"`
}

// RoutesMigrationHandler — перенос правил NDMS (DNS- и IP-маршрутов) в группы
// firc: прогноз, перенос и отказ.
type RoutesMigrationHandler struct {
	runner      routesMigrationRunner
	fircReady   func(ctx context.Context) bool
	fircBlocked func(ctx context.Context) bool
	bus         *events.Bus
	log         *logging.ScopedLogger
}

// NewRoutesMigrationHandler: fircReady — пакет firc ready и демон работает;
// fircBlocked — запуск AWGM Route заблокирован sing-box.
func NewRoutesMigrationHandler(runner routesMigrationRunner, fircReady, fircBlocked func(ctx context.Context) bool) *RoutesMigrationHandler {
	return &RoutesMigrationHandler{runner: runner, fircReady: fircReady, fircBlocked: fircBlocked}
}

// SetEventBus подключает шину для подсказок инвалидации.
func (h *RoutesMigrationHandler) SetEventBus(bus *events.Bus) { h.bus = bus }

// SetLogger подключает журнал ошибок завершения переноса.
func (h *RoutesMigrationHandler) SetLogger(appLogger logging.AppLogger) {
	h.log = logging.NewScopedLogger(appLogger, logging.GroupRouting, logging.SubRoutingCatalog)
}

// RegisterRoutes регистрирует маршруты переноса.
func (h *RoutesMigrationHandler) RegisterRoutes(mux *http.ServeMux, auth func(http.HandlerFunc) http.HandlerFunc) {
	mux.HandleFunc("GET /api/routes-migration", auth(h.handleGet))
	mux.HandleFunc("POST /api/routes-migration/run", auth(h.handleRun))
	mux.HandleFunc("POST /api/routes-migration/decline", auth(h.handleDecline))
}

// @Summary Get NDMS routes migration state
// @Description Whether legacy NDMS DNS/IP routes await migration to firc groups, a per-rule forecast and the last report.
// @Tags routes-migration
// @Produce json
// @Security CookieAuth
// @Success 200 {object} APIEnvelope{data=RoutesMigrationState}
// @Failure 500 {object} APIErrorEnvelope
// @Router /routes-migration [get]
func (h *RoutesMigrationHandler) handleGet(w http.ResponseWriter, r *http.Request) {
	st := RoutesMigrationState{
		Pending:     h.runner.Pending(),
		FircBlocked: h.fircBlocked(r.Context()),
		Rules:       []routesmigrate.RuleResult{},
	}
	if st.Pending {
		rules, err := h.runner.Preview(r.Context())
		if err != nil {
			response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "ROUTES_MIGRATION_PREVIEW_FAILED")
			return
		}
		st.Rules = response.MustNotNil(rules)
	}
	rep, err := h.runner.LastReport()
	if err != nil {
		response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "ROUTES_MIGRATION_REPORT_FAILED")
		return
	}
	st.Report = rep
	response.Success(w, st)
}

// @Summary Migrate NDMS routes to firc groups
// @Description Moves every legacy NDMS DNS/IP route rule into a firc group and removes its NDMS objects. Rules that cannot be moved stay in NDMS; the report gives the reason. May take minutes (subscriptions are fetched).
// @Tags routes-migration
// @Produce json
// @Security CookieAuth
// @Success 200 {object} APIEnvelope{data=routesmigrate.Report}
// @Failure 409 {object} APIErrorEnvelope
// @Failure 500 {object} APIErrorEnvelope
// @Failure 503 {object} APIErrorEnvelope
// @Router /routes-migration/run [post]
func (h *RoutesMigrationHandler) handleRun(w http.ResponseWriter, r *http.Request) {
	if !h.fircReady(r.Context()) {
		response.ErrorWithStatus(w, http.StatusServiceUnavailable, "AWGM Route не запущен: перенос правил невозможен", "FIRC_NOT_RUNNING")
		return
	}
	// Run сам отвязан от отмены запроса: ушедший браузер перенос не обрывает.
	rep, err := h.runner.Run(r.Context())
	h.finish(w, "run", rep, err, events.ResourceRoutesMigration, events.ResourceFirc)
}

// @Summary Decline NDMS routes migration
// @Description Records the refusal: NDMS objects stay as they are, legacy rule files are kept as .bak copies.
// @Tags routes-migration
// @Produce json
// @Security CookieAuth
// @Success 200 {object} APIEnvelope{data=routesmigrate.Report}
// @Failure 409 {object} APIErrorEnvelope
// @Failure 500 {object} APIErrorEnvelope
// @Router /routes-migration/decline [post]
func (h *RoutesMigrationHandler) handleDecline(w http.ResponseWriter, r *http.Request) {
	rep, err := h.runner.Decline(r.Context())
	h.finish(w, "decline", rep, err, events.ResourceRoutesMigration)
}

// finish: ErrNotPending — 409; ошибка без отчёта — 500, ничего не изменено;
// отчёт с ошибкой завершения (флаг, файл отчёта) — 200: правила уже
// перенесены, ошибка уходит в журнал.
func (h *RoutesMigrationHandler) finish(w http.ResponseWriter, action string, rep routesmigrate.Report, err error, res ...events.Resource) {
	if errors.Is(err, routesmigrate.ErrNotPending) {
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "ROUTES_MIGRATION_NOT_PENDING")
		return
	}
	if err != nil && rep.Outcome == "" {
		response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "ROUTES_MIGRATION_FAILED")
		return
	}
	if err != nil {
		h.log.Warn(action, "routes-migration", err.Error())
	}
	for _, r := range res {
		h.bus.PublishInvalidated(r, "routes-migration-"+action)
	}
	response.Success(w, rep)
}
