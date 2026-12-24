package api

import (
	"encoding/json"
	"errors"
	"fmt"
	"net/http"
	"os"
	"time"

	"github.com/hoaxisr/awg-manager/internal/cdndispatcher"
	"github.com/hoaxisr/awg-manager/internal/events"
	"github.com/hoaxisr/awg-manager/internal/response"
	"github.com/hoaxisr/awg-manager/internal/serveringress"
	"github.com/hoaxisr/awg-manager/internal/vlessserver"
)

// IngressDispatcherHandler manages CDN Ingress Dispatcher routes and XHTTP tuning profiles.
type IngressDispatcherHandler struct {
	coord    *serveringress.Coordinator
	disp     *cdndispatcher.Dispatcher
	vlessSvc *vlessserver.Service
	bus      *events.Bus
}

// SetEventBus wires the SSE event bus: успешные мутации публикуют
// ResourceServersIngress.
func (h *IngressDispatcherHandler) SetEventBus(bus *events.Bus) {
	h.bus = bus
}

// NewIngressDispatcherHandler creates a new IngressDispatcherHandler.
func NewIngressDispatcherHandler(coord *serveringress.Coordinator, disp *cdndispatcher.Dispatcher, vless *vlessserver.Service) *IngressDispatcherHandler {
	return &IngressDispatcherHandler{
		coord:    coord,
		disp:     disp,
		vlessSvc: vless,
	}
}

type dispatcherConfigResponse struct {
	cdndispatcher.Config
	Running bool   `json:"running"`
	Warning string `json:"warning,omitempty"`
}

func (h *IngressDispatcherHandler) dispatcherRunning() bool {
	if h.disp != nil {
		return h.disp.IsRunning()
	}
	if h.coord != nil {
		return h.coord.IsDispatcherRunning()
	}
	return false
}

// GetDispatcherConfig handles GET /api/servers/ingress/dispatcher.
func (h *IngressDispatcherHandler) GetDispatcherConfig(w http.ResponseWriter, r *http.Request) {
	if h.coord == nil {
		WriteError(w, http.StatusServiceUnavailable, "ingress coordinator not configured")
		return
	}
	cfg := h.coord.GetDispatcherConfig()
	WriteJSON(w, http.StatusOK, dispatcherConfigResponse{
		Config:  cfg,
		Running: h.dispatcherRunning(),
	})
}

// UpdateDispatcherConfig handles PUT /api/servers/ingress/dispatcher.
func (h *IngressDispatcherHandler) UpdateDispatcherConfig(w http.ResponseWriter, r *http.Request) {
	if h.coord == nil {
		WriteError(w, http.StatusServiceUnavailable, "ingress coordinator not configured")
		return
	}
	var body struct {
		cdndispatcher.Config
		ExpectedRoutes []cdndispatcher.CDNRouteRule `json:"expected_routes"` // маршруты до правки; не прислали — без сверки
	}
	if err := json.NewDecoder(r.Body).Decode(&body); err != nil {
		WriteError(w, http.StatusBadRequest, "invalid request body: "+err.Error())
		return
	}

	warning, err := h.coord.ApplyDispatcherConfig(r.Context(), body.Config, body.ExpectedRoutes)
	if err != nil {
		if errors.Is(err, serveringress.ErrListenPortTaken) {
			WriteError(w, http.StatusConflict, err.Error())
			return
		}
		if errors.Is(err, serveringress.ErrRoutesChanged) {
			response.ErrorWithStatus(w, http.StatusConflict, err.Error(), "ROUTES_CHANGED")
			return
		}
		WriteError(w, http.StatusInternalServerError, "failed to apply dispatcher config: "+err.Error())
		return
	}
	h.bus.PublishInvalidated(events.ResourceServersIngress, "dispatcher-config-updated")
	WriteJSON(w, http.StatusOK, dispatcherConfigResponse{
		Config:  h.coord.GetDispatcherConfig(),
		Running: h.dispatcherRunning(),
		Warning: warning,
	})
}

// GetVlessTuning handles GET /api/servers/vless/tuning (and compatibility alias /api/servers/xray/tuning).
func (h *IngressDispatcherHandler) GetVlessTuning(w http.ResponseWriter, r *http.Request) {
	if h.vlessSvc == nil {
		WriteError(w, http.StatusServiceUnavailable, "vless server service not available")
		return
	}
	tuning := h.vlessSvc.GetTuning()
	WriteJSON(w, http.StatusOK, tuning)
}

// UpdateVlessTuning handles PUT /api/servers/vless/tuning (and compatibility alias /api/servers/xray/tuning).
func (h *IngressDispatcherHandler) UpdateVlessTuning(w http.ResponseWriter, r *http.Request) {
	if h.vlessSvc == nil {
		WriteError(w, http.StatusServiceUnavailable, "vless server service not available")
		return
	}
	var tuning vlessserver.XHTTPTuning
	if err := json.NewDecoder(r.Body).Decode(&tuning); err != nil {
		WriteError(w, http.StatusBadRequest, "invalid request body: "+err.Error())
		return
	}

	updateFn := func() error {
		return h.vlessSvc.UpdateTuning(tuning)
	}
	var err error
	if h.coord != nil {
		txID := fmt.Sprintf("ing-vless-tuning-%d-%d", time.Now().UnixNano(), os.Getpid())
		err = h.coord.WithIngressLock(txID, updateFn)
	} else {
		err = updateFn()
	}
	if err != nil {
		WriteError(w, http.StatusBadRequest, "failed to update xhttp tuning: "+err.Error())
		return
	}
	h.bus.PublishInvalidated(events.ResourceServersIngress, "vless-tuning-updated")
	WriteJSON(w, http.StatusOK, h.vlessSvc.GetTuning())
}
