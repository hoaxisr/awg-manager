package api

import (
	"context"
	"encoding/json"
	"fmt"
	"io"
	"net/http"
	"slices"
	"strconv"
	"strings"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/logging"
	ndms "github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/obfuscator"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/storage"
	"github.com/hoaxisr/awg-manager/internal/testing"
	"github.com/hoaxisr/awg-manager/internal/tunnel/nwg"
	"github.com/hoaxisr/awg-manager/internal/tunnel/systemtunnel"
	"github.com/hoaxisr/awg-manager/internal/warpscout"
)

// ── Response DTOs ────────────────────────────────────────────────

// SystemTunnelPeerDTO mirrors the peer field in SystemTunnel.
type SystemTunnelPeerDTO struct {
	PublicKey     string `json:"publicKey" example:"CCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCCC="`
	Endpoint      string `json:"endpoint" example:"vpn2.example.com:51820"`
	RxBytes       int64  `json:"rxBytes" example:"2097152"`
	TxBytes       int64  `json:"txBytes" example:"1048576"`
	LastHandshake string `json:"lastHandshake" example:"2024-01-15T10:30:00Z"`
	Online        bool   `json:"online" example:"true"`
}

// SystemTunnelDTO mirrors frontend SystemTunnel.
type SystemTunnelDTO struct {
	ID            string               `json:"id" example:"Wireguard0"`
	InterfaceName string               `json:"interfaceName" example:"Wireguard0"`
	Description   string               `json:"description" example:"Home Server"`
	Status        string               `json:"status" example:"up"`
	Connected     bool                 `json:"connected" example:"true"`
	MTU           int                  `json:"mtu" example:"1420"`
	Peer          *SystemTunnelPeerDTO `json:"peer,omitempty"`
	// External — "phobos": интерфейс создан установщиком Phobos
	// (description Phobos-…) и установка на месте; не наш, не перенимается.
	External      string            `json:"external,omitempty" example:"phobos"`
	WarpAutopilot *WarpAutopilotDTO `json:"warpAutopilot,omitempty"`
}

// SystemTunnelsResponse is the envelope for GET /system-tunnels.
type SystemTunnelsResponse struct {
	Success bool              `json:"success" example:"true"`
	Data    []SystemTunnelDTO `json:"data"`
}

// SystemTunnelsHandler handles system WireGuard tunnel operations.
type SystemTunnelsHandler struct {
	svc           systemtunnel.Service
	settings      *storage.SettingsStore
	awgStore      *storage.AWGTunnelStore
	appLog        *logging.ScopedLogger
	warpAutopilot WarpAutopilotProvider
	// connTracker: авто-чеки фронта повторяются при каждой навигации —
	// в журнал идут переходы, повторы одного исхода только на debug.
	connTracker *logging.TransitionTracker
}

// SetWarpAutopilotProvider подключает источник статусов автопилота WARP.
func (h *SystemTunnelsHandler) SetWarpAutopilotProvider(p WarpAutopilotProvider) {
	h.warpAutopilot = p
}

func lookupSystemWarpAutopilot(watched map[string]ndms.WarpAutopilotInfo, id string) *ndms.WarpAutopilotInfo {
	if len(watched) == 0 || id == "" {
		return nil
	}
	info, ok := watched[string(warpscout.TargetSystem)+":"+id]
	if !ok {
		return nil
	}
	cp := info
	return &cp
}

func overlaySystemWarpAutopilot(items []ndms.SystemWireguardTunnel, provider WarpAutopilotProvider) {
	var watched map[string]ndms.WarpAutopilotInfo
	if provider != nil {
		watched = provider()
	}
	for i := range items {
		items[i].WarpAutopilot = lookupSystemWarpAutopilot(watched, items[i].ID)
	}
}

// NewSystemTunnelsHandler creates a new system tunnels handler.
func NewSystemTunnelsHandler(svc systemtunnel.Service, settings *storage.SettingsStore, awgStore *storage.AWGTunnelStore, appLogger logging.AppLogger) *SystemTunnelsHandler {
	return &SystemTunnelsHandler{
		svc:         svc,
		settings:    settings,
		awgStore:    awgStore,
		appLog:      logging.NewScopedLogger(appLogger, logging.GroupSystem, logging.SubSystemTunnel),
		connTracker: logging.NewTransitionTracker(),
	}
}

func (h *SystemTunnelsHandler) validateName(w http.ResponseWriter, name string) bool {
	if name == "" {
		response.Error(w, "missing name parameter", "MISSING_NAME")
		return false
	}
	if !isValidWireguardName(name) {
		response.Error(w, "invalid tunnel name", "INVALID_NAME")
		return false
	}
	return true
}

// listSystemTunnels builds the filtered system tunnel list for API response and SSE snapshots.
func (h *SystemTunnelsHandler) listSystemTunnels(ctx context.Context) ([]ndms.SystemWireguardTunnel, error) {
	tunnels, err := h.svc.ListFresh(ctx)
	if err != nil {
		return nil, err
	}

	excludeSet := h.excludedIDs()
	visible := make([]ndms.SystemWireguardTunnel, 0, len(tunnels))
	for _, t := range tunnels {
		if !excludeSet[t.ID] {
			visible = append(visible, t)
		}
	}

	if visible == nil {
		visible = []ndms.SystemWireguardTunnel{}
	}
	markExternal(visible, obfuscator.DetectForeign)
	return visible, nil
}

// PublishLinkChange — хук NDMS: у Wireguard id пропало или вернулось
// рукопожатие. Своего наблюдателя у системных туннелей нет, и карточка
// показывала бы прежнее до случайной перечитки списка. Прочие интерфейсы, свои
// туннели и серверы не публикуются.
//
// Снимок списка интерфейсов сбрасывается до публикации: прочитанный за секунду до
// хука, он отдал бы панели прежнее. Список перечитывается здесь же: чтение,
// начатое до хука, к публикации закончено, и запрос панели к нему не
// присоединится.
func (h *SystemTunnelsHandler) PublishLinkChange(ctx context.Context, id string, ifaces interface{ Invalidate(name string) }, bus *events.Bus) {
	if !isValidWireguardName(id) || h.excludedIDs()[id] {
		return
	}
	ifaces.Invalidate(id)
	// При сбое RCI здесь прежний список; ошибка — списка не было ни разу, и
	// панели устареть нечему.
	list, _ := h.listSystemTunnels(ctx)
	// Нет в списке — встроенный сервер. Не поднят — рукопожатия карточка не
	// показывает, а создаваемый нами туннель, ещё не записанный в стор, мелькнул
	// бы в «системных».
	if !slices.ContainsFunc(list, func(t ndms.SystemWireguardTunnel) bool { return t.ID == id && t.Status == "up" }) {
		return
	}
	bus.PublishInvalidated(events.ResourceTunnels, "ndms-link")
}

// excludedIDs — Wireguard, которые панель показывает не как системные туннели:
// server-marked, managed server, and AWG Manager-managed NativeWG tunnels.
func (h *SystemTunnelsHandler) excludedIDs() map[string]bool {
	serverIfaces := h.settings.GetServerInterfaces()
	managedNWG := managedNativeWGNames(h.awgStore)
	excludeSet := make(map[string]bool, len(serverIfaces)+len(managedNWG)+1)
	for _, id := range serverIfaces {
		excludeSet[id] = true
	}
	for _, id := range managedNWG {
		excludeSet[id] = true
	}
	// Exclude managed server interfaces (shown on /servers page)
	for _, ms := range h.settings.GetManagedServers() {
		if ms.InterfaceName != "" {
			excludeSet[ms.InterfaceName] = true
		}
	}
	return excludeSet
}

// markExternal помечает системные туннели чужой установки Phobos. Условие
// двойное (Q16): и префикс description от их установщика, и след самой
// установки — переименованный чужой интерфейс бейджа не даёт.
//
// detect зовётся ТОЛЬКО когда префикс есть хоть у одного туннеля: поиск следа
// установки читает /proc/*/cmdline по всем процессам, а список системных
// туннелей главная опрашивает каждые 5 секунд.
func markExternal(list []ndms.SystemWireguardTunnel, detect func() obfuscator.Foreign) {
	found := false
	for i := range list {
		if obfuscator.ExternalKind(list[i].Description) != "" {
			found = true
			break
		}
	}
	if !found {
		return
	}
	f := detect()
	if !f.InitScript && !f.ProcessAlive {
		return
	}
	for i := range list {
		list[i].External = obfuscator.ExternalKind(list[i].Description)
	}
}

// List returns all visible (non-hidden) system WireGuard tunnels.
// GET /api/system-tunnels
//
//	@Summary		List system tunnels
//	@Description	Returns all WireGuard tunnels managed by the router OS itself (non-hidden).
//	@Tags			system-tunnels
//	@Produce		json
//	@Security		CookieAuth
//	@Success		200	{object}	SystemTunnelsResponse
//	@Failure		500	{object}	APIErrorEnvelope
//	@Router			/system-tunnels [get]
func (h *SystemTunnelsHandler) List(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}

	tunnels, err := h.listSystemTunnels(r.Context())
	if err != nil {
		response.Error(w, err.Error(), "LIST_FAILED")
		return
	}

	overlaySystemWarpAutopilot(tunnels, h.warpAutopilot)
	response.Success(w, tunnels)
}

// Get returns a single system WireGuard tunnel.
// GET /api/system-tunnels/get?name=Wireguard0
func (h *SystemTunnelsHandler) Get(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	name := r.URL.Query().Get("name")
	if !h.validateName(w, name) {
		return
	}
	tunnel, err := h.svc.Get(r.Context(), name)
	if err != nil {
		response.Error(w, err.Error(), "GET_FAILED")
		return
	}
	if tunnel != nil && h.warpAutopilot != nil {
		tunnel.WarpAutopilot = lookupSystemWarpAutopilot(h.warpAutopilot(), tunnel.ID)
	}
	response.Success(w, tunnel)
}

// ASC handles ASC parameter operations.
// GET /api/system-tunnels/asc?name=X — read params
// POST /api/system-tunnels/asc?name=X — write params
func (h *SystemTunnelsHandler) ASC(w http.ResponseWriter, r *http.Request) {
	switch r.Method {
	case http.MethodGet:
		h.getASC(w, r)
	case http.MethodPost:
		h.setASC(w, r)
	default:
		response.MethodNotAllowed(w)
	}
}

// getASC reads AWG signature/obfuscation params for a system tunnel.
//
//	@Summary		Get system tunnel ASC params
//	@Description	Reads AWG signature/obfuscation parameters for the named system (NativeWG / kernel-WG) tunnel. Data is the raw signature preset object whose shape depends on the active preset.
//	@Tags			system-tunnels
//	@Produce		json
//	@Security		CookieAuth
//	@Param			name	query		string	true	"Tunnel name"
//	@Success		200		{object}	ASCParamsResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/system-tunnels/asc [get]
func (h *SystemTunnelsHandler) getASC(w http.ResponseWriter, r *http.Request) {
	name := r.URL.Query().Get("name")
	if !h.validateName(w, name) {
		return
	}
	params, err := h.svc.GetASCParams(r.Context(), name)
	if err != nil {
		response.Error(w, err.Error(), "GET_ASC_FAILED")
		return
	}
	response.Success(w, json.RawMessage(params))
}

// setASC writes AWG signature/obfuscation params for a system tunnel.
//
//	@Summary		Set system tunnel ASC params
//	@Description	Persists AWG signature/obfuscation parameters for the named system tunnel. Body is the raw ASC JSON object whose shape depends on the active signature preset.
//	@Tags			system-tunnels
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			name	query		string	true	"Tunnel name"
//	@Param			body	body		object	true	"ASC params object"
//	@Success		200		{object}	OkResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/system-tunnels/asc [post]
func (h *SystemTunnelsHandler) setASC(w http.ResponseWriter, r *http.Request) {
	name := r.URL.Query().Get("name")
	if !h.validateName(w, name) {
		return
	}
	r.Body = http.MaxBytesReader(w, r.Body, maxBodySize)
	body, err := io.ReadAll(r.Body)
	if err != nil {
		response.Error(w, "invalid request body", "INVALID_BODY")
		return
	}
	if err := h.svc.SetASCParams(r.Context(), name, body); err != nil {
		response.Error(w, err.Error(), "SET_ASC_FAILED")
		return
	}
	response.Success(w, map[string]bool{"ok": true})
}

// CheckConnectivity performs connectivity test through system tunnel.
// GET /api/system-tunnels/test-connectivity?name=Wireguard0
func (h *SystemTunnelsHandler) CheckConnectivity(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	name := r.URL.Query().Get("name")
	if !h.validateName(w, name) {
		return
	}
	tunnel, err := h.cachedTunnel(r.Context(), name)
	if err != nil {
		response.Error(w, err.Error(), "GET_FAILED")
		return
	}
	if tunnel.Status != "up" {
		// Сброс серии: после подъёма туннеля первый отказ снова Warn.
		h.connTracker.Forget(name)
		response.Success(w, testing.ConnectivityResult{
			Connected: false,
			Reason:    testing.ReasonTunnelNotRunning,
		})
		return
	}
	h.appLog.Debug("connectivity-check", name, fmt.Sprintf("Starting connectivity check for system tunnel %s", name))
	result := checkConnectivityByInterfaceURL(r.Context(), tunnel.InterfaceName, h.connectivityCheckURL())
	latency := ""
	if result.Latency != nil {
		latency = fmt.Sprintf(", latency=%dms", *result.Latency)
	}
	switch obs := h.connTracker.Observe(name, result.Connected); obs.Kind {
	case logging.TransitionNowFailing:
		h.appLog.Warn("connectivity-check", name, fmt.Sprintf("Connectivity check failed: reason=%s", result.Reason))
	case logging.TransitionStillFailing:
		h.appLog.Debug("connectivity-check", name, fmt.Sprintf("Connectivity check still failing (%d in a row): reason=%s", obs.Failures, result.Reason))
	case logging.TransitionRecovered:
		h.appLog.Info("connectivity-check", name, fmt.Sprintf("Connectivity restored after %d failed checks%s", obs.Failures, latency))
	default:
		h.appLog.Debug("connectivity-check", name, fmt.Sprintf("Connectivity check passed%s", latency))
	}
	response.Success(w, result)
}

// cachedTunnel — туннель из кэша состава, а при промахе — с роутера.
// Проверке связности нужны только статус и системное имя, а они держатся в
// кэше хуками NDMS (iflayerchanged сбрасывает его на смене уровня). Карточка
// зовёт проверку раз в минуту на каждый туннель, и отдельное чтение
// `show interface` на каждый вызов было лишним.
func (h *SystemTunnelsHandler) cachedTunnel(ctx context.Context, name string) (*ndms.SystemWireguardTunnel, error) {
	if list, err := h.svc.List(ctx); err == nil {
		for i := range list {
			if list[i].ID == name {
				return &list[i], nil
			}
		}
	}
	return h.svc.Get(ctx, name)
}

func (h *SystemTunnelsHandler) connectivityCheckURL() string {
	if h == nil || h.settings == nil {
		return storage.DefaultConnectivityCheckURL
	}
	settings, err := h.settings.Get()
	if err != nil || settings == nil || strings.TrimSpace(settings.ConnectivityCheckURL) == "" {
		return storage.DefaultConnectivityCheckURL
	}
	return strings.TrimSpace(settings.ConnectivityCheckURL)
}

// CheckIP tests IP through system tunnel.
// GET /api/system-tunnels/test-ip?name=Wireguard0&service=optional
func (h *SystemTunnelsHandler) CheckIP(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	name := r.URL.Query().Get("name")
	if !h.validateName(w, name) {
		return
	}
	tunnel, err := h.svc.Get(r.Context(), name)
	if err != nil {
		response.Error(w, err.Error(), "GET_FAILED")
		return
	}
	service := r.URL.Query().Get("service")
	result, err := checkIPByInterface(r.Context(), tunnel.InterfaceName, service)
	if err != nil {
		response.Error(w, err.Error(), "IP_CHECK_FAILED")
		return
	}
	response.Success(w, result)
}

// SpeedTestStream runs iperf3 speed test with SSE streaming through system tunnel.
// GET /api/system-tunnels/test-speed?name=Wireguard0&server=X&port=N&direction=download|upload
func (h *SystemTunnelsHandler) SpeedTestStream(w http.ResponseWriter, r *http.Request) {
	if r.Method != http.MethodGet {
		response.MethodNotAllowed(w)
		return
	}
	name := r.URL.Query().Get("name")
	if !h.validateName(w, name) {
		return
	}
	tunnel, err := h.svc.Get(r.Context(), name)
	if err != nil {
		response.Error(w, err.Error(), "GET_FAILED")
		return
	}

	server := r.URL.Query().Get("server")
	if server == "" {
		response.Error(w, "missing server parameter", "MISSING_SERVER")
		return
	}
	portStr := r.URL.Query().Get("port")
	port, err := strconv.Atoi(portStr)
	if err != nil || port < 1 || port > 65535 {
		response.Error(w, "invalid port", "INVALID_PORT")
		return
	}
	direction := r.URL.Query().Get("direction")
	if direction != "download" && direction != "upload" {
		response.Error(w, "direction must be 'download' or 'upload'", "INVALID_DIRECTION")
		return
	}

	flusher, ok := w.(http.Flusher)
	if !ok {
		response.Error(w, "streaming not supported", "NO_STREAMING")
		return
	}

	w.Header().Set("Content-Type", "text/event-stream")
	w.Header().Set("Cache-Control", "no-cache")
	w.Header().Set("Connection", "keep-alive")
	flusher.Flush()

	result, err := testing.SpeedTestStreamByInterface(r.Context(), tunnel.InterfaceName, server, port, direction,
		func(interval testing.SpeedTestInterval) {
			data, _ := json.Marshal(interval)
			fmt.Fprintf(w, "event: interval\ndata: %s\n\n", data)
			flusher.Flush()
		},
	)

	if err != nil {
		fmt.Fprintf(w, "event: error\ndata: %s\n\n", err.Error())
		flusher.Flush()
		return
	}

	data, _ := json.Marshal(result)
	fmt.Fprintf(w, "event: result\ndata: %s\n\n", data)
	flusher.Flush()
}

// managedNativeWGNames returns NDMS interface names (e.g. "Wireguard0") of
// all NativeWG tunnels managed by AWG Manager. Used to exclude them from
// system tunnel and server lists.
func managedNativeWGNames(store *storage.AWGTunnelStore) []string {
	if store == nil {
		return nil
	}
	tunnels, err := store.List()
	if err != nil {
		return nil
	}
	var names []string
	for _, t := range tunnels {
		if t.Backend == "nativewg" {
			names = append(names, nwg.NewNWGNames(t.NWGIndex).NDMSName)
		}
	}
	return names
}
