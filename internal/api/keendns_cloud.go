package api

import (
	"context"
	"encoding/json"
	"errors"
	"net/http"
	"strings"
	"time"

	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/keendnscloud"
	"github.com/hoaxisr/awg-manager/internal/ndms"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/storage"
)

// NormalizeKeenDNSCloudInterface converts NDMS tunnel interface IDs
// (OpkgTunN → opkgtunN, WireguardN → nwgN, ProxyN → t2sN) to Linux kernel
// interface names so keendnscloud netdev checks and routing rules work.
func NormalizeKeenDNSCloudInterface(raw string) string {
	raw = strings.TrimSpace(raw)
	if raw == "" {
		return ""
	}
	if strings.HasPrefix(raw, "OpkgTun") || strings.HasPrefix(raw, "Wireguard") || strings.HasPrefix(raw, "Proxy") {
		if kernel, ok := ndms.KernelName(raw); ok {
			return kernel
		}
	}
	return raw
}

// KeenDNSCloudCandidate — интерфейс, который можно выбрать выходом.
type KeenDNSCloudCandidate struct {
	Iface string `json:"iface" example:"opkgtun10"`
	Label string `json:"label" example:"WARP HEL"`
	Up    bool   `json:"up" example:"true"`
}

// KeenDNSCloudStatus — наблюдаемое состояние модуля.
type KeenDNSCloudStatus struct {
	Enabled bool `json:"enabled" example:"true"`
	// Active — облако сейчас идёт через туннель; false при включённом модуле — резерв на основной канал.
	Active    bool   `json:"active" example:"true"`
	Addresses int    `json:"addresses" example:"17"`
	UpdatedAt int64  `json:"updatedAt,omitempty" example:"1796143558"`
	Error     string `json:"error,omitempty"`
}

// KeenDNSCloudData — payload GET/PUT /keendns-cloud.
type KeenDNSCloudData struct {
	Enabled    bool                    `json:"enabled" example:"true"`
	Interface  string                  `json:"interface" example:"opkgtun10"`
	Status     KeenDNSCloudStatus      `json:"status"`
	Candidates []KeenDNSCloudCandidate `json:"candidates"`
}

// KeenDNSCloudResponse — envelope GET/PUT /keendns-cloud.
type KeenDNSCloudResponse struct {
	Success bool             `json:"success" example:"true"`
	Data    KeenDNSCloudData `json:"data"`
}

// KeenDNSCloudRequest — тело PUT /keendns-cloud.
type KeenDNSCloudRequest struct {
	Enabled   bool   `json:"enabled" example:"true"`
	Interface string `json:"interface" example:"opkgtun10"`
}

// KeenDNSCloudHandler — настройка модуля KeenDNS Cloud.
type KeenDNSCloudHandler struct {
	settings   *storage.SettingsStore
	manager    *keendnscloud.Manager
	candidates func(ctx context.Context) []KeenDNSCloudCandidate
	bus        *events.Bus
}

func NewKeenDNSCloudHandler(settings *storage.SettingsStore, manager *keendnscloud.Manager, candidates func(ctx context.Context) []KeenDNSCloudCandidate) *KeenDNSCloudHandler {
	return &KeenDNSCloudHandler{settings: settings, manager: manager, candidates: candidates}
}

// SetEventBus wires the SSE bus; nil is fine (tests).
func (h *KeenDNSCloudHandler) SetEventBus(bus *events.Bus) { h.bus = bus }

func (h *KeenDNSCloudHandler) data(ctx context.Context) KeenDNSCloudData {
	d := KeenDNSCloudData{Status: KeenDNSCloudStatus(h.manager.Status()), Candidates: []KeenDNSCloudCandidate{}}
	if st, err := h.settings.Get(); err == nil && st.KeenDNSCloud != nil {
		d.Enabled = st.KeenDNSCloud.Enabled
		d.Interface = NormalizeKeenDNSCloudInterface(st.KeenDNSCloud.Interface)
	}
	if h.candidates != nil {
		d.Candidates = h.candidates(ctx)
	}
	return d
}

// Data — настройка, состояние и интерфейсы для выбора для тех, кто не ходит
// через HTTP (MCP): тело GET /api/keendns-cloud.
func (h *KeenDNSCloudHandler) Data(ctx context.Context) KeenDNSCloudData { return h.data(ctx) }

// Handle serves GET and PUT /api/keendns-cloud.
//
//	@Summary		KeenDNS Cloud
//	@Description	Облачный трафик роутера через выбранный интерфейс. GET — настройка, состояние и интерфейсы для выбора; PUT — сохранить и применить.
//	@Tags			keendns
//	@Accept			json
//	@Produce		json
//	@Security		CookieAuth
//	@Param			body	body		KeenDNSCloudRequest	false	"Только для PUT"
//	@Success		200		{object}	KeenDNSCloudResponse
//	@Failure		400		{object}	APIErrorEnvelope
//	@Failure		500		{object}	APIErrorEnvelope
//	@Router			/keendns-cloud [get]
//	@Router			/keendns-cloud [put]
func (h *KeenDNSCloudHandler) Handle(w http.ResponseWriter, r *http.Request) {
	switch r.Method {
	case http.MethodGet:
		response.Success(w, h.data(r.Context()))
	case http.MethodPut:
		var req KeenDNSCloudRequest
		if err := json.NewDecoder(r.Body).Decode(&req); err != nil {
			response.ErrorWithStatus(w, http.StatusBadRequest, "неверный запрос", "BAD_REQUEST")
			return
		}
		req.Interface = NormalizeKeenDNSCloudInterface(req.Interface)
		if req.Enabled && req.Interface == "" {
			response.ErrorWithStatus(w, http.StatusBadRequest, keendnscloud.ErrNoInterface.Error(), "NO_INTERFACE")
			return
		}
		if req.Interface != "" && !keendnscloud.ValidInterface(req.Interface) {
			response.ErrorWithStatus(w, http.StatusBadRequest, keendnscloud.ErrBadInterface.Error(), "BAD_INTERFACE")
			return
		}
		cfg := storage.KeenDNSCloudSettings{Enabled: req.Enabled, Interface: req.Interface}
		if err := h.settings.Update(func(s *storage.Settings) error {
			if s.KeenDNSCloud != nil && *s.KeenDNSCloud == cfg {
				return storage.ErrNoChange
			}
			s.KeenDNSCloud = &cfg
			return nil
		}); err != nil && !errors.Is(err, storage.ErrNoChange) {
			response.ErrorWithStatus(w, http.StatusInternalServerError, err.Error(), "SAVE_FAILED")
			return
		}
		// Обрыв запроса не должен прервать применение посередине.
		ctx, cancel := context.WithTimeout(context.WithoutCancel(r.Context()), time.Minute)
		applyErr := h.manager.Apply(ctx, keendnscloud.Config{Enabled: cfg.Enabled, Interface: cfg.Interface})
		cancel()
		if h.bus != nil {
			h.bus.PublishInvalidated(events.ResourceKeenDNSCloud, "updated")
		}
		if applyErr != nil {
			response.ErrorWithStatus(w, http.StatusInternalServerError, applyErr.Error(), "APPLY_FAILED")
			return
		}
		response.Success(w, h.data(r.Context()))
	default:
		response.MethodNotAllowed(w)
	}
}
