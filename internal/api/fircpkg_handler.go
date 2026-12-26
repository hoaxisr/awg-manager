package api

import (
	"context"
	"encoding/json"
	"errors"
	"net"
	"net/http"
	"net/http/httputil"
	"path"
	"strings"
	"sync"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/fircmigrate"
	"github.com/hoaxisr/awg-manager/internal/fircpkg"
	"github.com/hoaxisr/awg-manager/internal/response"
)

// fircPkgDetector — состояние пакета firc на роутере.
type fircPkgDetector interface {
	Detect() (fircpkg.Info, error)
}

// fircPkgEngine — включение и выключение AWGM Route.
type fircPkgEngine interface {
	Enable(ctx context.Context) error
	Disable(ctx context.Context) error
	Restart(ctx context.Context) error
	Resolve(ctx context.Context, keep string) error
	Conflict() bool
	Selected(ctx context.Context) bool
}

// fircPkgManager — операции с пакетом firc и его веб-интерфейсом.
type fircPkgManager interface {
	StartInstall() error
	StartUpgrade() error
	StartUninstall() error
	Status() fircpkg.OpStatus
	SetWebUI(ctx context.Context, on bool) error
}

// fircPkgDaemon — работает ли демон.
type fircPkgDaemon interface {
	Running(ctx context.Context) bool
}

// fircPkgMigration — переезд с прежнего рантайма: журнал и план — Runner,
// «Повторить» и «идёт шаг» — Auto.
type fircPkgMigration interface {
	Journal() fircmigrate.Journal
	PlanCached() (fircmigrate.Report, error)
	Unfinished() bool
	Dismiss() error
	DeleteCopy(stamp string) error
	Copies() ([]string, error)
	Kick()
	Running() bool
	// Start — «Перенести настройки»: переезд legacy по одним файлам.
	Start()
	AwaitsUser(noRuntime bool) bool
}

// FircMigrationStatus — переезд на пакет firc для вкладки. Конец переезда —
// phase == "done", а не наличие report: отчёт в журнале есть уже с copy.
type FircMigrationStatus struct {
	Phase       string     `json:"phase"`
	Running     bool       `json:"running"`
	Error       string     `json:"error,omitempty"`
	Attempts    int        `json:"attempts"`
	NextAttempt *time.Time `json:"nextAttempt,omitempty"`
	Stamp       string     `json:"stamp,omitempty"`
	CopyPath    string     `json:"copyPath,omitempty"`
	CopiesDir   string     `json:"copiesDir"` // куда ляжет копия до copy
	CopyDeleted bool       `json:"copyDeleted"`
	Copies      []string   `json:"copies,omitempty"`
	Version     string     `json:"version,omitempty"`
	// Report — до copy план по живой конфигурации, дальше — из журнала.
	Report    *fircmigrate.Report `json:"report,omitempty"`
	Dismissed bool                `json:"dismissed"`
	// AwaitingStart — legacy по одним файлам: переезд ждёт «Перенести настройки».
	AwaitingStart bool `json:"awaitingStart,omitempty"`
}

// FircWebUIStatus — веб-интерфейс firc по firc.conf пакета.
type FircWebUIStatus struct {
	Enabled bool `json:"enabled"`
	Port    int  `json:"port,omitempty"`
}

// FircStatus — тело GET /api/firc/status. Поле selected читает
// fircOwnsRouting фронта. Migration — в legacy и пока есть журнал переезда.
type FircStatus struct {
	State      string               `json:"state"`
	Version    string               `json:"version,omitempty"`
	MinVersion string               `json:"minVersion"`
	Reason     string               `json:"reason,omitempty"`
	NoRuntime  bool                 `json:"noRuntime,omitempty"` // legacy по файлам: запускать нечего
	Selected   bool                 `json:"selected"`
	Running    bool                 `json:"running"`
	Conflict   bool                 `json:"conflict,omitempty"`
	WebUI      FircWebUIStatus      `json:"webUi"`
	Op         fircpkg.OpStatus     `json:"op"`
	Migration  *FircMigrationStatus `json:"migration,omitempty"`
	// Версия в репозитории — по последней проверке («Проверить»); пусто — не проверяли.
	LatestVersion   string `json:"latestVersion,omitempty"`
	UpdateAvailable bool   `json:"updateAvailable,omitempty"`
	CheckError      string `json:"checkError,omitempty"`
}

// fircPkgUpdateChecker — версия пакета в репозитории (та же проверка, что у
// обновления самой панели).
type fircPkgUpdateChecker interface {
	LatestPackageVersion(ctx context.Context, name string) (string, error)
}

type fircPkgControlRequest struct {
	Action string `json:"action"` // start | stop | restart | keep-firc | keep-singbox
}

type fircPkgMigrationRequest struct {
	Action string `json:"action"`         // start | retry | dismiss | delete-copy
	Name   string `json:"name,omitempty"` // delete-copy: штамп копии из migration.copies
}

type fircPkgWebUIRequest struct {
	Enabled *bool `json:"enabled"`
}

// FircPkgHandler — API пакета firc: состояние, запуск и стоп, операции
// пакета, веб-интерфейс и прозрачный прокси /api/firc/v1/ к сокету демона.
type FircPkgHandler struct {
	det      fircPkgDetector
	engine   fircPkgEngine
	mgr      fircPkgManager
	daemon   fircPkgDaemon
	confPath string
	proxy    *httputil.ReverseProxy
	bus      *events.Bus
	mig      fircPkgMigration
	upd      fircPkgUpdateChecker

	checkMu  sync.Mutex
	latest   string
	checkErr string
}

// NewFircPkgHandler: confPath — firc.conf пакета, socket — сокет демона.
func NewFircPkgHandler(det fircPkgDetector, engine fircPkgEngine, mgr fircPkgManager, daemon fircPkgDaemon, confPath, socket string) *FircPkgHandler {
	transport := &http.Transport{
		MaxIdleConns:        16,
		MaxIdleConnsPerHost: 8,
		IdleConnTimeout:     30 * time.Second,
		DialContext: func(ctx context.Context, _, _ string) (net.Conn, error) {
			var d net.Dialer
			return d.DialContext(ctx, "unix", socket)
		},
	}
	return &FircPkgHandler{
		det: det, engine: engine, mgr: mgr, daemon: daemon, confPath: confPath,
		proxy: &httputil.ReverseProxy{
			Transport:     transport,
			FlushInterval: -1,
			// Путь к демону ставит handleV1Proxy (его канонический вид).
			// Сессия панели (cookie или ключ API) демону не нужна, а его
			// cookie браузеру панели.
			Director: func(req *http.Request) {
				req.URL.Scheme, req.URL.Host, req.Host = "http", "unix", "unix"
				req.Header.Del("Cookie")
				req.Header.Del("Authorization")
			},
			ModifyResponse: func(resp *http.Response) error {
				resp.Header.Del("Set-Cookie")
				return nil
			},
		},
	}
}

// SetEventBus подключает шину для подсказок инвалидации.
func (h *FircPkgHandler) SetEventBus(bus *events.Bus) { h.bus = bus }

// SetUpdateChecker подключает проверку версии firc в репозитории.
func (h *FircPkgHandler) SetUpdateChecker(c fircPkgUpdateChecker) { h.upd = c }

// SetMigration подключает переезд: он собирается после ядра.
func (h *FircPkgHandler) SetMigration(m fircPkgMigration) { h.mig = m }

// RegisterRoutes регистрирует маршруты п. 6.6 спеки фазы 3.
func (h *FircPkgHandler) RegisterRoutes(mux *http.ServeMux, auth func(http.HandlerFunc) http.HandlerFunc) {
	mux.HandleFunc("GET /api/firc/status", auth(h.handleStatus))
	mux.HandleFunc("POST /api/firc/control", auth(h.handleControl))
	mux.HandleFunc("POST /api/firc/install", auth(h.handleInstall))
	mux.HandleFunc("POST /api/firc/upgrade", auth(h.handleUpgrade))
	mux.HandleFunc("POST /api/firc/check", auth(h.handleCheck))
	mux.HandleFunc("POST /api/firc/uninstall", auth(h.handleUninstall))
	mux.HandleFunc("PUT /api/firc/webui", auth(h.handleWebUI))
	mux.HandleFunc("POST /api/firc/migration", auth(h.handleMigration))
	mux.HandleFunc("/api/firc/v1/", auth(h.handleV1Proxy))
}

// publishEngine — подсказки после смены движка маршрутизации: вместе с firc
// меняются состояние sing-box и настройки (тот же набор, что у прежнего
// обработчика firc).
func (h *FircPkgHandler) publishEngine(reason string) {
	for _, res := range []events.Resource{
		events.ResourceSingboxStatus,
		events.ResourceSingboxTunnels,
		events.ResourceSingboxSubscriptions,
		events.ResourceSingboxRouterRules,
		events.ResourceSettings,
		events.ResourceSysInfo,
		events.ResourceFirc,
	} {
		h.bus.PublishInvalidated(res, reason)
	}
}

// writeFircPkgRefusal отвечает 409 на отказ ядра, при котором ничего не
// изменилось. false — err не отказ.
func writeFircPkgRefusal(w http.ResponseWriter, err error) bool {
	msg, code, ok := fircPkgRefusal(err)
	if ok {
		response.ErrorWithStatus(w, http.StatusConflict, msg, code)
	}
	return ok
}

// fircPkgRefusal — текст и код отказа ядра; ok=false — err не отказ.
func fircPkgRefusal(err error) (msg, code string, ok bool) {
	var notReady fircpkg.ErrNotReady
	switch {
	case err == nil:
		return "", "", false
	case errors.Is(err, fircpkg.ErrSingboxActive):
		return "Работает sing-box. Остановите его, чтобы запустить AWGM Route, или оставайтесь на sing-box.", "SINGBOX_ACTIVE", true
	case errors.Is(err, fircpkg.ErrBusy):
		return "Идёт операция с пакетом firc.", "FIRC_BUSY", true
	case errors.Is(err, fircpkg.ErrFircActive):
		return err.Error(), "FIRC_ACTIVE", true
	case errors.Is(err, fircpkg.ErrForeignDaemon):
		return err.Error(), "FIRC_FOREIGN", true
	case errors.Is(err, fircpkg.ErrMigrationUnfinished):
		return err.Error(), "FIRC_MIGRATION_UNFINISHED", true
	case errors.Is(err, fircpkg.ErrNoLegacyRuntime):
		return err.Error(), "FIRC_NO_RUNTIME", true
	case errors.Is(err, fircpkg.ErrNotSelected):
		return "AWGM Route engine is not selected", "FIRC_NOT_SELECTED", true
	case errors.As(err, &notReady):
		return notReady.Error(), "FIRC_NOT_READY", true
	}
	return "", "", false
}

// Status — состояние пакета и движка для тех, кто не ходит через HTTP
// (MCP): то же тело, что у GET /api/firc/status.
func (h *FircPkgHandler) Status(ctx context.Context) (FircStatus, error) { return h.status(ctx) }

// MigrationUnfinished — идёт переезд на пакет firc: прозрачный прокси в это
// время мутации демону не пропускает (переезд сверяет число групп и
// туннелей), и тот, кто пишет демону мимо прокси, обязан спросить то же.
func (h *FircPkgHandler) MigrationUnfinished() bool {
	return h.mig != nil && h.mig.Unfinished()
}

// ErrFircBadAction — Control получил действие не из start, stop, restart.
var ErrFircBadAction = errors.New("unsupported action")

// IsFircRefusal — отказ ядра, при котором ничего не изменилось (ответ 409 у
// обработчиков).
func IsFircRefusal(err error) bool {
	_, _, ok := fircPkgRefusal(err)
	return ok
}

// Control — «Запустить», «Стоп» и «Перезапустить» AWGM Route: вызов ядра и
// подсказки интерфейсу, как у POST /api/firc/control. Срок действия задаёт
// вызывающий: запуск ждёт сокета до fircpkg.ControlTimeout.
func (h *FircPkgHandler) Control(ctx context.Context, action string) error {
	var err error
	switch action {
	case "start":
		err = h.engine.Enable(ctx)
	case "stop":
		err = h.engine.Disable(ctx)
	case "restart":
		err = h.engine.Restart(ctx)
	default:
		return ErrFircBadAction
	}
	if err != nil && IsFircRefusal(err) {
		return err
	}
	h.publishControl(action)
	return err
}

// publishControl: сбой посреди действия (в том числе неудачный откат) мог
// изменить состояние — подсказка уходит и на ошибке.
func (h *FircPkgHandler) publishControl(action string) {
	reason := "control-" + action
	if action == "restart" {
		h.bus.PublishInvalidated(events.ResourceFirc, reason)
		return
	}
	h.publishEngine(reason)
}

func (h *FircPkgHandler) status(ctx context.Context) (FircStatus, error) {
	info, err := h.det.Detect()
	if err != nil {
		return FircStatus{}, err
	}
	st := FircStatus{
		State:      string(info.State),
		Version:    info.Version,
		MinVersion: fircpkg.MinVersion,
		Reason:     info.Reason,
		NoRuntime:  info.NoRuntime,
		Selected:   h.engine.Selected(ctx),
		Conflict:   h.engine.Conflict(),
		Op:         h.mgr.Status(),
	}
	if info.State != fircpkg.StateAbsent {
		st.Running = h.daemon.Running(ctx)
	}
	// Веб-интерфейс есть только у пакета firc. Нечитаемый firc.conf
	// показывается как «выключен»: состояние пакета важнее.
	if info.State == fircpkg.StateReady {
		if on, port, err := fircpkg.WebUIEnabled(h.confPath); err == nil {
			st.WebUI = FircWebUIStatus{Enabled: on, Port: port}
		}
	}
	st.Migration = h.migrationStatus(info)
	h.checkMu.Lock()
	st.LatestVersion, st.CheckError = h.latest, h.checkErr
	h.checkMu.Unlock()
	st.UpdateAvailable = st.LatestVersion != "" && st.Version != "" && !fircpkg.Supported(st.Version, st.LatestVersion)
	return st, nil
}

// migrationStatus — переезд для вкладки; nil — переезда не было и не будет.
func (h *FircPkgHandler) migrationStatus(info fircpkg.Info) *FircMigrationStatus {
	if h.mig == nil {
		return nil
	}
	j := h.mig.Journal()
	legacy := info.State == fircpkg.StateLegacy
	// Фаза до cutover без прежнего рантайма (firc поставлен руками, восстановлен
	// бэкап) — не переезд: журнал сбросит задача переезда, вкладку он не запирает.
	if !legacy && (j.Phase == "" || j.Phase.BeforeCutover()) {
		return nil
	}
	m := &FircMigrationStatus{
		Phase: string(j.Phase), Running: h.mig.Running(), Error: j.Error, Attempts: j.Attempts,
		Stamp: j.Stamp, CopyDeleted: j.CopyDeleted, Version: j.Version, Report: j.Report, Dismissed: j.Dismissed,
		CopiesDir:     fircmigrate.CopiesDir,
		AwaitingStart: legacy && h.mig.AwaitsUser(info.NoRuntime),
	}
	if m.Phase == "" {
		m.Phase = string(fircmigrate.PhasePlan)
	}
	if !j.NextAttempt.IsZero() {
		next := j.NextAttempt
		m.NextAttempt = &next
	}
	if j.Stamp != "" {
		m.CopyPath = path.Join(fircmigrate.CopiesDir, j.Stamp)
	}
	// Список — для кнопок удаления; не прочитан — вкладка остаётся при пути из
	// журнала, переезд от этого не зависит.
	m.Copies, _ = h.mig.Copies()
	// План читает живой /opt/etc/firc: только пока прежний рантайм на месте и
	// отчёта в журнале ещё нет (до copy).
	if m.Report == nil && legacy {
		if rep, err := h.mig.PlanCached(); err == nil {
			m.Report = &rep
		} else if m.Error == "" {
			m.Error = err.Error()
		}
	}
	return m
}

func (h *FircPkgHandler) writeStatus(w http.ResponseWriter, r *http.Request) {
	st, err := h.status(r.Context())
	if err != nil {
		response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "FIRC_STATE_FAILED")
		return
	}
	response.Success(w, st)
}

// @Summary Get firc package status
// @Description Package state, versions, AWGM Route selection, daemon, web UI, package operation progress and start-up conflict.
// @Tags firc
// @Produce json
// @Security CookieAuth
// @Success 200 {object} APIEnvelope{data=FircStatus}
// @Failure 500 {object} APIErrorEnvelope
// @Router /firc/status [get]
func (h *FircPkgHandler) handleStatus(w http.ResponseWriter, r *http.Request) {
	h.writeStatus(w, r)
}

// @Summary Start, stop or restart AWGM Route, or resolve the start-up conflict
// @Description Actions: start, stop, restart, keep-firc (stop sing-box), keep-singbox (stop AWGM Route).
// @Tags firc
// @Accept json
// @Produce json
// @Security CookieAuth
// @Param request body fircPkgControlRequest true "Action"
// @Success 200 {object} APIEnvelope{data=FircStatus}
// @Failure 400 {object} APIErrorEnvelope
// @Failure 409 {object} APIErrorEnvelope
// @Failure 500 {object} APIErrorEnvelope
// @Router /firc/control [post]
func (h *FircPkgHandler) handleControl(w http.ResponseWriter, r *http.Request) {
	var req fircPkgControlRequest
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1024)).Decode(&req); err != nil {
		response.ErrorWithStatus(w, http.StatusBadRequest, "invalid request body", "BAD_REQUEST")
		return
	}
	// Запуск ждёт сокета до ControlTimeout: ушедший браузер не должен
	// оборвать его посередине и откатить включение.
	ctx, cancel := context.WithTimeout(context.WithoutCancel(r.Context()), fircpkg.ControlTimeout)
	defer cancel()
	var err error
	switch req.Action {
	case "start", "stop", "restart":
		// Подсказки интерфейсу Control шлёт сам.
		if err = h.Control(ctx, req.Action); err != nil {
			if !writeFircPkgRefusal(w, err) {
				response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "FIRC_CONTROL_FAILED")
			}
			return
		}
		h.writeStatus(w, r)
		return
	case "keep-firc", "keep-singbox":
		// Resolve без конфликта отказывает неэкспортируемой ошибкой: проверяем
		// заранее, чтобы ответить 409, а не 500.
		if !h.engine.Conflict() {
			response.ErrorWithStatus(w, http.StatusConflict, "Нет конфликта AWGM Route и sing-box.", "FIRC_NO_CONFLICT")
			return
		}
		keep := "firc"
		if req.Action == "keep-singbox" {
			keep = "sing-box"
		}
		err = h.engine.Resolve(ctx, keep)
	default:
		response.ErrorWithStatus(w, http.StatusBadRequest, "unsupported action: "+req.Action, "BAD_REQUEST")
		return
	}
	if err != nil && writeFircPkgRefusal(w, err) {
		return
	}
	h.publishControl(req.Action)
	if err != nil {
		response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "FIRC_CONTROL_FAILED")
		return
	}
	h.writeStatus(w, r)
}

// startOp запускает операцию пакета; итог — в status.op и подсказкой в конце
// операции (её шлёт Manager через onFinished).
func (h *FircPkgHandler) startOp(w http.ResponseWriter, action string, start func() error) {
	if err := start(); err != nil {
		if !writeFircPkgRefusal(w, err) {
			response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "FIRC_OP_FAILED")
		}
		return
	}
	h.bus.PublishInvalidated(events.ResourceFirc, action+"-started")
	response.Accepted(w, map[string]string{"status": action + "_started"})
}

// @Summary Install the firc package from the panel repository
// @Description Asynchronous; progress and result are in status.op.
// @Tags firc
// @Produce json
// @Security CookieAuth
// @Success 202 {object} APIEnvelope
// @Failure 409 {object} APIErrorEnvelope
// @Failure 500 {object} APIErrorEnvelope
// @Router /firc/install [post]
func (h *FircPkgHandler) handleInstall(w http.ResponseWriter, _ *http.Request) {
	h.startOp(w, "install", h.mgr.StartInstall)
}

// @Summary Check the firc version in the repository
// @Description Same repository check as the panel's own update; result is in status.latestVersion / updateAvailable / checkError.
// @Tags firc
// @Produce json
// @Security CookieAuth
// @Success 200 {object} APIEnvelope{data=FircStatus}
// @Failure 500 {object} APIErrorEnvelope
// @Router /firc/check [post]
func (h *FircPkgHandler) handleCheck(w http.ResponseWriter, r *http.Request) {
	latest, errText := "", "проверка обновлений недоступна"
	if h.upd != nil {
		ctx, cancel := context.WithTimeout(r.Context(), 30*time.Second)
		v, err := h.upd.LatestPackageVersion(ctx, fircpkg.PackageName)
		cancel()
		latest, errText = v, ""
		if err != nil {
			latest, errText = "", err.Error()
		}
	}
	h.checkMu.Lock()
	h.latest, h.checkErr = latest, errText
	h.checkMu.Unlock()
	h.writeStatus(w, r)
}

// @Summary Upgrade the firc package
// @Description Asynchronous; progress and result are in status.op.
// @Tags firc
// @Produce json
// @Security CookieAuth
// @Success 202 {object} APIEnvelope
// @Failure 409 {object} APIErrorEnvelope
// @Failure 500 {object} APIErrorEnvelope
// @Router /firc/upgrade [post]
func (h *FircPkgHandler) handleUpgrade(w http.ResponseWriter, _ *http.Request) {
	h.startOp(w, "upgrade", h.mgr.StartUpgrade)
}

// @Summary Remove the firc package
// @Description Asynchronous; refused while AWGM Route is enabled. Configuration stays.
// @Tags firc
// @Produce json
// @Security CookieAuth
// @Success 202 {object} APIEnvelope
// @Failure 409 {object} APIErrorEnvelope
// @Failure 500 {object} APIErrorEnvelope
// @Router /firc/uninstall [post]
func (h *FircPkgHandler) handleUninstall(w http.ResponseWriter, _ *http.Request) {
	h.startOp(w, "uninstall", h.mgr.StartUninstall)
}

// @Summary Enable or disable the firc web UI
// @Description Restarts a running daemon to apply the change.
// @Tags firc
// @Accept json
// @Produce json
// @Security CookieAuth
// @Param request body fircPkgWebUIRequest true "Web UI switch"
// @Success 200 {object} APIEnvelope{data=FircStatus}
// @Failure 400 {object} APIErrorEnvelope
// @Failure 409 {object} APIErrorEnvelope
// @Failure 500 {object} APIErrorEnvelope
// @Router /firc/webui [put]
func (h *FircPkgHandler) handleWebUI(w http.ResponseWriter, r *http.Request) {
	var req fircPkgWebUIRequest
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1024)).Decode(&req); err != nil || req.Enabled == nil {
		response.ErrorWithStatus(w, http.StatusBadRequest, "enabled is required", "BAD_REQUEST")
		return
	}
	// Правка останавливает и запускает демон: ушедший браузер не должен
	// оставить его лежать посередине.
	ctx, cancel := context.WithTimeout(context.WithoutCancel(r.Context()), fircpkg.ControlTimeout)
	defer cancel()
	err := h.mgr.SetWebUI(ctx, *req.Enabled)
	if err != nil && writeFircPkgRefusal(w, err) {
		return
	}
	// Демон останавливался и запускался — подсказка и на ошибке.
	h.bus.PublishInvalidated(events.ResourceFirc, "webui")
	if err != nil {
		response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "FIRC_WEBUI_FAILED")
		return
	}
	h.writeStatus(w, r)
}

// @Summary Retry the migration to the firc package, or close its report
// @Description Actions: start (the user's "migrate settings": a legacy state found by old-runtime files only migrates only after it), retry (wake the migration task now), dismiss (close the report, only after the migration is done), delete-copy (remove the copy named by name, one of migration.copies; the copy an unfinished migration needs is refused). With an old runtime present the migration starts by the panel itself.
// @Tags firc
// @Accept json
// @Produce json
// @Security CookieAuth
// @Param request body fircPkgMigrationRequest true "Action"
// @Success 200 {object} APIEnvelope{data=FircStatus}
// @Failure 400 {object} APIErrorEnvelope
// @Failure 409 {object} APIErrorEnvelope
// @Failure 500 {object} APIErrorEnvelope
// @Router /firc/migration [post]
func (h *FircPkgHandler) handleMigration(w http.ResponseWriter, r *http.Request) {
	if h.mig == nil {
		response.ErrorWithStatus(w, http.StatusConflict, "Переезд не подключён.", "FIRC_MIGRATION_UNAVAILABLE")
		return
	}
	var req fircPkgMigrationRequest
	if err := json.NewDecoder(http.MaxBytesReader(w, r.Body, 1024)).Decode(&req); err != nil {
		response.ErrorWithStatus(w, http.StatusBadRequest, "invalid request body", "BAD_REQUEST")
		return
	}
	var err error
	switch req.Action {
	case "retry":
		// Пинок во время попытки копится в канале и после её сбоя повторил
		// бы сразу, мимо лестницы.
		if h.mig.Running() {
			response.ErrorWithStatus(w, http.StatusConflict, "Идёт операция с пакетом firc.", "FIRC_BUSY")
			return
		}
		info, derr := h.det.Detect()
		if derr != nil {
			response.ErrorWithStatus(w, http.StatusInternalServerError, derr.Error(), "FIRC_STATE_FAILED")
			return
		}
		// Задача переезда жива, пока стоит прежний рантайм или журнал не
		// закончен; иначе будить некого.
		if info.State != fircpkg.StateLegacy && !h.mig.Unfinished() {
			response.ErrorWithStatus(w, http.StatusConflict, "Переезжать нечего.", "FIRC_NOTHING_TO_MIGRATE")
			return
		}
		if info.State == fircpkg.StateLegacy && h.mig.AwaitsUser(info.NoRuntime) {
			response.ErrorWithStatus(w, http.StatusConflict, "Переезд начнётся по кнопке «Перенести настройки».", "FIRC_MIGRATION_AWAITS_START")
			return
		}
		h.mig.Kick()
	case "start":
		// Как у retry: нажатие во время попытки уже учтено, а пинок в буфере
		// после её сбоя повторил бы сразу, мимо лестницы.
		if h.mig.Running() {
			response.ErrorWithStatus(w, http.StatusConflict, "Идёт операция с пакетом firc.", "FIRC_BUSY")
			return
		}
		info, derr := h.det.Detect()
		if derr != nil {
			response.ErrorWithStatus(w, http.StatusInternalServerError, derr.Error(), "FIRC_STATE_FAILED")
			return
		}
		if info.State != fircpkg.StateLegacy {
			response.ErrorWithStatus(w, http.StatusConflict, "Переезжать нечего.", "FIRC_NOTHING_TO_MIGRATE")
			return
		}
		h.mig.Start()
	case "dismiss":
		err = h.mig.Dismiss()
	case "delete-copy":
		switch err = h.mig.DeleteCopy(req.Name); {
		case errors.Is(err, fircmigrate.ErrBadCopyName):
			response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "BAD_REQUEST")
			return
		case errors.Is(err, fircmigrate.ErrCopyNeeded):
			response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "FIRC_MIGRATION_NOT_DONE")
			return
		case err != nil:
			response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "FIRC_MIGRATION_FAILED")
			return
		}
	default:
		response.ErrorWithStatus(w, http.StatusBadRequest, "unsupported action: "+req.Action, "BAD_REQUEST")
		return
	}
	if err != nil {
		if h.mig.Journal().Phase != fircmigrate.PhaseDone {
			response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "FIRC_MIGRATION_NOT_DONE")
		} else {
			response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "FIRC_MIGRATION_FAILED")
		}
		return
	}
	h.bus.PublishInvalidated(events.ResourceFirc, "migration-"+req.Action)
	h.writeStatus(w, r)
}

// fircPkgV1SubPath — канонический подпуть /api/firc/v1/...; false — обход
// каталога, закодированные разделители или NUL.
func fircPkgV1SubPath(r *http.Request) (string, bool) {
	if r.URL.RawPath != "" {
		lowerRaw := strings.ToLower(r.URL.RawPath)
		if strings.Contains(lowerRaw, "%2f") ||
			strings.Contains(lowerRaw, "%5c") ||
			strings.Contains(lowerRaw, "%00") ||
			strings.ContainsRune(r.URL.RawPath, '\\') ||
			strings.ContainsRune(r.URL.RawPath, 0) {
			return "", false
		}
	}
	if strings.ContainsRune(r.URL.Path, '\\') || strings.ContainsRune(r.URL.Path, 0) {
		return "", false
	}
	rawSub, ok := strings.CutPrefix(r.URL.Path, "/api/firc/v1")
	if !ok || (rawSub != "" && !strings.HasPrefix(rawSub, "/")) {
		return "", false
	}
	for _, seg := range strings.Split(rawSub, "/") {
		if seg == "." || seg == ".." {
			return "", false
		}
	}
	return path.Clean("/" + strings.TrimPrefix(rawSub, "/")), true
}

// fircPkgV1Mutating — запрос /v1, меняющий состояние демона. POST
// предпросмотра и пробы туннеля, разбора стратегий и запуск их проверки
// (вместе с DELETE — стоп) настроек firc не трогают.
func fircPkgV1Mutating(method, sub string) bool {
	switch method {
	case http.MethodGet, http.MethodHead, http.MethodOptions:
		return false
	}
	switch sub {
	case "/tunnels/preview", "/tunnels/probe", "/strategies/parse", "/strategy-check":
		return false
	}
	return true
}

// fircPkgStatusWriter запоминает код ответа. Flush и Unwrap — чтобы
// ReverseProxy (FlushInterval -1) по-прежнему сбрасывал поток.
type fircPkgStatusWriter struct {
	http.ResponseWriter
	status int
}

func (w *fircPkgStatusWriter) WriteHeader(code int) {
	if w.status == 0 {
		w.status = code
	}
	w.ResponseWriter.WriteHeader(code)
}

func (w *fircPkgStatusWriter) Write(b []byte) (int, error) {
	if w.status == 0 {
		w.status = http.StatusOK
	}
	return w.ResponseWriter.Write(b)
}

func (w *fircPkgStatusWriter) Flush() {
	if f, ok := w.ResponseWriter.(http.Flusher); ok {
		f.Flush()
	}
}

func (w *fircPkgStatusWriter) Unwrap() http.ResponseWriter { return w.ResponseWriter }

// handleV1Proxy отдаёт запрос демону как есть: метод, тело, заголовки, код и
// поток ответа. Открыт только в ready и не во время переезда — иначе запрос до
// сокета не доходит.
// Cookie и Authorization панели демону не уходят, Set-Cookie демона браузеру
// не отдаётся.
//
// @Summary Transparent proxy to the firc daemon API
// @Description Passes /api/firc/v1/{path} to the daemon's /api/v1/{path} on its unix socket: method, query, body, headers, status and streamed body unchanged, except the panel Cookie and Authorization (not sent) and the daemon Set-Cookie (dropped). Open only when the package state is ready and no migration is unfinished (409 FIRC_BUSY otherwise).
// @Tags firc
// @Security CookieAuth
// @Param path path string true "Daemon API path after /api/v1/"
// @Success 200 "Daemon response, passed through"
// @Failure 400 {object} APIErrorEnvelope
// @Failure 409 {object} APIErrorEnvelope
// @Failure 500 {object} APIErrorEnvelope
// @Failure 502 "Daemon socket unreachable"
// @Router /firc/v1/{path} [get]
// @Router /firc/v1/{path} [post]
// @Router /firc/v1/{path} [put]
// @Router /firc/v1/{path} [patch]
// @Router /firc/v1/{path} [delete]
func (h *FircPkgHandler) handleV1Proxy(w http.ResponseWriter, r *http.Request) {
	sub, ok := fircPkgV1SubPath(r)
	if !ok {
		response.ErrorWithStatus(w, http.StatusBadRequest, "invalid firc api path", "INVALID_PATH")
		return
	}
	info, err := h.det.Detect()
	if err != nil {
		response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "FIRC_STATE_FAILED")
		return
	}
	if info.State != fircpkg.StateReady {
		writeFircPkgRefusal(w, fircpkg.ErrNotReady{Info: info})
		return
	}
	// На verify пакет уже ready, но переезд сверяет число групп и туннелей:
	// мутация из другой вкладки дала бы ложный сбой.
	if h.mig != nil && h.mig.Unfinished() {
		writeFircPkgRefusal(w, fircpkg.ErrBusy)
		return
	}
	// Успешная мутация через демон — подсказка firc; код снимается с ответа.
	if fircPkgV1Mutating(r.Method, sub) {
		sw := &fircPkgStatusWriter{ResponseWriter: w}
		w = sw
		defer func() {
			if sw.status >= 200 && sw.status < 300 {
				h.bus.PublishInvalidated(events.ResourceFirc, "v1"+strings.ReplaceAll(sub, "/", "-"))
			}
		}()
	}
	out := r.Clone(r.Context())
	out.URL.Path, out.URL.RawPath = "/api/v1"+sub, ""
	h.proxy.ServeHTTP(w, out)
}
