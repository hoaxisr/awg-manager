package api

import (
	"bytes"
	"context"
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"strconv"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/logging"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/singbox"
	"github.com/hoaxisr/awg-manager/internal/singbox/vlink"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/testing"
	tunnelservice "github.com/hoaxisr/awg-manager/internal/tunnel/service"
)

// ── Response DTOs ────────────────────────────────────────────────

// SingboxStatusData mirrors frontend SingboxStatus.
type SingboxStatusData struct {
	Installed         bool                                `json:"installed" example:"true"`
	Version           string                              `json:"version,omitempty" example:"1.9.3"`
	Running           bool                                `json:"running" example:"true"`
	PID               int                                 `json:"pid,omitempty" example:"12345"`
	TunnelCount       int                                 `json:"tunnelCount" example:"2"`
	ProxyComponent    bool                                `json:"proxyComponent" example:"true"`
	NDMSProxyEnabled  bool                                `json:"ndmsProxyEnabled" example:"true"`
	Features          []string                            `json:"features,omitempty" example:"with_quic"`
	Capabilities      []string                            `json:"capabilities,omitempty" example:"bandwidth-test-v1"`
	LastError         string                              `json:"lastError,omitempty" example:"+0000 2026-05-14 21:45:56 FATAL[0000] failed to initialize"`
	CurrentVersion    string                              `json:"currentVersion,omitempty" example:"1.13.11"`
	RequiredVersion   string                              `json:"requiredVersion" example:"1.13.11"`
	CurrentSHA256     string                              `json:"currentSha256,omitempty" example:"76e67bb07b5c2bf4cef108c2f21a5ffaa684d124c21ffe220fc89b39cf1de934"`
	RequiredSHA256    string                              `json:"requiredSha256,omitempty" example:"76e67bb07b5c2bf4cef108c2f21a5ffaa684d124c21ffe220fc89b39cf1de934"`
	UpdateAvailable   bool                                `json:"updateAvailable" example:"false"`
	Progress          *events.SingboxInstallProgressEvent `json:"progress,omitempty"`
	RemovalPending    bool                                `json:"removalPending,omitempty"`
	CleanupPending    bool                                `json:"cleanupPending,omitempty"`
	RecoveryAvailable bool                                `json:"recoveryAvailable,omitempty"`
	SyncID            string                              `json:"syncId,omitempty"`
	SyncPending       bool                                `json:"syncPending,omitempty"`
	InstallBusy       bool                                `json:"installBusy"`
	InstallState      string                              `json:"installState" example:"outdated_no_space"`
	RequiredBytes     int64                               `json:"requiredBytes" example:"32145678"`
	FreeBytes         int64                               `json:"freeBytes" example:"8221456"`
}

func singboxStatusData(s singbox.Status) SingboxStatusData {
	return SingboxStatusData{
		Installed:        s.Installed,
		Version:          s.Version,
		Running:          s.Running,
		PID:              s.PID,
		TunnelCount:      s.TunnelCount,
		ProxyComponent:   s.ProxyComponent,
		NDMSProxyEnabled: s.NDMSProxyEnabled,
		Features:         s.Features,
		Capabilities:     s.Capabilities,
		LastError:        s.LastError,
		CurrentVersion:   s.CurrentVersion,
		RequiredVersion:  s.RequiredVersion,
		CurrentSHA256:    s.CurrentSHA256,
		RequiredSHA256:   s.RequiredSHA256,
		UpdateAvailable:  s.UpdateAvailable,
		Progress:         s.Progress, SyncPending: s.SyncPending, RecoveryAvailable: s.RecoveryAvailable, RemovalPending: s.RemovalPending, CleanupPending: s.CleanupPending, SyncID: s.SyncID, InstallBusy: s.InstallBusy,
		InstallState:  s.InstallState,
		RequiredBytes: s.RequiredBytes,
		FreeBytes:     s.FreeBytes,
	}
}

// SingboxStatusResponse is the envelope for GET /singbox/status.
type SingboxStatusResponse struct {
	Success bool              `json:"success" example:"true"`
	Data    SingboxStatusData `json:"data"`
}

// SingboxTunnelConnectivity is the connectivity field in SingboxTunnel.
type SingboxTunnelConnectivity struct {
	Connected bool `json:"connected" example:"true"`
	Latency   *int `json:"latency" swaggertype:"integer" example:"42"`
}

// SingboxTunnelDTO mirrors frontend SingboxTunnel.
type SingboxTunnelDTO struct {
	Tag             string                    `json:"tag" example:"proxy-01"`
	Protocol        string                    `json:"protocol" example:"vless"`
	Server          string                    `json:"server" example:"proxy.example.com"`
	Port            int                       `json:"port" example:"443"`
	Security        string                    `json:"security" example:"reality"`
	Transport       string                    `json:"transport" example:"tcp"`
	ListenPort      int                       `json:"listenPort" example:"7891"`
	ProxyInterface  string                    `json:"proxyInterface" example:"br0"`
	SNI             string                    `json:"sni,omitempty" example:"cdn.example.com"`
	Fingerprint     string                    `json:"fingerprint,omitempty" example:"chrome"`
	Username        string                    `json:"username,omitempty" example:"user"`
	KernelInterface string                    `json:"kernelInterface,omitempty" example:"t2s0"`
	Connectivity    SingboxTunnelConnectivity `json:"connectivity"`
	Running         bool                      `json:"running" example:"true"`
}

func tunnelInfoToDTO(t singbox.TunnelInfo) SingboxTunnelDTO {
	return SingboxTunnelDTO{
		Tag:             t.Tag,
		Protocol:        t.Protocol,
		Server:          t.Server,
		Port:            t.Port,
		Security:        t.Security,
		Transport:       t.Transport,
		ListenPort:      t.ListenPort,
		ProxyInterface:  t.ProxyInterface,
		SNI:             t.SNI,
		Fingerprint:     t.Fingerprint,
		Username:        t.Username,
		KernelInterface: t.KernelInterface,
		Running:         t.Running,
	}
}

// SingboxTunnelsResponse is the envelope for GET /singbox/tunnels.
type SingboxTunnelsResponse struct {
	Success bool               `json:"success" example:"true"`
	Data    []SingboxTunnelDTO `json:"data"`
}

// SingboxTunnelGetData is the payload for GET /singbox/tunnels/get.
type SingboxTunnelGetData struct {
	Tag      string                 `json:"tag" example:"proxy-01"`
	Outbound map[string]interface{} `json:"outbound"`
}

// SingboxTunnelGetResponse is the envelope for GET /singbox/tunnels/get.
type SingboxTunnelGetResponse struct {
	Success bool                 `json:"success" example:"true"`
	Data    SingboxTunnelGetData `json:"data"`
}

// SingboxControlRequest is the body for POST /singbox/control.
type SingboxControlRequest struct {
	Action string `json:"action" example:"start" enums:"start,stop,restart"`
}

// SingboxHandler serves /api/singbox/* routes.
type SingboxHandler struct {
	op              *singbox.Operator
	bus             *events.Bus
	delayChecker    *singbox.DelayChecker
	testingSvc      *testing.Service
	log             *logging.ScopedLogger
	migrator        *singbox.Migrator
	settings        ndmsProxyToggler
	settingsStore   *storage.SettingsStore
	deviceProxyRefs tunnelservice.DeviceProxyRefChecker
	routerRefs      tunnelservice.RouterRefChecker
	bindValidator   func(ctx context.Context, name string) error
}

// ndmsProxyToggler — узкий интерфейс для чтения текущего значения
// toggle. SingboxHandler полагается на него для idempotency-check
// (если значение не меняется — 200 OK без миграции).
type ndmsProxyToggler interface {
	IsSingboxNDMSProxyEnabled() bool
}

var errTunnelNoInterface = errors.New("tunnel has no kernel interface")

// Швы над сетевыми пробами: тесты подменяют, прод — функции пакета testing.
var (
	checkIPByInterface              = testing.CheckIPByInterface
	checkConnectivityByInterfaceURL = testing.CheckConnectivityByInterfaceURL
)

// NewSingboxHandler creates a new singbox handler.
func NewSingboxHandler(op *singbox.Operator, bus *events.Bus, dc *singbox.DelayChecker, ts *testing.Service, appLogger ...logging.AppLogger) *SingboxHandler {
	var lg logging.AppLogger
	if len(appLogger) > 0 {
		lg = appLogger[0]
	}
	return &SingboxHandler{
		op:           op,
		bus:          bus,
		delayChecker: dc,
		testingSvc:   ts,
		log:          logging.NewScopedLogger(lg, logging.GroupSingbox, logging.SubSBRuntime),
	}
}

// SetNDMSProxyMigrator подключает мигратор и getter настроек после
// конструкции (избегаем circular construction между SettingsStore и
// SingboxHandler). Без них endpoint ToggleNDMSProxy возвращает 500.
func (h *SingboxHandler) SetNDMSProxyMigrator(m *singbox.Migrator, settings ndmsProxyToggler) {
	h.migrator = m
	h.settings = settings
}

// SetSettingsStore wires global settings for connectivity checks.
func (h *SingboxHandler) SetSettingsStore(settings *storage.SettingsStore) {
	h.settingsStore = settings
}

// SetBindValidator wires the router's validateBindInterface for direct API tunnel saves.
func (h *SingboxHandler) SetBindValidator(validator func(ctx context.Context, name string) error) {
	h.bindValidator = validator
}

// validateOutboundBind rejects an outbound whose bind_interface is not in the
// router's bindable catalog. No validator wired (tests / minimal bootstrap) —
// no check, mirroring the router service.
func (h *SingboxHandler) validateOutboundBind(ctx context.Context, raw json.RawMessage) error {
	if h.bindValidator == nil || len(raw) == 0 {
		return nil
	}
	var peek struct {
		BindInterface string `json:"bind_interface"`
	}
	if err := json.Unmarshal(raw, &peek); err != nil || peek.BindInterface == "" {
		return nil
	}
	if err := h.bindValidator(ctx, peek.BindInterface); err != nil {
		return fmt.Errorf("invalid bind_interface: %w", err)
	}
	return nil
}

// SetOutboundRefCheckers wires device-proxy and router reference guards for
// sing-box tunnel deletion (refuse when tag is still in a composite/rule).
func (h *SingboxHandler) SetOutboundRefCheckers(dp tunnelservice.DeviceProxyRefChecker, r tunnelservice.RouterRefChecker) {
	h.deviceProxyRefs = dp
	h.routerRefs = r
}

// ToggleNDMSProxyRequest is the body for POST /singbox/ndms-proxy.
type ToggleNDMSProxyRequest struct {
	Enabled bool `json:"enabled"`
}

// ToggleNDMSProxy handles POST /api/singbox/ndms-proxy.
// Переключает создание NDMS Proxy интерфейсов для sing-box туннелей.
// Idempotent: повторный вызов с тем же значением — 200 OK без миграции.
// 412 при enabled=true если NDMS-компонент 'proxy' не установлен.
//
//	@Summary		Toggle NDMS Proxy creation for sing-box tunnels
//	@Tags			singbox
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		ToggleNDMSProxyRequest	true	"Toggle value"
//	@Success		200		{object}	APIEnvelope
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		412		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/ndms-proxy [post]
func (h *SingboxHandler) ToggleNDMSProxy(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	if h.migrator == nil || h.settings == nil {
		response.InternalError(w, "ndms-proxy toggle not wired")
		return
	}
	var req ToggleNDMSProxyRequest
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		response.Error(w, "invalid request", "INVALID_REQUEST")
		return
	}

	current := h.settings.IsSingboxNDMSProxyEnabled()
	if current == req.Enabled {
		// Идемпотент: значение уже такое — никакой миграции, никакой
		// проверки компонента. Защищает от ложных 412 при ретраях.
		response.Success(w, map[string]any{"enabled": req.Enabled, "migrated": false})
		return
	}

	ctx := r.Context()
	if req.Enabled {
		if err := h.migrator.MigrateOn(ctx); err != nil {
			if errors.Is(err, singbox.ErrProxyComponentMissing) {
				response.ErrorWithStatus(w, http.StatusPreconditionFailed,
					"NDMS-компонент 'proxy' не установлен. Установите его через System → Components.",
					"PROXY_COMPONENT_MISSING")
				return
			}
			response.InternalError(w, err.Error())
			return
		}
	} else {
		if err := h.migrator.MigrateOff(ctx); err != nil {
			response.InternalError(w, err.Error())
			return
		}
	}

	// Инвалидацию публикует сам мигратор (MigrateOn/MigrateOff) — тем же
	// ключам здесь взяться неоткуда, а дубль будил бы подписчиков шины
	// (deviceproxy.Reconcile, SyncAWGOutbounds) второй раз за одно нажатие.
	response.Success(w, map[string]any{"enabled": req.Enabled, "migrated": true})
}

// DelayCheck handles POST /api/singbox/tunnels/delay-check?tag=X.
//
//	@Summary		Sing-box delay check
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Param			tag	query	string	true	"Tunnel tag"
//	@Success		200	{object}	APIEnvelope
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels/delay-check [post]
func (h *SingboxHandler) DelayCheck(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	tag := r.URL.Query().Get("tag")
	if tag == "" {
		response.BadRequest(w, "tag required")
		return
	}
	if h.delayChecker == nil {
		response.InternalError(w, "delay checker not wired")
		return
	}
	delay, err := h.delayChecker.CheckOne(r.Context(), tag)
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, map[string]any{"tag": tag, "delay": delay})
}

// DelayChecker exposes the latency prober so other wiring (the MCP
// adapter) can reuse the one instance that already runs periodically —
// a second checker would double the probes against the same proxies.
func (h *SingboxHandler) DelayChecker() *singbox.DelayChecker { return h.delayChecker }

// Status handles GET /api/singbox/status.
//
//	@Summary		Sing-box status
//	@Tags			singbox
//	@Description	Available when sing-box integration is enabled in the build.
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SingboxStatusResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/status [get]
func (h *SingboxHandler) Status(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	s := h.op.GetStatus(r.Context())
	response.Success(w, singboxStatusData(s))
}

// Install handles POST /api/singbox/install.
// Returns the fresh status so the client can update cache without refetch.
// Also publishes a resource:invalidated hint so other tabs/subscribers refresh.
//
//	@Summary		Install sing-box
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	APIEnvelope
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		409	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//
// @Param syncId query string false "Retry only this synchronization task"
// @Param reinstall query bool false "Explicitly replace an installed binary"
//
//	@Router			/singbox/install [post]
func (h *SingboxHandler) Install(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	q := r.URL.Query()
	id := q.Get("syncId")
	if q.Has("syncId") && (id == "" || q.Has("reinstall")) {
		response.ErrorWithStatus(w, http.StatusBadRequest, "Missing sync ID", "SYNC_CHANGED")
		return
	}
	if err := h.op.InstallRequest(r.Context(), id, q.Get("reinstall") == "true"); err != nil {
		if errors.Is(err, singbox.ErrRecoveryRunning) {
			response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "RECOVERY_RUNNING")
			return
		}
		if h.syncFailure(w, err) {
			return
		}
		if errors.Is(err, singbox.ErrInstallInProgress) {
			response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "INSTALL_IN_PROGRESS")
			return
		}
		if errors.Is(err, singbox.ErrNoSpace) {
			// Статус мог устареть с последнего опроса — пусть UI перечитает
			// required/free и покажет баннер «нет места».
			h.bus.PublishInvalidated(events.ResourceSingboxStatus, "no-space")
			writeDownloadFailure(w, http.StatusConflict, err, "NO_SPACE")
			return
		}
		h.bus.PublishInvalidated(events.ResourceSingboxStatus, "install-failed")
		if !partialDownloadError(w, err) {
			response.InternalError(w, err.Error())
		}
		return
	}
	s := h.op.GetStatus(r.Context())
	h.bus.PublishInvalidated(events.ResourceSingboxStatus, "installed")
	// sysInfo.singbox mirrors the installed flag on its own 30s cadence;
	// invalidate it too so UI paths that still read SystemInfo.singbox
	// (e.g. the tunnels-page tab guard) see the change immediately
	// instead of waiting up to 30s for the next poll tick.
	h.bus.PublishInvalidated(events.ResourceSysInfo, "singbox-installed")
	response.Success(w, singboxStatusData(s))
}

// Uninstall handles POST /api/singbox/uninstall.
// Останавливает движок и удаляет его артефакты: бинарь, слоты config.d, кэш
// FakeIP, pid и журналы процесса. Настройки AWGM (подписки, правила
// маршрутизации, device-proxy) сохраняются — повторная установка возвращает
// рабочее состояние.
//
//	@Summary		Uninstall sing-box
//	@Description	Останавливает движок и удаляет бинарь с его конфигурацией. Отклоняется, пока включена маршрутизация sing-box.
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SingboxStatusResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		409	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/uninstall [post]
func (h *SingboxHandler) Uninstall(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	// Гейт: движок под включённой маршрутизацией снимать нельзя — правила
	// iptables, OpkgTun и ACL остались бы висеть без процесса, который их
	// обслуживает, и трафик встал бы (issue #771).
	if h.routingEnabled() {
		response.ErrorWithStatus(w, http.StatusConflict,
			"сначала выключите маршрутизацию sing-box", "SINGBOX_ROUTING_ENABLED")
		return
	}
	if h.op == nil {
		response.InternalError(w, "sing-box operator not wired")
		return
	}
	if err := h.op.Uninstall(r.Context()); err != nil {
		h.bus.PublishInvalidated(events.ResourceSingboxStatus, "uninstall-failed")
		if errors.Is(err, singbox.ErrInstallInProgress) {
			response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "INSTALL_IN_PROGRESS")
			return
		}
		response.InternalError(w, err.Error())
		return
	}
	s := h.op.GetStatus(r.Context())
	h.bus.PublishInvalidated(events.ResourceSingboxStatus, "uninstalled")
	h.bus.PublishInvalidated(events.ResourceSysInfo, "singbox-uninstalled")
	response.Success(w, singboxStatusData(s))
}

// routingEnabled сообщает, работает ли сейчас маршрутизация sing-box. Нет
// доступа к настройкам — считаем, что работает: отказать по незнанию безопаснее,
// чем снести движок из-под живых правил.
func (h *SingboxHandler) routingEnabled() bool {
	if h.settingsStore == nil {
		return true
	}
	st, err := h.settingsStore.Get()
	if err != nil {
		return true
	}
	return st.SingboxRouter.Enabled
}

// Update handles POST /api/singbox/update.
// Replaces the installed managed sing-box binary with the version this
// awg-manager build is pinned to. No-op when versions match. Returns the fresh
// status so the client can clear its update prompt without a separate refetch.
//
//	@Summary		Update managed sing-box binary
//	@Description	Replaces the currently-installed managed sing-box with the version this awg-manager build is pinned to. No-op when versions match.
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SingboxStatusResponse
//	@Failure		405	{object}	APIErrorEnvelope
//	@Failure		409	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/update [post]
func (h *SingboxHandler) Update(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	if err := h.op.Update(r.Context()); err != nil {
		if h.syncFailure(w, err) {
			return
		}
		if errors.Is(err, singbox.ErrInstallInProgress) {
			response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "INSTALL_IN_PROGRESS")
			return
		}
		if errors.Is(err, singbox.ErrNoSpace) {
			// Статус мог устареть с последнего опроса — пусть UI перечитает
			// required/free и покажет баннер «нет места».
			h.bus.PublishInvalidated(events.ResourceSingboxStatus, "no-space")
			writeDownloadFailure(w, http.StatusConflict, err, "NO_SPACE")
			return
		}
		h.bus.PublishInvalidated(events.ResourceSingboxStatus, "update-failed")
		if !partialDownloadError(w, err) {
			response.InternalError(w, err.Error())
		}
		return
	}
	s := h.op.GetStatus(r.Context())
	h.bus.PublishInvalidated(events.ResourceSingboxStatus, "updated")
	h.bus.PublishInvalidated(events.ResourceSysInfo, "singbox-updated")
	response.Success(w, singboxStatusData(s))
}

// Control handles POST /api/singbox/control.
// Body: {"action": "start"|"stop"|"restart"}.
// Returns the fresh status so the client can update its cache.
//
//	@Summary		Control sing-box process
//	@Description	Starts, stops, or restarts the sing-box engine. Returns the fresh status snapshot.
//	@Tags			singbox
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		SingboxControlRequest	true	"Action to perform"
//	@Success		200		{object}	SingboxStatusResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/control [post]
func (h *SingboxHandler) Control(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	var req SingboxControlRequest
	if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
		response.Error(w, "invalid request", "INVALID_REQUEST")
		return
	}
	h.log.Info("single-control", "", "requested action="+req.Action)
	if err := h.op.Control(r.Context(), req.Action); err != nil {
		if errors.Is(err, singbox.ErrStoppedByEngine) {
			response.ErrorWithStatus(w, http.StatusConflict, stopFircFirst, "FIRC_ACTIVE")
			return
		}
		response.Error(w, err.Error(), "SINGBOX_CONTROL_ERROR")
		return
	}
	s := h.op.GetStatus(r.Context())
	h.bus.PublishInvalidated(events.ResourceSingboxStatus, "control-"+req.Action)
	response.Success(w, singboxStatusData(s))
}

// stopFircFirst — отказ запуска sing-box, пока включён AWGM Route.
const stopFircFirst = "Сначала остановите AWGM Route."

// ListTunnels handles GET /api/singbox/tunnels.
// Returns all tunnels enriched with per-tunnel connectivity from the Clash API.
// The single-tunnel variant lives at its own path /singbox/tunnels/get — the
// response shapes differ, so they must not share a path/method (#520).
//
//	@Summary		List sing-box tunnels
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SingboxTunnelsResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels [get]
func (h *SingboxHandler) ListTunnels(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	out, err := h.enrichedTunnels(r.Context())
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, out)
}

type singboxConnectivity struct {
	Connected bool `json:"connected"`
	Latency   *int `json:"latency"`
}

type singboxEnrichedTunnel struct {
	singbox.TunnelInfo
	Connectivity singboxConnectivity `json:"connectivity"`
}

// enrichedTunnels returns the current tunnel list enriched with per-tunnel
// connectivity from the Clash API — the same shape emitted by ListTunnels,
// used by mutation handlers that return fresh state.
func (h *SingboxHandler) enrichedTunnels(ctx context.Context) ([]singboxEnrichedTunnel, error) {
	list, err := h.op.ListTunnels(ctx)
	if err != nil {
		return nil, err
	}
	out := make([]singboxEnrichedTunnel, 0, len(list))
	proxies, _ := h.op.Clash().GetProxies() // best-effort; ignore error
	for _, t := range list {
		e := singboxEnrichedTunnel{TunnelInfo: t}
		if p, ok := proxies[t.Tag]; ok && len(p.History) > 0 {
			d := p.History[len(p.History)-1].Delay
			if d > 0 {
				e.Connectivity.Connected = true
				dd := d
				e.Connectivity.Latency = &dd
			}
		}
		out = append(out, e)
	}
	return out, nil
}

// SingboxAddTunnelsRequest is the body of POST /api/singbox/tunnels.
type SingboxAddTunnelsRequest struct {
	Links string `json:"links" example:"vless://...\nhy2://..."`
}

// SingboxOutboundRequest is the body of PUT /api/singbox/tunnels.
type SingboxOutboundRequest struct {
	Outbound json.RawMessage `json:"outbound" swaggertype:"object"`
}

// SingboxShareLinkRequest is the body of POST /api/singbox/tunnels/share-link.
type SingboxShareLinkRequest struct {
	Outbound json.RawMessage `json:"outbound" swaggertype:"object"`
	Label    string          `json:"label,omitempty"`
}

// AddTunnels handles POST /api/singbox/tunnels.
// Body: {"links": "vless://...\nhy2://..."}. Returns imported tunnels and per-line errors.
//
//	@Summary		Add sing-box tunnel(s)
//	@Tags			singbox
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		SingboxAddTunnelsRequest	true	"Share links, one per line"
//	@Success		200	{object}	APIEnvelope
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		422	{object}	APIErrorEnvelope	"TrustTunnel config with several addresses — create a server group (TRUSTTUNNEL_MULTI_ADDRESS)"
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels [post]
func (h *SingboxHandler) AddTunnels(w http.ResponseWriter, r *http.Request) {
	body, ok := parseJSON[SingboxAddTunnelsRequest](w, r, http.MethodPost)
	if !ok {
		return
	}

	batch := singbox.ParseTunnelLinksInput(body.Links)
	// Мульти-адресный TrustTunnel-конфиг — это Группа серверов, не N одиночных
	// туннелей (spec-manager.md п. 4). n — число мульти-адресных outbound'ов во
	// всём батче (может прийти из нескольких склеенных конфигов), не адресов
	// одного конфига. Отбиваем ДО записи, фронт переводит в группу.
	if n := trustTunnelAddressCount(batch.Outbounds); n > 1 {
		response.ErrorWithData(w, http.StatusUnprocessableEntity,
			fmt.Sprintf("TrustTunnel-конфиг с несколькими адресами (%d) — создайте Группу серверов", n),
			"TRUSTTUNNEL_MULTI_ADDRESS", map[string]int{"addresses": n})
		return
	}
	for _, p := range batch.Outbounds {
		if err := h.validateOutboundBind(r.Context(), p.Outbound); err != nil {
			response.BadRequest(w, err.Error())
			return
		}
	}

	h.log.Info("single-add", "", "requested via API")
	added, errs, err := h.op.AddTunnels(r.Context(), body.Links)
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	type errItem struct {
		Line  int    `json:"line"`
		Input string `json:"input"`
		Error string `json:"error"`
	}
	if added == nil {
		added = []singbox.TunnelInfo{}
	}
	if len(added) > 0 {
		h.bus.PublishInvalidated(events.ResourceSingboxTunnels, "tunnel-added")
	}
	fresh, ferr := h.enrichedTunnels(r.Context())
	if ferr != nil {
		response.InternalError(w, ferr.Error())
		return
	}
	resp := struct {
		Imported []singbox.TunnelInfo    `json:"imported"`
		Errors   []errItem               `json:"errors"`
		Tunnels  []singboxEnrichedTunnel `json:"tunnels"`
	}{Imported: added, Errors: []errItem{}, Tunnels: fresh}
	for _, e := range errs {
		resp.Errors = append(resp.Errors, errItem{Line: e.Line, Input: e.Input, Error: e.Err.Error()})
	}
	response.Success(w, resp)
}

// trustTunnelAddressCount returns how many parsed outbounds came from a
// multi-address TrustTunnel config (Task 2 marks each of them).
func trustTunnelAddressCount(parsed []vlink.ParsedOutbound) int {
	n := 0
	for _, p := range parsed {
		if p.MultiAddress {
			n++
		}
	}
	return n
}

// GetTunnel handles GET /api/singbox/tunnels/get?tag={tag}. The response
// data shape differs from the list endpoint — a dedicated path keeps the
// swagger spec (and the frontend runtime validation generated from it)
// truthful: one path/method — one schema (#520).
//
//	@Summary		Get single sing-box tunnel outbound
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Param			tag	query		string	true	"Outbound tag"
//	@Success		200	{object}	SingboxTunnelGetResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		404	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels/get [get]
func (h *SingboxHandler) GetTunnel(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	tag := r.URL.Query().Get("tag")
	if tag == "" {
		response.BadRequest(w, "tag required")
		return
	}
	ob, err := h.op.GetTunnel(r.Context(), tag)
	if err != nil {
		if errors.Is(err, singbox.ErrTunnelNotFound) {
			response.ErrorWithStatus(w, http.StatusNotFound, err.Error(), "NOT_FOUND")
		} else {
			response.InternalError(w, err.Error())
		}
		return
	}
	response.Success(w, map[string]interface{}{"tag": tag, "outbound": json.RawMessage(ob)})
}

// ExportShareLink handles POST /api/singbox/tunnels/share-link.
// Body: {"outbound":{...},"label":"optional fragment"}.
//
//	@Summary		Export sing-box tunnel as share-link
//	@Tags			singbox
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		SingboxShareLinkRequest	true	"Outbound to export"
//	@Success		200	{object}	APIEnvelope
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels/share-link [post]
func (h *SingboxHandler) ExportShareLink(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPost {
		response.MethodNotAllowed(w)
		return
	}
	body, ok := parseJSON[SingboxShareLinkRequest](w, r, http.MethodPost)
	if !ok {
		return
	}
	if len(bytes.TrimSpace(body.Outbound)) == 0 {
		response.BadRequest(w, "outbound required")
		return
	}
	link, err := vlink.EncodeOutbound(body.Outbound, body.Label)
	if err != nil {
		if errors.Is(err, vlink.ErrEncodeUnsupported) {
			response.Error(w, err.Error(), "ENCODE_UNSUPPORTED")
		} else {
			response.BadRequest(w, err.Error())
		}
		return
	}
	response.Success(w, map[string]string{"link": link})
}

// UpdateTunnel handles PUT /api/singbox/tunnels?tag={tag}.
// Body: {"outbound": {...}}.
//
//	@Summary		Update sing-box tunnel
//	@Tags			singbox
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			tag		query		string					true	"Tunnel tag"
//	@Param			body	body		SingboxOutboundRequest	true	"Outbound JSON (any sing-box options)"
//	@Success		200	{object}	SingboxTunnelsResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels [put]
func (h *SingboxHandler) UpdateTunnel(w http.ResponseWriter, r *http.Request) {
	body, ok := parseJSON[SingboxOutboundRequest](w, r, http.MethodPut)
	if !ok {
		return
	}
	tag := r.URL.Query().Get("tag")
	if tag == "" {
		response.BadRequest(w, "tag required")
		return
	}

	if err := h.validateOutboundBind(r.Context(), body.Outbound); err != nil {
		response.BadRequest(w, err.Error())
		return
	}

	h.log.Info("single-update", tag, "requested via API")
	if err := h.op.UpdateTunnel(r.Context(), tag, body.Outbound); err != nil {
		response.InternalError(w, err.Error())
		return
	}
	h.bus.PublishInvalidated(events.ResourceSingboxTunnels, "tunnel-updated")
	out, err := h.enrichedTunnels(r.Context())
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, out)
}

// SingboxRenameRequest is the body for PATCH /singbox/tunnels/rename.
type SingboxRenameRequest struct {
	OldTag string `json:"oldTag" example:"proxy-01"`
	NewTag string `json:"newTag" example:"proxy-eu"`
}

// RenameTunnel handles PATCH /api/singbox/tunnels/rename.
//
//	@Summary		Rename sing-box tunnel tag
//	@Tags			singbox
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			request	body		SingboxRenameRequest	true	"Old and new tag"
//	@Success		200		{object}	SingboxTunnelsResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		404		{object}	APIErrorEnvelope
//	@Failure		409		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels/rename [patch]
func (h *SingboxHandler) RenameTunnel(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodPatch {
		response.MethodNotAllowed(w)
		return
	}
	var body SingboxRenameRequest
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
		response.BadRequest(w, "invalid request")
		return
	}
	if body.OldTag == "" || body.NewTag == "" {
		response.BadRequest(w, "oldTag and newTag required")
		return
	}
	h.log.Info("single-rename", body.OldTag, "requested via API")
	if err := h.op.RenameTunnel(r.Context(), body.OldTag, body.NewTag); err != nil {
		switch {
		case errors.Is(err, singbox.ErrInvalidTunnelTag):
			response.BadRequest(w, err.Error())
		case errors.Is(err, singbox.ErrTunnelNotFound):
			response.ErrorWithStatus(w, http.StatusNotFound, err.Error(), "NOT_FOUND")
		case errors.Is(err, singbox.ErrTunnelTagConflict):
			response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "TAG_CONFLICT")
		default:
			response.InternalError(w, err.Error())
		}
		return
	}
	h.bus.PublishInvalidated(events.ResourceSingboxTunnels, "tunnel-renamed")
	out, err := h.enrichedTunnels(r.Context())
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, out)
}

// CheckConnectivity performs connectivity test through a sing-box tunnel.
//
//	@Summary		Sing-box tunnel connectivity test
//	@Description	Tests connectivity through a sing-box tunnel. Provide either `tag` (resolved to tunnel kernel interface) or `iface` (direct kernel interface override, useful for subscription tests).
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Param			tag		query		string	false	"Tunnel tag (required when iface is not set)"
//	@Param			iface	query		string	false	"Kernel interface override (e.g. t2s12)"
//	@Success		200		{object}	APIEnvelope
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		404		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels/test/connectivity [get]
func (h *SingboxHandler) CheckConnectivity(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	tag := r.URL.Query().Get("tag")
	ifaceOverride := r.URL.Query().Get("iface")
	if tag == "" && ifaceOverride == "" {
		response.BadRequest(w, "tag or iface required")
		return
	}

	iface := ifaceOverride
	if iface == "" {
		if h.op == nil {
			response.InternalError(w, "singbox operator not wired")
			return
		}
		var err error
		iface, err = h.resolveTunnelInterface(r.Context(), tag)
		if err != nil {
			if errors.Is(err, singbox.ErrTunnelNotFound) {
				response.ErrorWithStatus(w, http.StatusNotFound, err.Error(), "NOT_FOUND")
			} else if errors.Is(err, errTunnelNoInterface) {
				response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "NO_INTERFACE")
			} else {
				response.InternalError(w, err.Error())
			}
			return
		}
	}

	result := checkConnectivityByInterfaceURL(r.Context(), iface, h.connectivityCheckURL())
	response.Success(w, result)
}

func (h *SingboxHandler) connectivityCheckURL() string {
	if h == nil || h.settingsStore == nil {
		return storage.DefaultConnectivityCheckURL
	}
	settings, err := h.settingsStore.Get()
	if err != nil || settings == nil || strings.TrimSpace(settings.ConnectivityCheckURL) == "" {
		return storage.DefaultConnectivityCheckURL
	}
	return strings.TrimSpace(settings.ConnectivityCheckURL)
}

// CheckIP tests IP through a sing-box tunnel.
//
//	@Summary		Sing-box tunnel IP test
//	@Description	Resolves current external IP through a sing-box tunnel. Provide either `tag` (resolved to tunnel kernel interface) or `iface` (direct kernel interface override, useful for subscription tests). Optional `service` overrides IP-check endpoint.
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Param			tag		query		string	false	"Tunnel tag (required when iface is not set)"
//	@Param			iface	query		string	false	"Kernel interface override (e.g. t2s12)"
//	@Param			service	query		string	false	"Custom IP-check service URL"
//	@Success		200		{object}	APIEnvelope
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		404		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels/test/ip [get]
func (h *SingboxHandler) CheckIP(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	tag := r.URL.Query().Get("tag")
	ifaceOverride := r.URL.Query().Get("iface")
	if tag == "" && ifaceOverride == "" {
		response.BadRequest(w, "tag or iface required")
		return
	}

	iface := ifaceOverride
	if iface == "" {
		if h.op == nil {
			response.InternalError(w, "singbox operator not wired")
			return
		}
		var err error
		iface, err = h.resolveTunnelInterface(r.Context(), tag)
		if err != nil {
			if errors.Is(err, singbox.ErrTunnelNotFound) {
				response.ErrorWithStatus(w, http.StatusNotFound, err.Error(), "NOT_FOUND")
			} else if errors.Is(err, errTunnelNoInterface) {
				response.ErrorWithStatus(w, http.StatusBadRequest, err.Error(), "NO_INTERFACE")
			} else {
				response.InternalError(w, err.Error())
			}
			return
		}
	}

	service := r.URL.Query().Get("service")
	result, err := checkIPByInterface(r.Context(), iface, service)
	if err != nil {
		response.Error(w, err.Error(), "IP_CHECK_FAILED")
		return
	}
	response.Success(w, result)
}

func (h *SingboxHandler) resolveTunnelInterface(ctx context.Context, tag string) (string, error) {
	tunnels, err := h.op.ListTunnels(ctx)
	if err != nil {
		return "", err
	}
	return resolveTunnelInterfaceFromList(tunnels, tag)
}

func resolveTunnelInterfaceFromList(tunnels []singbox.TunnelInfo, tag string) (string, error) {
	for _, t := range tunnels {
		if t.Tag == tag {
			if t.KernelInterface == "" {
				return "", fmt.Errorf("%w: %s", errTunnelNoInterface, tag)
			}
			return t.KernelInterface, nil
		}
	}
	return "", fmt.Errorf("%w: %s", singbox.ErrTunnelNotFound, tag)
}

// SpeedTestStream handles GET /api/singbox/tunnels/test/speed/stream?tag=X&server=Y&port=Z.
// Runs download then upload sequentially, keyed by sing-box tunnel tag.
// Streams events via SSE: phase, interval, result, done, error.
//
// Optional `iface` query param overrides the tag→interface resolution
// (subscription cards use it to test the composite NDMS Proxy
// interface directly). When NDMS Proxy is globally disabled the
// override is rejected with 412 PROXY_DISABLED — the t2sN/ProxyN
// composite interface no longer exists, so iperf against it would
// silently fail or hang.
//
//	@Summary		Sing-box tunnel speed test stream
//	@Tags			singbox
//	@Produce		text/event-stream
//	@Security		CookieAuth
//	@Param			tag		query	string	true	"Sing-box outbound tag"
//	@Param			server	query	string	true	"iperf3 server host"
//	@Param			port	query	int		true	"iperf3 server port"
//	@Param			iface	query	string	false	"Kernel interface override (NDMS Proxy must be enabled)"
//	@Success		200	{string}	string	"SSE stream"
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		404	{object}	APIErrorEnvelope	"Tunnel tag not found"
//	@Failure		412	{object}	APIErrorEnvelope	"NDMS Proxy disabled — iface override unavailable"
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels/test/speed/stream [get]
func (h *SingboxHandler) SpeedTestStream(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	tag := r.URL.Query().Get("tag")
	server := r.URL.Query().Get("server")
	portStr := r.URL.Query().Get("port")
	ifaceOverride := r.URL.Query().Get("iface")
	if tag == "" || server == "" || portStr == "" {
		response.BadRequest(w, "tag, server, port required")
		return
	}
	port, err := strconv.Atoi(portStr)
	if err != nil || port < 1 || port > 65535 {
		response.BadRequest(w, "invalid port")
		return
	}
	if h.testingSvc == nil {
		response.InternalError(w, "testing service not wired")
		return
	}
	if h.op == nil {
		response.InternalError(w, "singbox operator not wired")
		return
	}

	// When iface is supplied, the caller already knows the kernel TUN
	// (e.g. SubscriptionActiveCard derives it from sub.proxyIndex). Skip
	// the tag-to-tunnel lookup in that case — selector outbounds (used by
	// subscriptions) are filtered out of ListTunnels so a tag lookup
	// would otherwise 404 on every subscription speedtest attempt.
	//
	// But: the override only makes sense when NDMS Proxy is globally on
	// — t2sN/ProxyN composites do not exist otherwise. Reject directly
	// rather than letting iperf3 silently hang against a torn-down iface.
	iface := ifaceOverride
	if iface != "" && !strings.HasPrefix(iface, "tunvless") && h.settings != nil && !h.settings.IsSingboxNDMSProxyEnabled() {
		response.ErrorWithStatus(w, http.StatusPreconditionFailed,
			"NDMS Proxy disabled — iface override unavailable (composite interface no longer exists)",
			"PROXY_DISABLED")
		return
	}
	if iface == "" {
		iface, err = h.resolveTunnelInterface(r.Context(), tag)
		if err != nil {
			if errors.Is(err, singbox.ErrTunnelNotFound) {
				response.ErrorWithStatus(w, http.StatusNotFound, "tunnel tag not found", "NOT_FOUND")
			} else if errors.Is(err, errTunnelNoInterface) {
				response.ErrorWithStatus(w, http.StatusBadRequest, "tunnel has no kernel interface", "NO_INTERFACE")
			} else {
				response.InternalError(w, err.Error())
			}
			return
		}
	}

	flusher, ok := w.(http.Flusher)
	if !ok {
		response.InternalError(w, "streaming not supported")
		return
	}
	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-cache")
	w.Header().Set("Connection", "keep-alive")
	flusher.Flush()

	sendEvent := func(name, data string) {
		fmt.Fprintf(w, "event: %s\ndata: %s\n\n", name, data)
		flusher.Flush()
	}
	sendJSON := func(name string, v any) {
		b, _ := json.Marshal(v)
		sendEvent(name, string(b))
	}

	// 1) Download
	sendJSON("phase", map[string]any{"phase": "download"})
	dlRes, err := h.testingSvc.SpeedTestStreamByIface(r.Context(), iface, server, port, "download",
		func(iv testing.SpeedTestInterval) {
			sendJSON("interval", map[string]any{
				"phase":     "download",
				"second":    iv.Second,
				"bandwidth": iv.Bandwidth,
			})
		})
	if err != nil {
		sendJSON("error", err.Error())
		return
	}
	sendJSON("result", map[string]any{
		"phase":       "download",
		"server":      dlRes.Server,
		"direction":   dlRes.Direction,
		"bandwidth":   dlRes.Bandwidth,
		"bytes":       dlRes.Bytes,
		"duration":    dlRes.Duration,
		"retransmits": dlRes.Retransmits,
	})

	// 2) Upload
	sendJSON("phase", map[string]any{"phase": "upload"})
	upRes, err := h.testingSvc.SpeedTestStreamByIface(r.Context(), iface, server, port, "upload",
		func(iv testing.SpeedTestInterval) {
			sendJSON("interval", map[string]any{
				"phase":     "upload",
				"second":    iv.Second,
				"bandwidth": iv.Bandwidth,
			})
		})
	if err != nil {
		sendJSON("error", err.Error())
		return
	}
	sendJSON("result", map[string]any{
		"phase":       "upload",
		"server":      upRes.Server,
		"direction":   upRes.Direction,
		"bandwidth":   upRes.Bandwidth,
		"bytes":       upRes.Bytes,
		"duration":    upRes.Duration,
		"retransmits": upRes.Retransmits,
	})

	sendEvent("done", "{}")
}

// DeleteTunnel handles DELETE /api/singbox/tunnels?tag={tag}.
//
//	@Summary		Delete sing-box tunnel
//	@Tags			singbox
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SingboxTunnelsResponse
//	@Failure		400	{object}	APIErrorEnvelope
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/singbox/tunnels [delete]
func (h *SingboxHandler) DeleteTunnel(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodDelete {
		response.MethodNotAllowed(w)
		return
	}
	tag := r.URL.Query().Get("tag")
	if tag == "" {
		response.BadRequest(w, "tag required")
		return
	}
	h.log.Info("single-remove", tag, "requested via API")
	if err := tunnelservice.CheckOutboundTagReferences(tag, tag, h.deviceProxyRefs, h.routerRefs); err != nil {
		var refErr tunnelservice.ErrTunnelReferenced
		if errors.As(err, &refErr) {
			h.log.Info("single-remove", tag, "Refused: "+refErr.Error())
			WriteTunnelReferenced(w, refErr)
			return
		}
	}
	if err := h.op.RemoveTunnel(r.Context(), tag); err != nil {
		response.InternalError(w, err.Error())
		return
	}
	h.bus.PublishInvalidated(events.ResourceSingboxTunnels, "tunnel-removed")
	out, err := h.enrichedTunnels(r.Context())
	if err != nil {
		response.InternalError(w, err.Error())
		return
	}
	response.Success(w, out)
}

func (h *SingboxHandler) syncFailure(w http.ResponseWriter, err error) bool {
	if errors.Is(err, singbox.ErrSyncChanged) {
		response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "SYNC_CHANGED")
		return true
	}
	var incomplete *singbox.SyncIncomplete
	if errors.As(err, &incomplete) {
		h.bus.PublishInvalidated(events.ResourceSingboxStatus, "sync-pending")
		h.bus.PublishInvalidated(events.ResourceSysInfo, "singbox-installed")
		response.ErrorWithData(w, http.StatusConflict, err.Error(), "SYNC_INCOMPLETE", incomplete)
		return true
	}
	return false
}
